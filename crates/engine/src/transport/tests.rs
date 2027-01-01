use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

use super::*;

#[test]
fn default_retry_policy_keeps_attempt_timeout_well_below_the_budget() {
    let policy = RetryPolicy::default();
    assert_eq!(policy.budget, Duration::from_secs(60));
    assert_eq!(policy.attempt_timeout, Duration::from_secs(10));
    assert_eq!(policy.interval, Duration::from_millis(400));
    assert_eq!(policy.verification_timeout, Duration::from_secs(90));
    assert_eq!(policy.response_retry_initial_delay, Duration::from_secs(1));
    assert_eq!(
        policy.rate_limit_retry_initial_delay,
        Duration::from_secs(10)
    );
    assert_eq!(policy.connection_probe_interval, Duration::from_secs(15));
    assert_eq!(
        RetryPolicy::new(
            Duration::from_secs(60),
            Duration::from_millis(400),
            Duration::from_secs(10)
        ),
        policy,
        "the three-argument constructor keeps the 90-second verification timeout"
    );
    assert!(
        policy.attempt_timeout * 2 <= policy.budget,
        "한 번의 연결 시도 제한은 예산보다 충분히 짧아야 한다"
    );
}

#[test]
fn response_retry_delays_grow_and_stay_within_their_jittered_bounds() {
    let initial = Duration::from_millis(100);
    let mut previous = Duration::ZERO;
    for retry_index in 0..3 {
        let base = initial.saturating_mul(1u32 << retry_index as u32);
        let low = base.mul_f64(0.8);
        let mut seen = std::collections::HashSet::new();
        for seed in 0..64u64 {
            let delay = jittered_response_retry_delay(initial, retry_index, seed);
            assert!(
                delay >= low && delay <= base,
                "retry {retry_index} seed {seed}: {delay:?} not in [{low:?}, {base:?}]"
            );
            assert!(
                delay > previous,
                "each retry must wait longer than the last"
            );
            seen.insert(delay);
        }
        assert!(
            seen.len() > 1,
            "jitter must vary the delay between retries at index {retry_index}"
        );
        previous = base;
    }
    assert_eq!(
        jittered_response_retry_delay(Duration::ZERO, 0, 7),
        Duration::ZERO
    );
}

#[test]
fn invalid_retry_policies_are_rejected() {
    let origin = SiteOrigin::from_url(&Url::parse("https://hentaipaw.com/").unwrap()).unwrap();
    let zero_budget = RetryPolicy::new(Duration::ZERO, Duration::ZERO, Duration::from_secs(1));
    assert!(
        ReqwestSiteTransport::with_policy(origin.clone(), Duration::from_secs(1), zero_budget)
            .is_err()
    );
    let zero_attempt = RetryPolicy::new(Duration::from_secs(1), Duration::ZERO, Duration::ZERO);
    assert!(ReqwestSiteTransport::with_policy(
        origin.clone(),
        Duration::from_secs(1),
        zero_attempt
    )
    .is_err());
    let zero_verification = RetryPolicy {
        verification_timeout: Duration::ZERO,
        ..RetryPolicy::new(
            Duration::from_secs(1),
            Duration::ZERO,
            Duration::from_secs(1),
        )
    };
    assert!(
        ReqwestSiteTransport::with_policy(
            origin.clone(),
            Duration::from_secs(1),
            zero_verification
        )
        .is_err(),
        "a zero verification timeout must be rejected"
    );
    let zero_probe_interval = RetryPolicy {
        connection_probe_interval: Duration::ZERO,
        ..RetryPolicy::new(
            Duration::from_secs(1),
            Duration::ZERO,
            Duration::from_secs(1),
        )
    };
    assert!(
        ReqwestSiteTransport::with_policy(origin, Duration::from_secs(1), zero_probe_interval)
            .is_err(),
        "a zero connection probe interval must be rejected"
    );
}

#[test]
fn oversized_retry_policy_durations_are_rejected_without_panicking() {
    let origin = SiteOrigin::from_url(&Url::parse("https://hentaipaw.com/").unwrap()).unwrap();
    let base = RetryPolicy::new(
        Duration::from_secs(1),
        Duration::from_millis(1),
        Duration::from_secs(1),
    );
    let cases = [
        (
            "budget",
            RetryPolicy {
                budget: Duration::MAX,
                ..base
            },
        ),
        (
            "interval",
            RetryPolicy {
                interval: Duration::MAX,
                ..base
            },
        ),
        (
            "attempt_timeout",
            RetryPolicy {
                attempt_timeout: Duration::MAX,
                ..base
            },
        ),
        (
            "verification_timeout",
            RetryPolicy {
                verification_timeout: Duration::MAX,
                ..base
            },
        ),
        (
            "response_retry_initial_delay",
            RetryPolicy {
                response_retry_initial_delay: Duration::MAX,
                ..base
            },
        ),
        (
            "rate_limit_retry_initial_delay",
            RetryPolicy {
                rate_limit_retry_initial_delay: Duration::MAX,
                ..base
            },
        ),
        (
            "connection_probe_interval",
            RetryPolicy {
                connection_probe_interval: Duration::MAX,
                ..base
            },
        ),
    ];
    for (field, policy) in cases {
        let error =
            ReqwestSiteTransport::with_policy(origin.clone(), Duration::from_secs(1), policy)
                .err()
                .unwrap_or_else(|| {
                    panic!("{field} of Duration::MAX must be rejected as TransportInitError")
                });
        assert!(
            error.0.contains(field),
            "the init error should name the rejected field {field}: {}",
            error.0
        );
    }
}

#[test]
fn a_zero_retry_interval_is_still_allowed() {
    let origin = SiteOrigin::from_url(&Url::parse("https://hentaipaw.com/").unwrap()).unwrap();
    let policy = RetryPolicy::new(
        Duration::from_secs(1),
        Duration::ZERO,
        Duration::from_secs(1),
    );
    assert!(
        ReqwestSiteTransport::with_policy(origin, Duration::from_secs(1), policy).is_ok(),
        "a zero interval means retry immediately and stays valid"
    );
}

#[test]
fn connect_failure_classification_matches_the_contract() {
    // 연결 거부와 DNS 실패는 즉시 실패다.
    assert!(!classify_connect_failure(
        true,
        false,
        false,
        &[(ErrorKind::ConnectionRefused, None)]
    ));
    assert!(!classify_connect_failure(
        true,
        false,
        false,
        &[(ErrorKind::Other, Some(10061))]
    ));
    assert!(!classify_connect_failure(true, true, false, &[]));
    assert!(!classify_connect_failure(true, true, true, &[]));

    // 연결 수립 중 시간 초과는 재시도한다.
    assert!(classify_connect_failure(true, false, true, &[]));

    // 재설정·중단·TLS 도중 종료(EOF)는 재시도한다. Windows는 OS 오류를
    // kind=Other 안에 감싸므로 OS 코드도 본다.
    for (kind, code) in [
        (ErrorKind::ConnectionReset, None),
        (ErrorKind::ConnectionAborted, None),
        (ErrorKind::UnexpectedEof, None),
        (ErrorKind::BrokenPipe, None),
        (ErrorKind::Other, Some(10053)),
        (ErrorKind::Other, Some(10054)),
    ] {
        assert!(
            classify_connect_failure(true, false, false, &[(kind, code)]),
            "{kind:?}/{code:?} must be retryable"
        );
    }

    // 일시적이지 않은 연결 단계 오류(예: 인증서 검증 실패)와 요청을 보낸
    // 뒤의 오류는 재시도하지 않는다.
    assert!(!classify_connect_failure(
        true,
        false,
        false,
        &[(ErrorKind::InvalidData, None)]
    ));
    assert!(!classify_connect_failure(true, false, false, &[]));
    assert!(!classify_connect_failure(
        false,
        false,
        true,
        &[(ErrorKind::TimedOut, None)]
    ));
}

/// 테스트 때마다 로컬 루트 CA와 127.0.0.1용 서버 leaf 인증서·개인키를
/// 메모리에서 만든다. 실제 사이트나 신뢰 저장소와는 무관하며, CA DER은 이
/// 테스트의 전송에만 추가 루트로 넣고 개인키는 서버에만 쓴다.
#[allow(deprecated)] // ring은 Windows에서 NASM 없이 쓰는 선택한 제공자다.
fn local_tls_material() -> (Vec<u8>, TlsAcceptor) {
    ensure_rustls_provider();
    let ca_key = KeyPair::generate().expect("generate local test CA key");
    let mut ca_params =
        CertificateParams::new(Vec::<String>::new()).expect("empty CA SAN list is valid");
    ca_params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    ca_params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyCertSign,
        KeyUsagePurpose::CrlSign,
    ];
    ca_params
        .distinguished_name
        .push(DnType::CommonName, "HentaiPaw local test CA");
    let ca_cert = ca_params
        .self_signed(&ca_key)
        .expect("self-sign local test CA");
    let root_der = ca_cert.der().to_vec();
    let issuer = Issuer::new(ca_params, ca_key);

    let server_key = KeyPair::generate().expect("generate local test server key");
    let mut server_params = CertificateParams::new(vec!["127.0.0.1".to_string()])
        .expect("127.0.0.1 is a valid server SAN");
    server_params
        .distinguished_name
        .push(DnType::CommonName, "127.0.0.1");
    server_params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
    server_params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    server_params.use_authority_key_identifier_extension = true;
    let server_cert = server_params
        .signed_by(&server_key, &issuer)
        .expect("sign local test server certificate");

    let key = rustls::pki_types::PrivateKeyDer::Pkcs8(rustls::pki_types::PrivatePkcs8KeyDer::from(
        server_key.serialize_der(),
    ));
    let mut config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(vec![server_cert.der().clone()], key)
        .expect("valid local TLS server certificate");
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    (root_der, TlsAcceptor::from(Arc::new(config)))
}

struct TlsTestServer {
    port: u16,
    root_der: Vec<u8>,
    accepts: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Drop for TlsTestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 로컬 TLS 서버. `fail_first`개의 첫 TCP 연결은 TLS 핸드셰이크 전에
/// 끊고, 그 다음 연결부터 정상적으로 HTTP 200 `cleared`를 돌려준다.
async fn start_tls_server(fail_first: usize) -> TlsTestServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind TLS test server");
    let port = listener.local_addr().expect("TLS address").port();
    let accepts = Arc::new(AtomicUsize::new(0));
    let (root_der, acceptor) = local_tls_material();
    let task = {
        let accepts = Arc::clone(&accepts);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let connection = accepts.fetch_add(1, Ordering::SeqCst) + 1;
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    if connection <= fail_first {
                        drop(stream);
                        return;
                    }
                    let Ok(mut tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        match tls.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => {
                                buffer.extend_from_slice(&chunk[..read]);
                                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    let _ = tls
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\ncleared",
                        )
                        .await;
                    let _ = tls.flush().await;
                    let _ = tls.shutdown().await;
                });
            }
        })
    };
    TlsTestServer {
        port,
        root_der,
        accepts,
        task,
    }
}

fn tls_url(port: u16) -> Url {
    Url::parse(&format!("https://127.0.0.1:{port}/verify")).expect("valid TLS URL")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tls_handshake_cuts_are_retried_and_a_later_attempt_can_succeed() {
    let server = start_tls_server(2).await;
    let url = tls_url(server.port);
    let origin = SiteOrigin::from_url(&url).expect("valid origin");
    let root =
        reqwest::Certificate::from_der(&server.root_der).expect("valid local root certificate");
    let transport = ReqwestSiteTransport::with_policy_and_extra_roots(
        origin,
        Duration::from_secs(2),
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(20),
            Duration::from_millis(500),
        ),
        vec![root],
    )
    .expect("build transport with local test root");

    let response = tokio::time::timeout(Duration::from_secs(6), async {
        transport.fetch(SiteRequest::document(url)).await.result
    })
    .await
    .expect("TLS retry must not hang")
    .expect("a later TLS attempt succeeds");
    assert_eq!(response.bytes, b"cleared");
    assert_eq!(
        server.accepts.load(Ordering::SeqCst),
        3,
        "two cut TLS handshakes are retried in order before the third succeeds"
    );
}

// -----------------------------------------------------------------
// 호스트별 연결 차례·공유 예산·호스트 독립·연결 확인
// -----------------------------------------------------------------

pub(crate) struct ScriptedTlsServer {
    pub(crate) port: u16,
    root_der: Vec<u8>,
    pub(crate) accepts: Arc<AtomicUsize>,
    max_active: Arc<AtomicUsize>,
    reused: Arc<AtomicUsize>,
    arrivals: Arc<StdMutex<Vec<(String, Instant)>>>,
    task: JoinHandle<()>,
}

impl Drop for ScriptedTlsServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// 로컬 TLS 서버. `fail_first`개의 첫 연결은 `fail_delay`를 기다렸다가
/// TLS 핸드셰이크 전에 끊는다(동시 연결 시도를 관찰하려고 일부러 늦춘다).
/// 그 뒤 연결은 `handshake_delay` 뒤에 핸드셰이크를 하고, `/slow` 요청에만
/// `slow_delay`를 기다렸다가 200 `cleared`를 돌려주고 연결을 닫는다
/// (`Connection: close`).
async fn start_scripted_tls_server(
    fail_first: usize,
    fail_delay: Duration,
    slow_delay: Duration,
) -> ScriptedTlsServer {
    start_scripted_tls_server_with_handshake_delay(
        fail_first,
        fail_delay,
        slow_delay,
        Duration::ZERO,
    )
    .await
}

async fn start_scripted_tls_server_with_handshake_delay(
    fail_first: usize,
    fail_delay: Duration,
    slow_delay: Duration,
    handshake_delay: Duration,
) -> ScriptedTlsServer {
    start_scripted_tls_server_with_failure_pattern(
        fail_first,
        &[],
        fail_delay,
        slow_delay,
        handshake_delay,
    )
    .await
}

/// 지정한 연결 번호에서 핸드셰이크 전에 끊는 로컬 TLS 서버. 연결 번호는
/// 서버가 받아들인 순서대로 1부터 센다.
pub(crate) async fn start_scripted_tls_server_failing_connections(
    fail_connections: &[usize],
    fail_delay: Duration,
    slow_delay: Duration,
    handshake_delay: Duration,
) -> ScriptedTlsServer {
    start_scripted_tls_server_with_failure_pattern(
        0,
        fail_connections,
        fail_delay,
        slow_delay,
        handshake_delay,
    )
    .await
}

async fn start_scripted_tls_server_with_failure_pattern(
    fail_first: usize,
    extra_failures: &[usize],
    fail_delay: Duration,
    slow_delay: Duration,
    handshake_delay: Duration,
) -> ScriptedTlsServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind scripted TLS server");
    let port = listener.local_addr().expect("TLS address").port();
    let accepts = Arc::new(AtomicUsize::new(0));
    let active = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let reused = Arc::new(AtomicUsize::new(0));
    let arrivals = Arc::new(StdMutex::new(Vec::new()));
    let extra_failures = Arc::new(extra_failures.to_vec());
    let (root_der, acceptor) = local_tls_material();
    let task = {
        let accepts = Arc::clone(&accepts);
        let active = Arc::clone(&active);
        let max_active = Arc::clone(&max_active);
        let arrivals = Arc::clone(&arrivals);
        let extra_failures = Arc::clone(&extra_failures);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let connection = accepts.fetch_add(1, Ordering::SeqCst) + 1;
                let acceptor = acceptor.clone();
                let active = Arc::clone(&active);
                let max_active = Arc::clone(&max_active);
                let arrivals = Arc::clone(&arrivals);
                let extra_failures = Arc::clone(&extra_failures);
                tokio::spawn(async move {
                    let now_active = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(now_active, Ordering::SeqCst);
                    if connection <= fail_first || extra_failures.contains(&connection) {
                        tokio::time::sleep(fail_delay).await;
                        active.fetch_sub(1, Ordering::SeqCst);
                        drop(stream);
                        return;
                    }
                    if !handshake_delay.is_zero() {
                        tokio::time::sleep(handshake_delay).await;
                    }
                    let Ok(mut tls) = acceptor.accept(stream).await else {
                        active.fetch_sub(1, Ordering::SeqCst);
                        return;
                    };
                    active.fetch_sub(1, Ordering::SeqCst);
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        match tls.read(&mut chunk).await {
                            Ok(0) | Err(_) => return,
                            Ok(read) => {
                                buffer.extend_from_slice(&chunk[..read]);
                                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    let path = String::from_utf8_lossy(&buffer)
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("/")
                        .to_string();
                    arrivals
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .push((path, Instant::now()));
                    if String::from_utf8_lossy(&buffer).contains(" /slow ") {
                        tokio::time::sleep(slow_delay).await;
                    }
                    let _ = tls
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\nConnection: close\r\n\r\ncleared",
                        )
                        .await;
                    let _ = tls.flush().await;
                    let _ = tls.shutdown().await;
                });
            }
        })
    };
    ScriptedTlsServer {
        port,
        root_der,
        accepts,
        max_active,
        reused,
        arrivals,
        task,
    }
}

impl ScriptedTlsServer {
    pub(crate) fn arrivals(&self) -> Vec<(String, Instant)> {
        self.arrivals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// 체크아웃 경합 시험용 TLS 서버. `handshake_delay` 뒤 핸드셰이크를 하고,
/// `/keep` 요청에는 `slow_delay` 뒤 연결을 유지한 채 응답해 다음 요청을
/// 받는다. `/stall` 요청에는 답하지 않는다.
async fn start_pooled_race_tls_server(
    handshake_delay: Duration,
    slow_delay: Duration,
) -> ScriptedTlsServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind pooled race TLS server");
    let port = listener.local_addr().expect("TLS address").port();
    let accepts = Arc::new(AtomicUsize::new(0));
    let max_active = Arc::new(AtomicUsize::new(0));
    let reused = Arc::new(AtomicUsize::new(0));
    let arrivals = Arc::new(StdMutex::new(Vec::new()));
    let (root_der, acceptor) = local_tls_material();
    let task = {
        let accepts = Arc::clone(&accepts);
        let reused = Arc::clone(&reused);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                accepts.fetch_add(1, Ordering::SeqCst);
                let acceptor = acceptor.clone();
                let reused = Arc::clone(&reused);
                tokio::spawn(async move {
                    tokio::time::sleep(handshake_delay).await;
                    let Ok(mut tls) = acceptor.accept(stream).await else {
                        return;
                    };
                    let mut served = 0usize;
                    loop {
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 1024];
                        loop {
                            match tls.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(read) => {
                                    buffer.extend_from_slice(&chunk[..read]);
                                    if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                            }
                        }
                        served += 1;
                        if served > 1 {
                            reused.fetch_add(1, Ordering::SeqCst);
                        }
                        if String::from_utf8_lossy(&buffer).contains(" /stall ") {
                            tokio::time::sleep(Duration::from_secs(30)).await;
                            return;
                        }
                        tokio::time::sleep(slow_delay).await;
                        if tls
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\ncleared")
                            .await
                            .is_err()
                        {
                            return;
                        }
                        let _ = tls.flush().await;
                    }
                });
            }
        })
    };
    ScriptedTlsServer {
        port,
        root_der,
        accepts,
        max_active,
        reused,
        arrivals,
        task,
    }
}

pub(crate) fn scripted_tls_transport(
    server: &ScriptedTlsServer,
    retry: RetryPolicy,
) -> ReqwestSiteTransport {
    scripted_tls_transport_with_read_timeout(server, Duration::from_secs(3), retry)
}

fn scripted_tls_transport_with_read_timeout(
    server: &ScriptedTlsServer,
    read_timeout: Duration,
    retry: RetryPolicy,
) -> ReqwestSiteTransport {
    let url = tls_url(server.port);
    let origin = SiteOrigin::from_url(&url).expect("valid origin");
    let root =
        reqwest::Certificate::from_der(&server.root_der).expect("valid local root certificate");
    ReqwestSiteTransport::with_policy_and_extra_roots(origin, read_timeout, retry, vec![root])
        .expect("build transport with local test root")
}

/// 호스트마다 연결 수립은 한 번에 하나만 한다(계약 12). 쓸 수 있는 연결이
/// 없으면 요청 하나가 먼저 연결을 만들고 나머지는 그 뒤에 나간다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn connection_establishment_is_single_flight_per_host() {
    let server = start_scripted_tls_server(2, Duration::from_millis(30), Duration::ZERO).await;
    let transport = scripted_tls_transport(
        &server,
        RetryPolicy::new(
            Duration::from_secs(2),
            Duration::from_millis(10),
            Duration::from_millis(300),
        ),
    );
    let url = tls_url(server.port);
    let (a, b, c, d) = tokio::join!(
        transport.fetch(SiteRequest::document(url.clone())),
        transport.fetch(SiteRequest::document(url.clone())),
        transport.fetch(SiteRequest::document(url.clone())),
        transport.fetch(SiteRequest::document(url.clone())),
    );
    for response in [a, b, c, d] {
        let response = response.result.expect("every request eventually connects");
        assert_eq!(response.bytes, b"cleared");
    }
    assert_eq!(
        server.max_active.load(Ordering::SeqCst),
        1,
        "같은 호스트로 TLS 핸드셰이크가 동시에 두 개 진행되면 안 된다"
    );
    assert!(
        server.accepts.load(Ordering::SeqCst) >= 6,
        "실패한 연결 시도 두 번과 성공 연결들"
    );
}

/// 기다리던 요청은 같은 예산을 함께 쓰고, 예산이 다 되면 함께 실패한다(계약 12).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn waiting_requests_share_one_connection_budget_and_fail_together() {
    let server = start_scripted_tls_server(100_000, Duration::ZERO, Duration::ZERO).await;
    let transport = scripted_tls_transport(
        &server,
        RetryPolicy::new(
            Duration::from_millis(250),
            Duration::from_millis(10),
            Duration::from_millis(80),
        ),
    );
    let url = tls_url(server.port);
    let started = Instant::now();
    let (a, b, c) = tokio::join!(
        transport.fetch(SiteRequest::document(url.clone())),
        transport.fetch(SiteRequest::document(url.clone())),
        transport.fetch(SiteRequest::document(url.clone())),
    );
    let elapsed = started.elapsed();
    for result in [a, b, c] {
        assert!(matches!(
            result.result,
            Err(TransportError::ConnectionResetExhausted)
        ));
    }
    assert!(
        elapsed >= Duration::from_millis(200),
        "예산을 다 쓰기 전에는 실패하지 않는다: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(900),
        "세 요청이 각자 예산을 쓰지 않고 함께 실패한다: {elapsed:?}"
    );
    let accepts = server.accepts.load(Ordering::SeqCst);
    assert!(
        accepts <= 45,
        "기다리던 요청은 같은 예산 하나만 함께 쓴다: accepts={accepts}"
    );
    assert_eq!(server.max_active.load(Ordering::SeqCst), 1);
}

/// 차례를 기다리는 요청도 예산에 먼저 합류해, 예산을 다 쓴 요청과 함께
/// 실패한다(계약 12). 합류를 turn 뒤로 미루면 새 예산으로 다시 시도한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_request_waiting_for_the_turn_shares_the_exhausted_budget() {
    // TLS 핸드셰이크에 답하지 않아 각 시도가 attempt_timeout에서 끝나는 서버.
    let server = start_scripted_tls_server(100_000, Duration::from_secs(60), Duration::ZERO).await;
    let retry = RetryPolicy::new(
        Duration::from_millis(2600),
        Duration::from_millis(100),
        Duration::from_millis(1500),
    );
    let transport = scripted_tls_transport(&server, retry);
    let url = tls_url(server.port);
    let started = Instant::now();
    let a = async {
        let result = transport.fetch(SiteRequest::document(url.clone())).await;
        (result, started.elapsed())
    };
    let c = async {
        let wait_deadline = Instant::now() + Duration::from_secs(10);
        while server.accepts.load(Ordering::SeqCst) < 2 {
            assert!(
                Instant::now() < wait_deadline,
                "A must reach its last connection attempt: accepts={}",
                server.accepts.load(Ordering::SeqCst)
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let result = transport.fetch(SiteRequest::document(url.clone())).await;
        (result, started.elapsed())
    };
    let ((a_result, a_elapsed), (c_result, c_elapsed)) = tokio::join!(a, c);
    assert!(
        matches!(
            a_result.result,
            Err(TransportError::ConnectionResetExhausted)
        ),
        "A must exhaust the connection budget: {:?}",
        a_result.result
    );
    assert!(
        matches!(
            c_result.result,
            Err(TransportError::ConnectionResetExhausted)
        ),
        "C must fail together on A's budget, not start a new one: {:?}",
        c_result.result
    );
    assert_eq!(
        server.accepts.load(Ordering::SeqCst),
        2,
        "C waited for the turn and must not start a fresh budget with new connections: A={a_elapsed:?} C={c_elapsed:?}"
    );
    assert!(
        c_elapsed < a_elapsed + Duration::from_millis(1300),
        "C must end with A's budget, not another full budget later: A={a_elapsed:?} C={c_elapsed:?}"
    );
}

/// 호스트가 다르면 서로 기다리지 않는다(계약 12).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failing_host_does_not_delay_another_host() {
    let failing =
        start_scripted_tls_server(100_000, Duration::from_millis(20), Duration::ZERO).await;
    let healthy = start_scripted_tls_server(0, Duration::ZERO, Duration::ZERO).await;
    let retry = RetryPolicy::new(
        Duration::from_millis(1200),
        Duration::from_millis(20),
        Duration::from_millis(200),
    );
    let failing_url = tls_url(failing.port);
    let healthy_url = tls_url(healthy.port);
    let origin = SiteOrigin::from_url(&failing_url).expect("valid origin");
    let roots = [&failing.root_der, &healthy.root_der]
        .into_iter()
        .map(|der| reqwest::Certificate::from_der(der).expect("valid local root certificate"))
        .collect();
    // 두 호스트를 같은 전송 객체로 시험해야 호스트별 조정이 실제로 검증된다.
    let transport = ReqwestSiteTransport::with_policy_and_extra_roots(
        origin,
        Duration::from_secs(3),
        retry,
        roots,
    )
    .expect("build one transport trusting both local roots");

    let started = Instant::now();
    let (healthy_result, failing_result) = tokio::join!(
        async {
            let healthy_started = Instant::now();
            let result = transport
                .fetch(SiteRequest::document(healthy_url))
                .await
                .result;
            (result, healthy_started.elapsed())
        },
        transport.fetch(SiteRequest::document(failing_url)),
    );
    let total = started.elapsed();
    let (healthy_result, healthy_elapsed) = healthy_result;
    let failing_result = failing_result.result;
    assert_eq!(
        healthy_result.expect("the healthy host is reachable").bytes,
        b"cleared"
    );
    assert!(
        healthy_elapsed < Duration::from_millis(500),
        "다른 호스트의 예산을 기다리지 않는다: {healthy_elapsed:?}"
    );
    assert!(
        matches!(
            failing_result,
            Err(TransportError::ConnectionResetExhausted)
        ),
        "실패한 호스트는 자기 예산을 다 쓴다"
    );
    assert!(
        total >= Duration::from_millis(900),
        "실패한 호스트의 예산 소진과 겹쳐서 진행된다: {total:?}"
    );
    assert_eq!(healthy.accepts.load(Ordering::SeqCst), 1);
    assert!(failing.accepts.load(Ordering::SeqCst) >= 3);
}

/// 연결 확인 요청은 예산을 쓰지 않고 한 번만 시도하며, 응답을 받으면 연결된
/// 것이다. 확인 뒤 일반 요청은 새 연결로 이어진다(계약 10).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_checks_one_connection_without_spending_the_budget() {
    let healthy = start_scripted_tls_server(0, Duration::ZERO, Duration::ZERO).await;
    let healthy_transport = scripted_tls_transport(
        &healthy,
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(20),
            Duration::from_millis(200),
        ),
    );
    let healthy_url = tls_url(healthy.port);
    assert!(
        healthy_transport
            .probe(SiteRequest::document(healthy_url.clone()))
            .await,
        "연결되면 응답 내용과 관계없이 참이다"
    );
    assert_eq!(healthy.accepts.load(Ordering::SeqCst), 1);
    let response = healthy_transport
        .fetch(SiteRequest::document(healthy_url))
        .await
        .result
        .expect("a normal request still connects after a probe");
    assert_eq!(response.bytes, b"cleared");

    let failing = start_scripted_tls_server(100_000, Duration::ZERO, Duration::ZERO).await;
    let failing_transport = scripted_tls_transport(
        &failing,
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(20),
            Duration::from_millis(200),
        ),
    );
    let started = Instant::now();
    assert!(
        !failing_transport
            .probe(SiteRequest::document(tls_url(failing.port)))
            .await
    );
    assert_eq!(
        failing.accepts.load(Ordering::SeqCst),
        1,
        "확인은 연결 예산 루프를 돌지 않고 한 번만 시도한다"
    );
    assert!(started.elapsed() < Duration::from_millis(500));

    let slow = start_scripted_tls_server(0, Duration::ZERO, Duration::from_millis(400)).await;
    let slow_transport = scripted_tls_transport_with_read_timeout(
        &slow,
        Duration::from_millis(100),
        RetryPolicy::new(
            Duration::from_secs(2),
            Duration::from_millis(20),
            Duration::from_millis(500),
        ),
    );
    let slow_url = Url::parse(&format!("https://127.0.0.1:{}/slow", slow.port)).expect("slow URL");
    let started = Instant::now();
    assert!(
        slow_transport.probe(SiteRequest::document(slow_url)).await,
        "연결된 뒤 응답 헤더가 늦어도 연결 확인은 참이다"
    );
    assert!(
        started.elapsed() < Duration::from_millis(400),
        "probe는 응답을 기다리다 읽기 제한에서 끝나야 한다: {:?}",
        started.elapsed()
    );
}

/// 응답이 느린 요청 하나가 같은 호스트의 다른 요청이 자기 연결을 만드는 것을
/// 막지 않는다. 연결 제한 시간을 넘기도록 실패를 보고하지 않으면 연결은 이미
/// 맺어졌다고 본다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slow_response_does_not_block_another_request_from_connecting() {
    let server = start_scripted_tls_server(0, Duration::ZERO, Duration::from_millis(700)).await;
    let transport = scripted_tls_transport(
        &server,
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(10),
            Duration::from_millis(120),
        ),
    );
    let slow_url =
        Url::parse(&format!("https://127.0.0.1:{}/slow", server.port)).expect("slow URL");
    let fast_url =
        Url::parse(&format!("https://127.0.0.1:{}/fast", server.port)).expect("fast URL");

    let (slow, fast) = tokio::join!(
        async {
            let started = Instant::now();
            let result = transport
                .fetch(SiteRequest::document(slow_url))
                .await
                .result;
            (result, started.elapsed())
        },
        async {
            // 느린 요청이 먼저 연결을 만들고 응답을 기다리는 동안 도착한다.
            tokio::time::sleep(Duration::from_millis(40)).await;
            let started = Instant::now();
            let result = transport
                .fetch(SiteRequest::document(fast_url))
                .await
                .result;
            (result, started.elapsed())
        },
    );
    let (slow_result, slow_elapsed) = slow;
    let (fast_result, fast_elapsed) = fast;
    assert_eq!(
        slow_result.expect("the slow request completes").bytes,
        b"cleared"
    );
    assert_eq!(
        fast_result.expect("the fast request completes").bytes,
        b"cleared"
    );
    assert!(
        slow_elapsed >= Duration::from_millis(650),
        "느린 응답은 실제로 기다린다: {slow_elapsed:?}"
    );
    assert!(
        fast_elapsed < Duration::from_millis(450),
        "느린 응답이 다른 요청의 연결 수립을 막지 않는다: {fast_elapsed:?}"
    );
    assert_eq!(server.max_active.load(Ordering::SeqCst), 1);
}

/// 연결 수립에 쓴 시간은 응답 헤더 제한에 들지 않는다. 연결이 거의
/// `read_timeout`만큼 걸려도 헤더를 기다릴 `read_timeout` 전체가 남는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connection_establishment_time_is_not_counted_against_response_headers() {
    let handshake = Duration::from_millis(700);
    let slow = Duration::from_millis(700);
    let read_timeout = Duration::from_millis(1000);
    let server =
        start_scripted_tls_server_with_handshake_delay(0, Duration::ZERO, slow, handshake).await;
    let transport = scripted_tls_transport_with_read_timeout(
        &server,
        read_timeout,
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(20),
            Duration::from_millis(1500),
        ),
    );
    let url = Url::parse(&format!("https://127.0.0.1:{}/slow", server.port)).expect("slow URL");
    let started = Instant::now();
    let order = crate::request_slots::FirstRequestOrder::new();
    let ticket = order.register();
    let follower = order.register();
    let (released_tx, mut released_rx) = tokio::sync::oneshot::channel();
    let watcher = tokio::spawn(async move {
        follower.wait_turn().await;
        let _ = released_tx.send(Instant::now());
    });
    let tracking = RequestTracking {
        first_request: Some(Arc::clone(&ticket)),
        ..RequestTracking::default()
    };
    let fetch = tokio::spawn(async move {
        let result = with_request_tracking(tracking, transport.fetch(SiteRequest::document(url)))
            .await
            .result;
        ticket.release();
        result
    });
    while server.accepts.load(Ordering::SeqCst) < 1 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(50), &mut released_rx)
            .await
            .is_err(),
        "the next first request must wait while the previous request is still connecting"
    );
    let response = fetch
        .await
        .expect("join request")
        .expect("connection establishment must not shorten the header wait");
    assert_eq!(response.bytes, b"cleared");
    tokio::time::timeout(Duration::from_secs(1), released_rx)
        .await
        .expect("the next first request is released after the connection is ready")
        .expect("the first-request release is recorded");
    assert!(
        started.elapsed() >= handshake + slow,
        "the request really spent that long connecting and waiting for headers: {:?}",
        started.elapsed()
    );
    watcher.await.expect("join first-request release watcher");
}

/// 커넥터가 새 연결을 시작했지만 그사이 풀의 연결이 준비되어 요청이 그
/// 연결로 나가면, 응답 헤더 제한은 그 연결로 보낸 때부터 `read_timeout`이다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pooled_connection_that_wins_the_checkout_race_keeps_the_header_timeout() {
    let handshake = Duration::from_millis(1200);
    let slow = Duration::from_millis(200);
    let read_timeout = Duration::from_millis(500);
    let server = start_pooled_race_tls_server(handshake, slow).await;
    let transport = scripted_tls_transport_with_read_timeout(
        &server,
        read_timeout,
        RetryPolicy::new(
            Duration::from_secs(4),
            Duration::from_millis(50),
            Duration::from_millis(2500),
        ),
    );
    let keep_url =
        Url::parse(&format!("https://127.0.0.1:{}/keep", server.port)).expect("keep URL");
    let stall_url =
        Url::parse(&format!("https://127.0.0.1:{}/stall", server.port)).expect("stall URL");
    let order = crate::request_slots::FirstRequestOrder::new();
    let raced_ticket = order.register();
    let follower_ticket = order.register();
    let (released_tx, released_rx) = tokio::sync::oneshot::channel();
    let watcher = tokio::spawn(async move {
        follower_ticket.wait_turn().await;
        let _ = released_tx.send(Instant::now());
    });
    let first = async {
        transport
            .fetch(SiteRequest::document(keep_url.clone()))
            .await
            .result
    };
    let competing = async {
        while server.accepts.load(Ordering::SeqCst) < 1 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        transport
            .fetch(SiteRequest::document(keep_url.clone()))
            .await
            .result
    };
    let raced = async {
        let wait_deadline = Instant::now() + Duration::from_secs(10);
        while server.accepts.load(Ordering::SeqCst) < 2 {
            assert!(
                Instant::now() < wait_deadline,
                "the competing request must take the connection turn: accepts={}",
                server.accepts.load(Ordering::SeqCst)
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let tracking = RequestTracking {
            first_request: Some(Arc::clone(&raced_ticket)),
            ..RequestTracking::default()
        };
        let result = with_request_tracking(
            tracking,
            transport.fetch(SiteRequest::document(stall_url.clone())),
        )
        .await
        .result;
        let finished = Instant::now();
        raced_ticket.release();
        (result, finished)
    };
    let (first_result, competing_result, (raced_result, raced_finished)) =
        tokio::time::timeout(Duration::from_secs(10), async {
            tokio::join!(first, competing, raced)
        })
        .await
        .expect("the checkout race must finish");
    let released_at = tokio::time::timeout(Duration::from_secs(2), released_rx)
        .await
        .expect("the first-request follower must be released")
        .expect("the first-request release is recorded");
    watcher.await.expect("join first-request release watcher");
    assert_eq!(
        first_result.expect("the first request completes").bytes,
        b"cleared"
    );
    assert_eq!(
        competing_result
            .expect("the competing request completes")
            .bytes,
        b"cleared"
    );
    assert!(
        server.reused.load(Ordering::SeqCst) >= 1,
        "the raced request must go out on the pooled connection"
    );
    assert!(
        matches!(raced_result, Err(TransportError::ResponseTimeout(_))),
        "the request served by the pooled connection must keep its header timeout: {raced_result:?}"
    );
    assert!(
        raced_finished.saturating_duration_since(released_at) >= Duration::from_millis(150),
        "the pool-served request must release its first-request turn before its response timeout: released={released_at:?}, finished={raced_finished:?}"
    );
}

async fn first_request_arrivals_through_cut_handshakes(
    kind: ResourceKind,
) -> Vec<(String, Instant)> {
    let server = start_scripted_tls_server(2, Duration::from_millis(20), Duration::ZERO).await;
    let transport = Arc::new(scripted_tls_transport(
        &server,
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(120),
            Duration::from_millis(500),
        ),
    ));
    let url = |path: &str| {
        Url::parse(&format!("https://127.0.0.1:{}{path}", server.port))
            .expect("valid local request URL")
    };
    let request = |url: Url| match kind {
        ResourceKind::Document => SiteRequest::document(url),
        ResourceKind::Slide => SiteRequest::slide(url),
    };
    let order = crate::request_slots::FirstRequestOrder::new();
    let front_ticket = order.register();
    let follower_ticket = order.register();
    let front_tracking = RequestTracking {
        first_request: Some(Arc::clone(&front_ticket)),
        ..RequestTracking::default()
    };
    let follower_tracking = RequestTracking {
        first_request: Some(Arc::clone(&follower_ticket)),
        ..RequestTracking::default()
    };
    let front_transport = Arc::clone(&transport);
    let front_request = request(url("/front"));
    let front = tokio::spawn(async move {
        let result =
            with_request_tracking(front_tracking, front_transport.fetch(front_request)).await;
        front_ticket.release();
        result
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while server.accepts.load(Ordering::SeqCst) < 1 {
        assert!(
            Instant::now() < deadline,
            "{kind:?} front request never attempted its first connection"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let follower_transport = Arc::clone(&transport);
    let follower_request = request(url("/follow"));
    let follower = tokio::spawn(async move {
        let result = with_request_tracking(
            follower_tracking,
            follower_transport.fetch(follower_request),
        )
        .await;
        follower_ticket.release();
        result
    });
    let (front_result, follower_result) = tokio::time::timeout(Duration::from_secs(5), async {
        let front_result = front.await.expect("join front request");
        let follower_result = follower.await.expect("join follower request");
        (front_result, follower_result)
    })
    .await
    .expect("first requests must finish after the connection retries");
    for result in [front_result, follower_result] {
        assert_eq!(
            result
                .result
                .expect("a later connection attempt succeeds")
                .bytes,
            b"cleared"
        );
    }
    server.arrivals()
}

/// 앞 첫 요청이 연결을 다시 맺는 동안(시도 사이 간격 포함) 차례를 쥐어,
/// 같은 서버로 가는 뒤 첫 요청이 먼저 나가지 않는다(계약 8·10).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn first_request_turn_stays_held_while_the_front_request_reconnects() {
    for kind in [ResourceKind::Document, ResourceKind::Slide] {
        let arrivals = first_request_arrivals_through_cut_handshakes(kind).await;
        let paths: Vec<&str> = arrivals.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(
            paths,
            vec!["/front", "/follow"],
            "the front {kind:?} request must reach the server before the follower: {arrivals:?}"
        );
    }
}

/// 차례를 쥔 첫 요청이 연결 예산을 다 써서 최종 실패하면 뒤 요청이 나간다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finally_failed_first_request_releases_the_turn() {
    let server = start_scripted_tls_server(1, Duration::from_millis(10), Duration::ZERO).await;
    let transport = Arc::new(scripted_tls_transport(
        &server,
        RetryPolicy::new(
            Duration::from_millis(50),
            Duration::from_millis(200),
            Duration::from_millis(500),
        ),
    ));
    let url = |path: &str| {
        Url::parse(&format!("https://127.0.0.1:{}{path}", server.port))
            .expect("valid local request URL")
    };
    let order = crate::request_slots::FirstRequestOrder::new();
    let front_ticket = order.register();
    let follower_ticket = order.register();
    let front_tracking = RequestTracking {
        first_request: Some(Arc::clone(&front_ticket)),
        ..RequestTracking::default()
    };
    let follower_tracking = RequestTracking {
        first_request: Some(Arc::clone(&follower_ticket)),
        ..RequestTracking::default()
    };
    let front_transport = Arc::clone(&transport);
    let front_request = SiteRequest::document(url("/front"));
    let front = tokio::spawn(async move {
        let result =
            with_request_tracking(front_tracking, front_transport.fetch(front_request)).await;
        front_ticket.release();
        result
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    while server.accepts.load(Ordering::SeqCst) < 1 {
        assert!(
            Instant::now() < deadline,
            "the front request never attempted its first connection"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let follower_transport = Arc::clone(&transport);
    let follower_request = SiteRequest::document(url("/follow"));
    let follower = tokio::spawn(async move {
        let result = with_request_tracking(
            follower_tracking,
            follower_transport.fetch(follower_request),
        )
        .await;
        follower_ticket.release();
        result
    });
    let (front_result, follower_result) = tokio::time::timeout(Duration::from_secs(5), async {
        let front_result = front.await.expect("join front request");
        let follower_result = follower.await.expect("join follower request");
        (front_result, follower_result)
    })
    .await
    .expect("the follower must not stay blocked after the front request fails");
    assert!(
        matches!(
            front_result.result,
            Err(TransportError::ConnectionResetExhausted)
        ),
        "the front request must exhaust its connection budget: {:?}",
        front_result.result
    );
    assert_eq!(
        follower_result
            .result
            .expect("the follower starts a new connection after the front fails")
            .bytes,
        b"cleared"
    );
    assert_eq!(
        server.accepts.load(Ordering::SeqCst),
        2,
        "the follower must connect only after the front request's final failure"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_certificate_failure_during_connect_is_not_retried() {
    let server = start_tls_server(0).await;
    let url = tls_url(server.port);
    let origin = SiteOrigin::from_url(&url).expect("valid origin");
    let transport = ReqwestSiteTransport::with_policy(
        origin,
        Duration::from_secs(2),
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(20),
            Duration::from_millis(500),
        ),
    )
    .expect("build transport without the local root");

    let started = Instant::now();
    let error = tokio::time::timeout(Duration::from_secs(6), async {
        transport.fetch(SiteRequest::document(url)).await.result
    })
    .await
    .expect("certificate failure must not hang")
    .expect_err("an untrusted local certificate must be rejected");
    assert!(
        matches!(error, TransportError::RequestFailed(_)),
        "non-transient connect failure must be RequestFailed, got {error:?}"
    );
    assert!(
        started.elapsed() < Duration::from_millis(1500),
        "certificate failure must not spend the retry budget; took {:?}",
        started.elapsed()
    );
    assert_eq!(
        server.accepts.load(Ordering::SeqCst),
        1,
        "a certificate failure during connect must not be retried"
    );
}

/// 연결이 시도 제한 직전에 끊겨도 두 요청은 같은 예산을 함께 쓰고 예산 안에서
/// 함께 실패한다. 기다리던 요청이 마감을 새로 만들지 않는다(계약 12).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_share_the_budget_when_connections_are_cut_before_the_attempt_timeout() {
    let server =
        start_scripted_tls_server(100_000, Duration::from_millis(140), Duration::ZERO).await;
    let transport = scripted_tls_transport(
        &server,
        RetryPolicy::new(
            Duration::from_millis(600),
            Duration::from_millis(110),
            Duration::from_millis(200),
        ),
    );
    let url = tls_url(server.port);
    let started = Instant::now();
    let (first, second) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(
            transport.fetch(SiteRequest::document(url.clone())),
            transport.fetch(SiteRequest::document(url.clone())),
        )
    })
    .await
    .expect("두 요청이 공유 예산 안에서 함께 끝나야 한다");
    let elapsed = started.elapsed();
    for result in [first, second] {
        assert!(
            matches!(result.result, Err(TransportError::ConnectionResetExhausted)),
            "both requests must fail with the exhausted shared budget: {result:?}"
        );
    }
    assert!(
        elapsed >= Duration::from_millis(500),
        "예산을 다 쓰기 전에는 실패하지 않는다: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "두 요청이 연결 차례를 지키며 예산 안에서 끝난다: {elapsed:?}"
    );
    assert_eq!(
        server.max_active.load(Ordering::SeqCst),
        1,
        "연결 수립이 동시에 두 개 진행되면 안 된다"
    );
    assert!(server.accepts.load(Ordering::SeqCst) >= 2);
}

/// verify_session과 probe가 같은 호스트에서 동시에 연결을 시도해도 차례를
/// 지켜 한 번에 하나만 연결한다. 차례를 `read_timeout`보다 오래 기다린
/// probe는 연결에 실패하면 `false`다(계약 10·12).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn probe_and_session_verification_share_the_host_connection_turn() {
    let server =
        start_scripted_tls_server(100_000, Duration::from_millis(200), Duration::ZERO).await;
    let read_timeout = Duration::from_millis(100);
    let transport = scripted_tls_transport_with_read_timeout(
        &server,
        read_timeout,
        RetryPolicy::new(
            Duration::from_millis(600),
            Duration::from_millis(20),
            Duration::from_millis(300),
        ),
    );
    let url = tls_url(server.port);
    let candidate = ClearanceSession::new(
        [("cf_clearance", "candidate")],
        "Mozilla/5.0 (Windows NT 10.0) WebView2 Test UA",
    );
    let (verification, (probe, probe_elapsed)) =
        tokio::time::timeout(Duration::from_secs(4), async {
            tokio::join!(transport.verify_session(candidate, &url), async {
                let started = Instant::now();
                let result = transport.probe(SiteRequest::document(url.clone())).await;
                (result, started.elapsed())
            },)
        })
        .await
        .expect("probe와 세션 확인이 연결 차례를 기다리다 멈추면 안 된다");
    assert!(
        verification.is_err(),
        "the handshake keeps failing until the budget is exhausted"
    );
    assert!(
        probe_elapsed > read_timeout,
        "probe must wait past read_timeout for the connection turn: {probe_elapsed:?}"
    );
    assert!(!probe, "the probe cannot connect either");
    assert_eq!(
        server.max_active.load(Ordering::SeqCst),
        1,
        "probe와 verify_session의 연결 시도가 겹치면 안 된다"
    );
    assert!(server.accepts.load(Ordering::SeqCst) >= 2);
}

#[test]
fn default_rate_limit_backoffs_are_ten_twenty_forty_with_jitter() {
    let initial = RetryPolicy::default().rate_limit_retry_initial_delay;
    assert_eq!(initial, Duration::from_secs(10));
    let expectations = [(0u32, 8u64, 10u64), (1, 16, 20), (2, 32, 40), (3, 32, 40)];
    for (index, low_secs, high_secs) in expectations {
        let low = Duration::from_secs(low_secs);
        let high = Duration::from_secs(high_secs);
        let mut seen = std::collections::HashSet::new();
        for seed in 0..64u64 {
            let delay = jittered_rate_limit_delay(initial, index, seed);
            assert!(
                delay >= low && delay <= high,
                "rate limit retry {index} seed {seed}: {delay:?} not in [{low:?}, {high:?}]"
            );
            seen.insert(delay);
        }
        assert!(seen.len() > 1, "jitter must vary at {index}");
    }
    assert_eq!(
        jittered_rate_limit_delay(Duration::ZERO, 3, 9),
        Duration::ZERO
    );
}

fn rate_gate_transport(response_initial: Duration, rate_initial: Duration) -> ReqwestSiteTransport {
    let origin = SiteOrigin::from_url(&Url::parse("https://hentaipaw.com/").expect("valid URL"))
        .expect("valid origin");
    ReqwestSiteTransport::with_policy(
        origin,
        Duration::from_secs(1),
        RetryPolicy {
            response_retry_initial_delay: response_initial,
            rate_limit_retry_initial_delay: rate_initial,
            ..RetryPolicy::default()
        },
    )
    .expect("valid test transport")
}

fn gate_remaining(transport: &ReqwestSiteTransport, url: &Url) -> Option<Duration> {
    transport
        .rate_limit_gate
        .deadline_for(&origin_key(url))
        .map(|deadline| deadline.instant.saturating_duration_since(Instant::now()))
}

#[test]
fn a_job_wait_stays_while_another_request_of_the_same_job_is_still_waiting() {
    let url = Url::parse("https://hentaipaw.com/articles/1").expect("valid URL");
    let transport = rate_gate_transport(Duration::from_millis(10), Duration::from_secs(10));
    transport.note_rate_limit(&url, Some(Duration::from_millis(300)), 0, 0);
    let waiter = RateLimitWaiter::Job("job".to_string());

    transport.register_rate_limit_waiter(&waiter, 1, &url);
    transport.register_rate_limit_waiter(&waiter, 1, &url);
    transport.register_rate_limit_waiter(&waiter, 2, &url);
    transport.unregister_rate_limit_waiter(&waiter, 1);

    let waits = transport.rate_limit_waits();
    assert_eq!(
        waits.len(),
        1,
        "one request leaving must keep the job wait while another request still waits: {waits:?}"
    );
    assert_eq!(waits[0].waiter, waiter);

    transport.unregister_rate_limit_waiter(&waiter, 2);
    assert!(
        transport.rate_limit_waits().is_empty(),
        "the job wait ends when its last request leaves"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_job_wait_keeps_the_latest_resume_and_stays_asleep_across_two_servers() {
    struct PollCounter<F> {
        inner: Pin<Box<F>>,
        polls: Arc<AtomicUsize>,
    }

    impl<F: Future> Future for PollCounter<F> {
        type Output = F::Output;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let this = self.get_mut();
            this.polls.fetch_add(1, Ordering::SeqCst);
            this.inner.as_mut().poll(cx)
        }
    }

    let short_url = Url::parse("https://short.example/articles/1").expect("valid short URL");
    let long_url = Url::parse("https://long.example/articles/1").expect("valid long URL");
    let transport = Arc::new(rate_gate_transport(
        Duration::from_millis(10),
        Duration::from_secs(10),
    ));
    let started = SystemTime::now();
    transport.note_rate_limit(&short_url, Some(Duration::from_millis(100)), 0, 0);
    transport.note_rate_limit(&long_url, Some(Duration::from_millis(600)), 0, 0);
    let short_tracking = RequestTracking {
        waiter: Some(RateLimitWaiter::Job("job".to_string())),
        waiter_request: 1,
        ..RequestTracking::default()
    };
    let long_tracking = RequestTracking {
        waiter: Some(RateLimitWaiter::Job("job".to_string())),
        waiter_request: 2,
        ..RequestTracking::default()
    };
    let short_polls = Arc::new(AtomicUsize::new(0));
    let long_polls = Arc::new(AtomicUsize::new(0));
    let short_task = {
        let transport = Arc::clone(&transport);
        let tracking = short_tracking;
        let url = short_url.clone();
        let polls = Arc::clone(&short_polls);
        tokio::spawn(async move {
            let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
            let mut slot = None;
            let counted = PollCounter {
                inner: Box::pin(transport.wait_for_gate(
                    &url,
                    &tracking,
                    &RequestSide::Check,
                    &budget,
                    &mut slot,
                )),
                polls,
            };
            counted.await
        })
    };
    let long_task = {
        let transport = Arc::clone(&transport);
        let tracking = long_tracking;
        let url = long_url.clone();
        let polls = Arc::clone(&long_polls);
        tokio::spawn(async move {
            let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
            let mut slot = None;
            let counted = PollCounter {
                inner: Box::pin(transport.wait_for_gate(
                    &url,
                    &tracking,
                    &RequestSide::Check,
                    &budget,
                    &mut slot,
                )),
                polls,
            };
            counted.await
        })
    };

    let deadline = Instant::now() + Duration::from_secs(2);
    while short_polls.load(Ordering::SeqCst) == 0 || long_polls.load(Ordering::SeqCst) == 0 {
        assert!(
            Instant::now() < deadline,
            "both requests of the job must start waiting"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let waits = transport.rate_limit_waits();
    assert_eq!(
        waits.len(),
        1,
        "the snapshot must have one entry for the job: {waits:?}"
    );
    let long_resume = waits[0].resume_at;
    let offset = long_resume
        .duration_since(started)
        .expect("resume time is after the test start");
    assert!(
        offset >= Duration::from_millis(550) && offset <= Duration::from_millis(650),
        "the job's resume time must be the later server wait (about 600ms): {offset:?}"
    );
    for _ in 0..2 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        let waits = transport.rate_limit_waits();
        assert_eq!(waits.len(), 1, "the job wait must not alternate: {waits:?}");
        assert_eq!(
            waits[0].resume_at, long_resume,
            "a shorter server wait must not move the job's resume time earlier"
        );
    }

    let short_result = tokio::time::timeout(Duration::from_secs(2), short_task)
        .await
        .expect("the short wait must finish")
        .expect("join short wait");
    short_result.expect("short wait completes");
    let waits = transport.rate_limit_waits();
    assert_eq!(
        waits.len(),
        1,
        "the job wait must stay after the shorter request resumes: {waits:?}"
    );
    assert_eq!(waits[0].resume_at, long_resume);

    let long_result = tokio::time::timeout(Duration::from_secs(2), long_task)
        .await
        .expect("the long wait must finish")
        .expect("join long wait");
    long_result.expect("long wait completes");
    let polls = long_polls.load(Ordering::SeqCst);
    assert!(
        polls <= 20,
        "waiting on two servers must not wake the other request repeatedly: polls={polls}"
    );
    assert!(
        transport.rate_limit_waits().is_empty(),
        "the job wait ends when both requests are done"
    );
}

#[test]
fn long_retry_after_is_honored_never_shortened_and_huge_values_do_not_panic() {
    let url = Url::parse("https://hentaipaw.com/articles/1").expect("valid URL");
    let transport = rate_gate_transport(Duration::from_millis(10), Duration::from_secs(10));
    transport.note_rate_limit(&url, Some(Duration::from_secs(61)), 0, 0);
    let remaining = gate_remaining(&transport, &url).expect("deadline");
    assert!(
        remaining >= Duration::from_secs(60) && remaining <= Duration::from_secs(62),
        "Retry-After over 60 seconds must be honored: {remaining:?}"
    );
    transport.note_rate_limit(&url, Some(Duration::from_secs(1)), 0, 1);
    let extended = gate_remaining(&transport, &url).expect("deadline");
    assert!(
        extended + Duration::from_millis(50) >= remaining,
        "a later 429 must not shorten the server wait: {remaining:?} -> {extended:?}"
    );

    let huge = rate_gate_transport(Duration::from_millis(10), Duration::from_secs(10));
    huge.note_rate_limit(&url, Some(Duration::from_secs(u64::MAX)), 0, 0);
    let remaining = gate_remaining(&huge, &url).expect("deadline");
    assert!(
        remaining > Duration::from_secs(60) && remaining <= MAX_RATE_LIMIT_DELAY,
        "an extreme Retry-After must be capped once, not dropped: {remaining:?}"
    );

    let short = rate_gate_transport(Duration::from_millis(200), Duration::from_millis(10));
    short.note_rate_limit(&url, Some(Duration::ZERO), 0, 0);
    let remaining = gate_remaining(&short, &url).expect("deadline");
    assert!(
        remaining >= Duration::from_millis(150) && remaining <= Duration::from_millis(210),
        "Retry-After: 0 keeps the response retry backoff: {remaining:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn wait_for_gate_yields_after_a_cleared_hold_and_wakes_for_a_new_hold() {
    struct PollCounter<F> {
        inner: Pin<Box<F>>,
        polls: Arc<AtomicUsize>,
    }

    impl<F: Future> Future for PollCounter<F> {
        type Output = F::Output;

        fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
            let this = self.get_mut();
            this.polls.fetch_add(1, Ordering::SeqCst);
            this.inner.as_mut().poll(cx)
        }
    }

    let url = Url::parse("https://hentaipaw.com/articles/1").expect("valid URL");
    let tracking = RequestTracking {
        waiter: Some(RateLimitWaiter::Job("job".to_string())),
        hold_gated: true,
        ..RequestTracking::default()
    };

    let transport = rate_gate_transport(Duration::from_millis(10), Duration::from_secs(10));
    let (hold_tx, hold_rx) = watch::channel(false);
    transport.rate_limit_gate.set_hold(hold_rx);
    hold_tx.send_replace(true);
    hold_tx.send_replace(false);
    transport.note_rate_limit(&url, Some(Duration::from_millis(60)), 0, 0);
    let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
    let mut slot = None;
    let polls = Arc::new(AtomicUsize::new(0));
    let started = Instant::now();
    let counted = PollCounter {
        inner: Box::pin(transport.wait_for_gate(
            &url,
            &tracking,
            &RequestSide::Check,
            &budget,
            &mut slot,
        )),
        polls: Arc::clone(&polls),
    };
    counted.await.expect("rate-limit wait completes");
    let elapsed = started.elapsed();
    let polls = polls.load(Ordering::SeqCst);
    assert!(
        elapsed >= Duration::from_millis(45),
        "the gate must honor the deadline: {elapsed:?}"
    );
    assert!(
        polls <= 20,
        "a cleared hold must not make wait_for_gate wake repeatedly: polls={polls}, elapsed={elapsed:?}"
    );

    let transport = rate_gate_transport(Duration::from_millis(10), Duration::from_secs(10));
    let (hold_tx, hold_rx) = watch::channel(false);
    transport.rate_limit_gate.set_hold(hold_rx);
    hold_tx.send_replace(true);
    hold_tx.send_replace(false);
    transport.note_rate_limit(&url, Some(Duration::from_secs(61)), 0, 0);
    let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
    let mut slot = None;
    let wake_tx = hold_tx.clone();
    let wait = transport.wait_for_gate(&url, &tracking, &RequestSide::Check, &budget, &mut slot);
    let wake = async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        wake_tx.send_replace(true);
    };
    let (result, ()) =
        tokio::time::timeout(Duration::from_secs(10), async { tokio::join!(wait, wake) })
            .await
            .expect("a new hold must wake the rate-limit wait promptly");
    assert!(matches!(result, Err(TransportError::HoldBlocked)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connection_retries_wait_for_server_rate_limit_without_spending_budget() {
    let server =
        start_scripted_tls_server(100_000, Duration::from_millis(10), Duration::ZERO).await;
    let transport = Arc::new(scripted_tls_transport(
        &server,
        RetryPolicy {
            budget: Duration::from_millis(400),
            interval: Duration::from_millis(60),
            attempt_timeout: Duration::from_millis(200),
            response_retry_initial_delay: Duration::from_millis(10),
            rate_limit_retry_initial_delay: Duration::from_millis(10),
            ..RetryPolicy::default()
        },
    ));
    let url = tls_url(server.port);
    let fetch_transport = Arc::clone(&transport);
    let fetch_url = url.clone();
    let started = Instant::now();
    let task = tokio::spawn(async move {
        fetch_transport
            .fetch(SiteRequest::document(fetch_url))
            .await
            .result
    });
    let setup_deadline = Instant::now() + Duration::from_secs(3);
    while server.accepts.load(Ordering::SeqCst) < 2 {
        assert!(
            Instant::now() < setup_deadline,
            "connection retries never started"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    transport.note_rate_limit(&url, Some(Duration::from_millis(600)), 0, 0);
    // 진행 중이던 시도가 끝나고 대기로 들어갈 시간을 준 뒤 기준을 잡는다.
    tokio::time::sleep(Duration::from_millis(120)).await;
    let paused = server.accepts.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(220)).await;
    assert_eq!(
        server.accepts.load(Ordering::SeqCst),
        paused,
        "connection retries must not start while the server is rate-limited"
    );
    let resume_deadline = Instant::now() + Duration::from_secs(2);
    while server.accepts.load(Ordering::SeqCst) == paused {
        assert!(
            Instant::now() < resume_deadline,
            "connection retries did not resume after the rate-limit wait"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let result = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("connection retries must finish")
        .expect("join fetch");
    assert!(matches!(
        result,
        Err(TransportError::ConnectionResetExhausted)
    ));
    assert!(
        started.elapsed() >= Duration::from_millis(850),
        "the rate-limit wait must not consume the connection budget: {:?}",
        started.elapsed()
    );
}

struct OrderedHttpServer {
    base: Url,
    arrivals: Arc<StdMutex<Vec<String>>>,
    gates: Arc<StdMutex<HashMap<String, tokio::sync::oneshot::Receiver<()>>>>,
    task: JoinHandle<()>,
}

impl Drop for OrderedHttpServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl OrderedHttpServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ordered test server");
        let addr = listener.local_addr().expect("ordered server address");
        let arrivals = Arc::new(StdMutex::new(Vec::new()));
        let gates = Arc::new(StdMutex::new(HashMap::new()));
        let task = {
            let arrivals = Arc::clone(&arrivals);
            let gates = Arc::clone(&gates);
            tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let arrivals = Arc::clone(&arrivals);
                    let gates = Arc::clone(&gates);
                    tokio::spawn(async move {
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 1024];
                        loop {
                            match stream.read(&mut chunk).await {
                                Ok(0) | Err(_) => return,
                                Ok(read) => {
                                    buffer.extend_from_slice(&chunk[..read]);
                                    if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                                        break;
                                    }
                                }
                            }
                        }
                        let head = String::from_utf8_lossy(&buffer);
                        let path = head
                            .lines()
                            .next()
                            .and_then(|line| line.split_whitespace().nth(1))
                            .unwrap_or("/")
                            .to_string();
                        arrivals
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .push(path.clone());
                        let gate = gates
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .remove(&path);
                        if let Some(gate) = gate {
                            let _ = gate.await;
                        }
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                            )
                            .await;
                        let _ = stream.flush().await;
                        let _ = stream.shutdown().await;
                    });
                }
            })
        };
        Self {
            base: Url::parse(&format!("http://127.0.0.1:{}/", addr.port()))
                .expect("valid ordered server URL"),
            arrivals,
            gates,
            task,
        }
    }

    fn hold(&self, path: &str) -> tokio::sync::oneshot::Sender<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(path.to_string(), receiver);
        sender
    }

    fn url(&self, path: &str) -> Url {
        self.base.join(path).expect("valid ordered server path")
    }

    fn arrivals(&self) -> Vec<String> {
        self.arrivals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

/// 동작 3: 자리가 모자랄 때 쪽끼리 번갈아 쓰고, 같은 쪽(작업 하나)의
/// 요청은 기다리기 시작한 순서대로 나간다.
#[tokio::test(flavor = "current_thread")]
async fn request_slots_alternate_between_sides_and_keep_order_within_one_job() {
    let server = OrderedHttpServer::start().await;
    let origin = SiteOrigin::from_url(&server.base).expect("ordered server origin");
    let transport =
        Arc::new(ReqwestSiteTransport::loopback_only(origin).expect("loopback transport"));
    let mut gates = Vec::new();
    let mut hold_tasks = Vec::new();
    for index in 0..8 {
        let path = format!("/hold/{index}");
        gates.push(server.hold(&path));
        let transport = Arc::clone(&transport);
        let url = server.url(&path);
        hold_tasks.push(tokio::spawn(async move {
            transport.fetch(SiteRequest::document(url)).await
        }));
    }
    let deadline = Instant::now() + Duration::from_secs(2);
    while server.arrivals().len() < 8 {
        assert!(
            Instant::now() < deadline,
            "held requests never reached the server"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    let mut queued = Vec::new();
    for index in 1..=3u64 {
        let tracking = RequestTracking {
            waiter: Some(RateLimitWaiter::Job("job-a".to_string())),
            hold_gated: true,
            ..RequestTracking::default()
        };
        let transport = Arc::clone(&transport);
        let url = server.url(&format!("/job/{index}"));
        queued.push(tokio::spawn(async move {
            with_request_tracking(tracking, transport.fetch(SiteRequest::document(url))).await
        }));
        tokio::task::yield_now().await;
    }
    let listing_tracking = RequestTracking {
        waiter: Some(RateLimitWaiter::Listing("listing-1".to_string())),
        hold_gated: true,
        ..RequestTracking::default()
    };
    let listing_transport = Arc::clone(&transport);
    let listing_url = server.url("/listing");
    queued.push(tokio::spawn(async move {
        with_request_tracking(
            listing_tracking,
            listing_transport.fetch(SiteRequest::document(listing_url)),
        )
        .await
    }));
    tokio::task::yield_now().await;
    let cover_transport = Arc::clone(&transport);
    let cover_url = server.url("/cover");
    queued.push(tokio::spawn(async move {
        cover_transport
            .fetch_cover(SiteRequest::slide(cover_url), 1024)
            .await
    }));
    tokio::task::yield_now().await;
    let check_transport = Arc::clone(&transport);
    let check_url = server.url("/check");
    queued.push(tokio::spawn(async move {
        check_transport
            .fetch(SiteRequest::document(check_url))
            .await
    }));
    tokio::task::yield_now().await;

    // 대기 요청들이 자리 대기열에 들어가도록 잠시 둔다.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        server.arrivals().len(),
        8,
        "queued requests must wait while all seats are full: {:?}",
        server.arrivals()
    );

    let _ = gates.remove(0).send(());
    for task in queued {
        let _ = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("queued request did not finish on the freed seat")
            .expect("join queued request");
    }
    let queued_arrivals: Vec<String> = server
        .arrivals()
        .into_iter()
        .filter(|path| !path.starts_with("/hold/"))
        .collect();
    assert_eq!(
        queued_arrivals,
        vec!["/job/1", "/listing", "/cover", "/check", "/job/2", "/job/3"],
        "sides must alternate and one job's requests must keep their wait order"
    );

    for gate in gates {
        let _ = gate.send(());
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .expect("held request did not finish")
            .expect("join held request");
    }
}
