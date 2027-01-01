use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar};

use rcgen::{
    BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair,
    KeyUsagePurpose,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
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
    local_tls_material_with_alpn(&[b"http/1.1"])
}

#[allow(deprecated)] // ring은 Windows에서 NASM 없이 쓰는 선택한 제공자다.
fn local_tls_material_with_alpn(alpn: &[&[u8]]) -> (Vec<u8>, TlsAcceptor) {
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
    config.alpn_protocols = alpn.iter().map(|protocol| protocol.to_vec()).collect();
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

/// 서버가 TLS 핸드셰이크 응답 바이트를 쓰기 전에 활성 계수에서 빠진다.
/// 클라이언트가 그 응답을 받아 핸드셰이크를 끝내고 다음 연결을 시작하기 전에
/// 계수에서 빠지므로, 쓰기 뒤 서버가 잠깐 멈춰도 끝난 연결이 다음 연결과
/// 겹친 것으로 잡히지 않는다. 핸드셰이크 지연 구간처럼 연결 수립이 실제로
/// 겹치면 두 연결 모두 계수에 남아 계속 실패한다.
struct HandshakeActiveStream {
    inner: tokio::net::TcpStream,
    active: Arc<AtomicUsize>,
    counted: Arc<AtomicBool>,
}

impl HandshakeActiveStream {
    fn release(&self) {
        if self.counted.swap(false, Ordering::SeqCst) {
            self.active.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

impl Drop for HandshakeActiveStream {
    fn drop(&mut self) {
        self.release();
    }
}

impl AsyncRead for HandshakeActiveStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for HandshakeActiveStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if !buf.is_empty() {
            self.release();
        }
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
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
                    let stream = HandshakeActiveStream {
                        inner: stream,
                        active: Arc::clone(&active),
                        counted: Arc::new(AtomicBool::new(true)),
                    };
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
    // 성공 핸드셰이크에도 짧은 지연을 둬, 연결 수립이 실제로 겹치면 성공
    // 구간에서도 활성 계수가 2가 되어 시험이 계속 실패하게 한다.
    let server = start_scripted_tls_server_with_handshake_delay(
        2,
        Duration::from_millis(30),
        Duration::ZERO,
        Duration::from_millis(30),
    )
    .await;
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

// -----------------------------------------------------------------
// 게이트로 순서를 고정하는 TLS 서버와 최소 HTTP/2 프레임 서버
// -----------------------------------------------------------------

#[derive(Clone)]
struct TlsHttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Default for TlsHttpResponse {
    fn default() -> Self {
        Self {
            status: 200,
            headers: Vec::new(),
            body: b"cleared".to_vec(),
        }
    }
}

#[derive(Clone, Debug)]
struct TlsArrival {
    connection: usize,
    path: String,
    headers: std::collections::HashMap<String, String>,
    at: Instant,
}

/// TLS HTTP/1.1 서버. 연결별 핸드셰이크를 게이트로 붙잡거나, 경로별 응답·
/// 끊기를 게이트로 순서 있게 일으킨다. 연결은 `Connection: keep-alive`로 유지한다.
struct GatedTlsServer {
    port: u16,
    root_der: Vec<u8>,
    accepts: Arc<AtomicUsize>,
    arrivals: Arc<StdMutex<Vec<TlsArrival>>>,
    handshake_gates:
        Arc<StdMutex<std::collections::HashMap<usize, tokio::sync::oneshot::Receiver<()>>>>,
    response_gates:
        Arc<StdMutex<std::collections::HashMap<String, tokio::sync::oneshot::Receiver<()>>>>,
    close_gates:
        Arc<StdMutex<std::collections::HashMap<String, tokio::sync::oneshot::Receiver<()>>>>,
    close_next: Arc<StdMutex<std::collections::HashMap<String, usize>>>,
    close_after_response: Arc<StdMutex<std::collections::HashMap<String, usize>>>,
    responses: Arc<StdMutex<std::collections::HashMap<String, TlsHttpResponse>>>,
    task: JoinHandle<()>,
}

impl Drop for GatedTlsServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl GatedTlsServer {
    async fn start(stall_handshake_from: Option<usize>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("게이트 TLS 서버를 연다");
        let port = listener.local_addr().expect("게이트 TLS 주소").port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let arrivals = Arc::new(StdMutex::new(Vec::new()));
        let handshake_gates = Arc::new(StdMutex::new(std::collections::HashMap::new()));
        let response_gates = Arc::new(StdMutex::new(std::collections::HashMap::new()));
        let close_gates = Arc::new(StdMutex::new(std::collections::HashMap::new()));
        let close_next = Arc::new(StdMutex::new(std::collections::HashMap::new()));
        let close_after_response = Arc::new(StdMutex::new(std::collections::HashMap::new()));
        let responses: Arc<StdMutex<std::collections::HashMap<String, TlsHttpResponse>>> =
            Arc::new(StdMutex::new(std::collections::HashMap::new()));
        let (root_der, acceptor) = local_tls_material();
        let task = {
            let accepts = Arc::clone(&accepts);
            let arrivals = Arc::clone(&arrivals);
            let handshake_gates = Arc::clone(&handshake_gates);
            let response_gates = Arc::clone(&response_gates);
            let close_gates = Arc::clone(&close_gates);
            let close_next = Arc::clone(&close_next);
            let close_after_response = Arc::clone(&close_after_response);
            let responses = Arc::clone(&responses);
            tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let connection = accepts.fetch_add(1, Ordering::SeqCst) + 1;
                    let acceptor = acceptor.clone();
                    let arrivals = Arc::clone(&arrivals);
                    let handshake_gates = Arc::clone(&handshake_gates);
                    let response_gates = Arc::clone(&response_gates);
                    let close_gates = Arc::clone(&close_gates);
                    let close_next = Arc::clone(&close_next);
                    let close_after_response = Arc::clone(&close_after_response);
                    let responses = Arc::clone(&responses);
                    tokio::spawn(async move {
                        let gate = handshake_gates
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .remove(&connection);
                        if let Some(gate) = gate {
                            let _ = gate.await;
                        }
                        if stall_handshake_from.is_some_and(|from| connection >= from) {
                            std::future::pending::<()>().await;
                        }
                        let Ok(mut tls) = acceptor.accept(stream).await else {
                            return;
                        };
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 1024];
                        loop {
                            let head = loop {
                                if let Some(position) =
                                    buffer.windows(4).position(|window| window == b"\r\n\r\n")
                                {
                                    let head =
                                        String::from_utf8_lossy(&buffer[..position]).into_owned();
                                    buffer.drain(..position + 4);
                                    break head;
                                }
                                match tls.read(&mut chunk).await {
                                    Ok(0) | Err(_) => return,
                                    Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                                }
                            };
                            let mut lines = head.lines();
                            let path = lines
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_string();
                            let mut headers = std::collections::HashMap::new();
                            for line in lines {
                                if let Some((name, value)) = line.split_once(':') {
                                    headers.insert(
                                        name.trim().to_ascii_lowercase(),
                                        value.trim().to_string(),
                                    );
                                }
                            }
                            arrivals
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .push(TlsArrival {
                                    connection,
                                    path: path.clone(),
                                    headers,
                                    at: Instant::now(),
                                });
                            let close_gate = close_gates
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .remove(&path);
                            if let Some(gate) = close_gate {
                                let _ = gate.await;
                                return;
                            }
                            let should_close = {
                                let mut close_next = close_next
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                match close_next.get_mut(&path) {
                                    Some(remaining) if *remaining > 0 => {
                                        *remaining -= 1;
                                        true
                                    }
                                    _ => false,
                                }
                            };
                            if should_close {
                                return;
                            }
                            let gate = response_gates
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .remove(&path);
                            if let Some(gate) = gate {
                                let _ = gate.await;
                            }
                            let response = responses
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .get(&path)
                                .cloned()
                                .unwrap_or_default();
                            let reason = match response.status {
                                200 => "OK",
                                429 => "Too Many Requests",
                                500 => "Internal Server Error",
                                _ => "Status",
                            };
                            let mut head = format!(
                                "HTTP/1.1 {} {}\r\nContent-Length: {}\r\n",
                                response.status,
                                reason,
                                response.body.len()
                            );
                            for (name, value) in &response.headers {
                                head.push_str(&format!("{name}: {value}\r\n"));
                            }
                            head.push_str("\r\n");
                            let mut bytes = head.into_bytes();
                            bytes.extend_from_slice(&response.body);
                            if tls.write_all(&bytes).await.is_err() {
                                return;
                            }
                            let _ = tls.flush().await;
                            let should_close_after = {
                                let mut close_after_response = close_after_response
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                match close_after_response.get_mut(&path) {
                                    Some(remaining) if *remaining > 0 => {
                                        *remaining -= 1;
                                        true
                                    }
                                    _ => false,
                                }
                            };
                            if should_close_after {
                                return;
                            }
                        }
                    });
                }
            })
        };
        Self {
            port,
            root_der,
            accepts,
            arrivals,
            handshake_gates,
            response_gates,
            close_gates,
            close_next,
            close_after_response,
            responses,
            task,
        }
    }

    fn gate_handshake(&self, connection: usize) -> tokio::sync::oneshot::Sender<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.handshake_gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(connection, receiver);
        sender
    }

    fn gate_response(&self, path: &str) -> tokio::sync::oneshot::Sender<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.response_gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(path.to_string(), receiver);
        sender
    }

    fn gate_close(&self, path: &str) -> tokio::sync::oneshot::Sender<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.close_gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(path.to_string(), receiver);
        sender
    }

    fn close_next(&self, path: &str, count: usize) {
        self.close_next
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(path.to_string(), count);
    }

    fn close_after_response(&self, path: &str, count: usize) {
        self.close_after_response
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(path.to_string(), count);
    }

    fn set_response(&self, path: &str, status: u16, headers: &[(&str, &str)], body: &[u8]) {
        self.responses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(
                path.to_string(),
                TlsHttpResponse {
                    status,
                    headers: headers
                        .iter()
                        .map(|(name, value)| (name.to_string(), value.to_string()))
                        .collect(),
                    body: body.to_vec(),
                },
            );
    }

    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("https://127.0.0.1:{}{path}", self.port))
            .expect("유효한 게이트 TLS URL")
    }

    fn arrivals(&self) -> Vec<TlsArrival> {
        self.arrivals
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn arrivals_for(&self, path: &str) -> Vec<TlsArrival> {
        self.arrivals()
            .into_iter()
            .filter(|arrival| arrival.path == path)
            .collect()
    }

    fn transport_with_read_timeout(
        &self,
        read_timeout: Duration,
        retry: RetryPolicy,
    ) -> ReqwestSiteTransport {
        let url = self.url("/");
        let origin = SiteOrigin::from_url(&url).expect("유효한 게이트 출처");
        let root =
            reqwest::Certificate::from_der(&self.root_der).expect("유효한 게이트 루트 인증서");
        ReqwestSiteTransport::with_policy_and_extra_roots(origin, read_timeout, retry, vec![root])
            .expect("게이트 전송을 만든다")
    }
}

async fn poll_once<F: Future + Unpin>(future: &mut F) -> Poll<F::Output> {
    std::future::poll_fn(|cx| Poll::Ready(Pin::new(&mut *future).poll(cx))).await
}

fn spawn_fetch(
    transport: &Arc<ReqwestSiteTransport>,
    request: SiteRequest,
) -> JoinHandle<Result<SiteResponse, TransportError>> {
    let transport = Arc::clone(transport);
    tokio::spawn(async move { transport.fetch(request).await.result })
}

fn spawn_tracked_fetch(
    transport: &Arc<ReqwestSiteTransport>,
    tracking: RequestTracking,
    request: SiteRequest,
) -> JoinHandle<Result<SiteResponse, TransportError>> {
    let transport = Arc::clone(transport);
    tokio::spawn(async move {
        with_request_tracking(tracking, transport.fetch(request))
            .await
            .result
    })
}

async fn fetch_within(
    transport: &ReqwestSiteTransport,
    request: SiteRequest,
    timeout: Duration,
    context: &str,
) -> FetchOutcome {
    tokio::time::timeout(timeout, transport.fetch(request))
        .await
        .unwrap_or_else(|_| panic!("{context}: {timeout:?} 안에 끝나지 않았다"))
}

async fn join_within<T>(handle: JoinHandle<T>, timeout: Duration, context: &str) -> T {
    tokio::time::timeout(timeout, handle)
        .await
        .unwrap_or_else(|_| panic!("{context}: {timeout:?} 안에 끝나지 않았다"))
        .expect("시험 태스크가 패닉 없이 끝나야 한다")
}

async fn wait_until(mut condition: impl FnMut() -> bool, context: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "{context}: 10초 안에 조건을 만족하지 못했다"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait_for_gated_arrivals(server: &GatedTlsServer, path: &str, count: usize) {
    wait_until(
        || server.arrivals_for(path).len() >= count,
        &format!("{path} 요청 {count}회 도착"),
    )
    .await;
}

async fn wait_for_accepts(accepts: &AtomicUsize, count: usize) {
    wait_until(
        || accepts.load(Ordering::SeqCst) >= count,
        &format!("TCP 연결 {count}회 수락"),
    )
    .await;
}

#[derive(Clone, Copy)]
enum H2Fresh {
    Stall,
    RespondAfter(Duration),
}

#[derive(Clone, Copy)]
enum H2Close {
    Cut,
    GoAway(u32),
}

#[derive(Clone, Copy)]
enum H2Mode {
    GoAway {
        requests: usize,
        goaway_delay: Duration,
        fresh: H2Fresh,
    },
    CutReusedThenServeFresh,
    ResetAfterPrime {
        reason: u32,
    },
    StreamLimitThenClose {
        close: H2Close,
    },
}

#[derive(Clone, Debug)]
struct H2Arrival {
    connection: usize,
}

struct H2TestServer {
    port: u16,
    root_der: Vec<u8>,
    accepts: Arc<AtomicUsize>,
    requests: Arc<StdMutex<Vec<H2Arrival>>>,
    handshake_gates:
        Arc<StdMutex<std::collections::HashMap<usize, tokio::sync::oneshot::Receiver<()>>>>,
    close_gates:
        Arc<StdMutex<std::collections::HashMap<usize, tokio::sync::oneshot::Receiver<()>>>>,
    task: JoinHandle<()>,
}

impl Drop for H2TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl H2TestServer {
    async fn start(mode: H2Mode, stall_handshake_from: Option<usize>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("HTTP/2 시험 서버를 연다");
        let port = listener.local_addr().expect("HTTP/2 시험 주소").port();
        let accepts = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(StdMutex::new(Vec::new()));
        let handshake_gates = Arc::new(StdMutex::new(std::collections::HashMap::new()));
        let close_gates = Arc::new(StdMutex::new(std::collections::HashMap::new()));
        let (root_der, acceptor) = local_tls_material_with_alpn(&[b"h2"]);
        let task = {
            let accepts = Arc::clone(&accepts);
            let requests = Arc::clone(&requests);
            let handshake_gates = Arc::clone(&handshake_gates);
            let close_gates = Arc::clone(&close_gates);
            tokio::spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    let connection = accepts.fetch_add(1, Ordering::SeqCst) + 1;
                    let acceptor = acceptor.clone();
                    let requests = Arc::clone(&requests);
                    let handshake_gates = Arc::clone(&handshake_gates);
                    let close_gates = Arc::clone(&close_gates);
                    tokio::spawn(async move {
                        let close_gate = close_gates
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .remove(&connection);
                        let gate = handshake_gates
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .remove(&connection);
                        if let Some(gate) = gate {
                            let _ = gate.await;
                        }
                        if stall_handshake_from.is_some_and(|from| connection >= from) {
                            std::future::pending::<()>().await;
                        }
                        let Ok(tls) = acceptor.accept(stream).await else {
                            return;
                        };
                        match mode {
                            H2Mode::GoAway {
                                requests: target,
                                goaway_delay,
                                ..
                            } if connection == 1 => {
                                h2_goaway_connection(
                                    tls,
                                    connection,
                                    target,
                                    goaway_delay,
                                    requests,
                                )
                                .await;
                            }
                            H2Mode::GoAway { fresh, .. } => match fresh {
                                H2Fresh::Stall => std::future::pending::<()>().await,
                                H2Fresh::RespondAfter(delay) => {
                                    h2_respond_connection(tls, connection, delay, requests).await;
                                }
                            },
                            H2Mode::CutReusedThenServeFresh => {
                                if connection == 1 {
                                    h2_cut_second_request_connection(tls, connection, requests)
                                        .await;
                                } else {
                                    h2_respond_connection(
                                        tls,
                                        connection,
                                        Duration::ZERO,
                                        requests,
                                    )
                                    .await;
                                }
                            }
                            H2Mode::ResetAfterPrime { reason } => {
                                h2_reset_after_prime_connection(tls, connection, reason, requests)
                                    .await;
                            }
                            H2Mode::StreamLimitThenClose { close } => {
                                if connection == 1 {
                                    h2_stream_limit_then_close(
                                        tls, connection, close, requests, close_gate,
                                    )
                                    .await;
                                } else {
                                    h2_respond_connection(
                                        tls,
                                        connection,
                                        Duration::ZERO,
                                        requests,
                                    )
                                    .await;
                                }
                            }
                        }
                    });
                }
            })
        };
        Self {
            port,
            root_der,
            accepts,
            requests,
            handshake_gates,
            close_gates,
            task,
        }
    }

    fn gate_handshake(&self, connection: usize) -> tokio::sync::oneshot::Sender<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.handshake_gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(connection, receiver);
        sender
    }

    fn gate_connection_close(&self, connection: usize) -> tokio::sync::oneshot::Sender<()> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        self.close_gates
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(connection, receiver);
        sender
    }

    fn url(&self, path: &str) -> Url {
        Url::parse(&format!("https://127.0.0.1:{}{path}", self.port)).expect("유효한 HTTP/2 URL")
    }

    fn requests(&self) -> Vec<H2Arrival> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn transport(&self, read_timeout: Duration, retry: RetryPolicy) -> ReqwestSiteTransport {
        let url = self.url("/");
        let origin = SiteOrigin::from_url(&url).expect("유효한 HTTP/2 출처");
        let root =
            reqwest::Certificate::from_der(&self.root_der).expect("유효한 HTTP/2 루트 인증서");
        ReqwestSiteTransport::with_policy_and_extra_roots(origin, read_timeout, retry, vec![root])
            .expect("HTTP/2 전송을 만든다")
    }
}

fn h2_frame(frame_type: u8, flags: u8, stream_id: u32, payload: &[u8]) -> Vec<u8> {
    let length = payload.len();
    let mut frame = Vec::with_capacity(9 + length);
    frame.push((length >> 16) as u8);
    frame.push((length >> 8) as u8);
    frame.push(length as u8);
    frame.push(frame_type);
    frame.push(flags);
    frame.extend_from_slice(&(stream_id & 0x7fff_ffff).to_be_bytes());
    frame.extend_from_slice(payload);
    frame
}

async fn h2_read_frame<R: AsyncReadExt + Unpin>(reader: &mut R) -> Option<(u8, u8, u32, Vec<u8>)> {
    let mut header = [0u8; 9];
    reader.read_exact(&mut header).await.ok()?;
    let length = (u32::from(header[0]) << 16) | (u32::from(header[1]) << 8) | u32::from(header[2]);
    let frame_type = header[3];
    let flags = header[4];
    let stream_id = u32::from_be_bytes([header[5], header[6], header[7], header[8]]) & 0x7fff_ffff;
    let mut payload = vec![0u8; length as usize];
    reader.read_exact(&mut payload).await.ok()?;
    Some((frame_type, flags, stream_id, payload))
}

async fn h2_read_preface<R: AsyncReadExt + Unpin>(reader: &mut R) -> bool {
    let mut preface = [0u8; 24];
    reader.read_exact(&mut preface).await.is_ok() && &preface == b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n"
}

fn h2_response_frames(stream_id: u32, body: &[u8]) -> Vec<u8> {
    let mut frames = h2_frame(1, 0x4, stream_id, &[0x88]);
    frames.extend_from_slice(&h2_frame(0, 0x1, stream_id, body));
    frames
}

async fn h2_goaway_connection(
    mut tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    connection: usize,
    target: usize,
    goaway_delay: Duration,
    requests: Arc<StdMutex<Vec<H2Arrival>>>,
) {
    if !h2_read_preface(&mut tls).await {
        return;
    }
    if tls.write_all(&h2_frame(4, 0, 0, &[])).await.is_err() {
        return;
    }
    let mut seen = 0usize;
    let mut goaway_sent = false;
    while let Some((frame_type, flags, stream_id, payload)) = h2_read_frame(&mut tls).await {
        match frame_type {
            4 if flags & 0x1 == 0 => {
                let _ = tls.write_all(&h2_frame(4, 0x1, 0, &[])).await;
            }
            6 if flags & 0x1 == 0 => {
                let _ = tls.write_all(&h2_frame(6, 0x1, 0, &payload)).await;
            }
            1 if stream_id != 0 => {
                seen += 1;
                requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(H2Arrival { connection });
                if seen == target && !goaway_sent {
                    goaway_sent = true;
                    if !goaway_delay.is_zero() {
                        tokio::time::sleep(goaway_delay).await;
                    }
                    let mut goaway = Vec::new();
                    goaway.extend_from_slice(&0u32.to_be_bytes());
                    goaway.extend_from_slice(&0u32.to_be_bytes());
                    let _ = tls.write_all(&h2_frame(7, 0, 0, &goaway)).await;
                    let _ = tls.flush().await;
                }
            }
            _ => {}
        }
    }
}

async fn h2_respond_connection(
    tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    connection: usize,
    delay: Duration,
    requests: Arc<StdMutex<Vec<H2Arrival>>>,
) {
    let (mut reader, writer) = tokio::io::split(tls);
    let writer = Arc::new(tokio::sync::Mutex::new(writer));
    if !h2_read_preface(&mut reader).await {
        return;
    }
    {
        let mut writer = writer.lock().await;
        if writer.write_all(&h2_frame(4, 0, 0, &[])).await.is_err() {
            return;
        }
        let _ = writer.flush().await;
    }
    while let Some((frame_type, flags, stream_id, payload)) = h2_read_frame(&mut reader).await {
        match frame_type {
            4 if flags & 0x1 == 0 => {
                let mut writer = writer.lock().await;
                let _ = writer.write_all(&h2_frame(4, 0x1, 0, &[])).await;
            }
            6 if flags & 0x1 == 0 => {
                let mut writer = writer.lock().await;
                let _ = writer.write_all(&h2_frame(6, 0x1, 0, &payload)).await;
            }
            1 if stream_id != 0 => {
                requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(H2Arrival { connection });
                let writer = Arc::clone(&writer);
                tokio::spawn(async move {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    let mut writer = writer.lock().await;
                    let _ = writer
                        .write_all(&h2_response_frames(stream_id, b"cleared"))
                        .await;
                    let _ = writer.flush().await;
                });
            }
            _ => {}
        }
    }
}

async fn h2_cut_second_request_connection(
    mut tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    connection: usize,
    requests: Arc<StdMutex<Vec<H2Arrival>>>,
) {
    if !h2_read_preface(&mut tls).await {
        return;
    }
    if tls.write_all(&h2_frame(4, 0, 0, &[])).await.is_err() {
        return;
    }
    let mut served = 0usize;
    while let Some((frame_type, flags, stream_id, payload)) = h2_read_frame(&mut tls).await {
        match frame_type {
            4 if flags & 0x1 == 0 => {
                let _ = tls.write_all(&h2_frame(4, 0x1, 0, &[])).await;
            }
            6 if flags & 0x1 == 0 => {
                let _ = tls.write_all(&h2_frame(6, 0x1, 0, &payload)).await;
            }
            1 if stream_id != 0 => {
                served += 1;
                requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(H2Arrival { connection });
                if served == 1 {
                    let _ = tls
                        .write_all(&h2_response_frames(stream_id, b"cleared"))
                        .await;
                    let _ = tls.flush().await;
                } else {
                    return;
                }
            }
            _ => {}
        }
    }
}

async fn h2_reset_after_prime_connection(
    mut tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    connection: usize,
    reason: u32,
    requests: Arc<StdMutex<Vec<H2Arrival>>>,
) {
    if !h2_read_preface(&mut tls).await {
        return;
    }
    if tls.write_all(&h2_frame(4, 0, 0, &[])).await.is_err() {
        return;
    }
    let mut served = 0usize;
    while let Some((frame_type, flags, stream_id, payload)) = h2_read_frame(&mut tls).await {
        match frame_type {
            4 if flags & 0x1 == 0 => {
                let _ = tls.write_all(&h2_frame(4, 0x1, 0, &[])).await;
            }
            6 if flags & 0x1 == 0 => {
                let _ = tls.write_all(&h2_frame(6, 0x1, 0, &payload)).await;
            }
            1 if stream_id != 0 => {
                served += 1;
                requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(H2Arrival { connection });
                if served == 1 {
                    let _ = tls
                        .write_all(&h2_response_frames(stream_id, b"cleared"))
                        .await;
                } else {
                    let _ = tls
                        .write_all(&h2_frame(3, 0, stream_id, &reason.to_be_bytes()))
                        .await;
                }
                let _ = tls.flush().await;
            }
            _ => {}
        }
    }
}

async fn h2_stream_limit_then_close(
    mut tls: tokio_rustls::server::TlsStream<tokio::net::TcpStream>,
    connection: usize,
    close: H2Close,
    requests: Arc<StdMutex<Vec<H2Arrival>>>,
    close_gate: Option<tokio::sync::oneshot::Receiver<()>>,
) {
    if !h2_read_preface(&mut tls).await {
        return;
    }
    let mut settings = Vec::new();
    settings.extend_from_slice(&3u16.to_be_bytes());
    settings.extend_from_slice(&1u32.to_be_bytes());
    if tls.write_all(&h2_frame(4, 0, 0, &settings)).await.is_err() {
        return;
    }
    let _ = tls.flush().await;
    while let Some((frame_type, flags, stream_id, payload)) = h2_read_frame(&mut tls).await {
        match frame_type {
            4 if flags & 0x1 == 0 => {
                let _ = tls.write_all(&h2_frame(4, 0x1, 0, &[])).await;
            }
            6 if flags & 0x1 == 0 => {
                let _ = tls.write_all(&h2_frame(6, 0x1, 0, &payload)).await;
            }
            1 if stream_id != 0 => {
                requests
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(H2Arrival { connection });
                if let Some(close_gate) = close_gate {
                    let _ = close_gate.await;
                    match close {
                        H2Close::Cut => {}
                        H2Close::GoAway(error_code) => {
                            let mut goaway = Vec::new();
                            goaway.extend_from_slice(&0u32.to_be_bytes());
                            goaway.extend_from_slice(&error_code.to_be_bytes());
                            let _ = tls.write_all(&h2_frame(7, 0, 0, &goaway)).await;
                            let _ = tls.flush().await;
                        }
                    }
                }
                return;
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwitchedRequestEnd {
    Continues,
    Finishes,
    Cancelled,
}

async fn switched_request_releases_the_connection_turn(end: SwitchedRequestEnd) {
    let server = GatedTlsServer::start(None).await;
    let transport = Arc::new(server.transport_with_read_timeout(
        Duration::from_secs(5),
        RetryPolicy::new(
            Duration::from_secs(5),
            Duration::from_millis(10),
            Duration::from_secs(10),
        ),
    ));
    if end == SwitchedRequestEnd::Finishes {
        server.set_response("/b", 200, &[("connection", "close")], b"cleared");
        server.close_after_response("/b", 1);
    }
    let second_handshake = server.gate_handshake(2);
    let a_response = server.gate_response("/a");
    let b_response = if end == SwitchedRequestEnd::Finishes {
        None
    } else {
        Some(server.gate_response("/b"))
    };
    let a_url = server.url("/a");
    let b_url = server.url("/b");
    let c_url = server.url("/c");
    let a_task = spawn_fetch(&transport, SiteRequest::document(a_url));
    wait_for_gated_arrivals(&server, "/a", 1).await;
    let b_task = spawn_fetch(&transport, SiteRequest::document(b_url));
    wait_for_accepts(&server.accepts, 2).await;
    a_response.send(()).expect("A 응답을 놓아준다");
    wait_for_gated_arrivals(&server, "/b", 1).await;
    let b_arrival = server.arrivals_for("/b").remove(0);
    assert_eq!(
        b_arrival.connection, 1,
        "B는 자기 핸드셰이크가 붙잡힌 동안 A의 풀 연결로 갈아타야 한다"
    );
    let mut b_task = Some(b_task);
    match end {
        SwitchedRequestEnd::Continues => {}
        SwitchedRequestEnd::Finishes => {
            let b_result = join_within(
                b_task.take().expect("B 태스크"),
                Duration::from_secs(5),
                "B 끝나기",
            )
            .await
            .expect("B 성공해야 한다");
            assert_eq!(b_result.bytes, b"cleared", "B는 다음 요청 전에 끝나야 한다");
        }
        SwitchedRequestEnd::Cancelled => {
            let handle = b_task.take().expect("B 태스크");
            handle.abort();
            let _ = handle.await;
        }
    }
    let c_task = spawn_fetch(&transport, SiteRequest::document(c_url));
    let c_result = join_within(
        c_task,
        Duration::from_secs(3),
        &format!("{end:?}: 다음 새 연결은 갈아탄 요청의 버려진 연결기를 기다리지 않아야 한다"),
    )
    .await
    .expect("C가 자기 새 연결로 성공해야 한다");
    assert_eq!(c_result.bytes, b"cleared");
    let c_arrivals = server.arrivals_for("/c");
    assert_eq!(c_arrivals.len(), 1, "{end:?}: C가 한 번만 나가야 한다");
    if end == SwitchedRequestEnd::Finishes {
        assert_eq!(
            c_arrivals[0].connection, 3,
            "Finishes: C는 B가 돌려준 연결을 다시 쓰지 않고 새 연결로 나가야 한다"
        );
    }
    let a_result = join_within(a_task, Duration::from_secs(5), "A 끝나기")
        .await
        .expect("A 성공해야 한다");
    assert_eq!(a_result.bytes, b"cleared");
    if let Some(b_response) = b_response {
        b_response.send(()).expect("B 응답을 놓아준다");
        if end == SwitchedRequestEnd::Continues {
            let b_result = join_within(
                b_task.take().expect("B 태스크"),
                Duration::from_secs(5),
                "B 끝나기",
            )
            .await
            .expect("B 성공해야 한다");
            assert_eq!(b_result.bytes, b"cleared");
        }
    }
    drop(second_handshake);
}

/// 계약 2: 갈아탄 요청이 계속 응답을 기다리든, 이미 끝났든, 취소됐든 그 요청이
/// 만들던 연결의 차례를 붙잡아 같은 호스트의 다음 새 연결을 늦추지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switched_request_releases_the_connection_turn_for_the_next_request() {
    for end in [
        SwitchedRequestEnd::Finishes,
        SwitchedRequestEnd::Continues,
        SwitchedRequestEnd::Cancelled,
    ] {
        switched_request_releases_the_connection_turn(end).await;
    }
}

/// 계약 2: 갈아탄 요청이 풀의 연결에서 응답을 기다리는 시간은 연결 예산에
/// 들지 않는다. 그 사이 예산이 지나도 다음 새 연결은 새 예산으로 여러 번
/// 시도한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switched_request_does_not_keep_its_connection_budget_while_waiting() {
    let server = GatedTlsServer::start(Some(2)).await;
    let transport = Arc::new(server.transport_with_read_timeout(
        Duration::from_secs(5),
        RetryPolicy::new(
            Duration::from_millis(400),
            Duration::from_millis(20),
            Duration::from_millis(150),
        ),
    ));
    let a_response = server.gate_response("/a");
    let b_response = server.gate_response("/b");
    let a_url = server.url("/a");
    let b_url = server.url("/b");
    let a_task = spawn_fetch(&transport, SiteRequest::document(a_url));
    wait_for_gated_arrivals(&server, "/a", 1).await;
    let b_task = spawn_fetch(&transport, SiteRequest::document(b_url));
    wait_for_accepts(&server.accepts, 2).await;
    a_response.send(()).expect("A 응답을 놓아준다");
    wait_for_gated_arrivals(&server, "/b", 1).await;
    assert_eq!(
        server.arrivals_for("/b")[0].connection,
        1,
        "B는 A의 풀 연결로 갈아타야 한다"
    );

    // B가 버려진 연결 예산보다 오래 풀 연결의 응답을 기다린다.
    tokio::time::sleep(Duration::from_millis(600)).await;
    let accepts_before = server.accepts.load(Ordering::SeqCst);
    let c_result = fetch_within(
        &transport,
        SiteRequest::document(server.url("/c")),
        Duration::from_secs(4),
        "C는 자기 새 연결 예산 안에 끝나야 한다",
    )
    .await;
    assert!(
        matches!(
            c_result.result,
            Err(TransportError::ConnectionResetExhausted)
        ),
        "C는 새 연결 예산을 다 써야 한다: {:?}",
        c_result.result
    );
    let accepts_after = server.accepts.load(Ordering::SeqCst);
    assert!(
        accepts_after >= accepts_before + 2,
        "C는 새 연결 예산으로 두 번 이상 시도해야 한다: 전={accepts_before}, 후={accepts_after}"
    );
    b_response.send(()).expect("B 응답을 놓아준다");
    let b_result = join_within(b_task, Duration::from_secs(5), "B 끝나기")
        .await
        .expect("B 성공해야 한다");
    assert_eq!(b_result.bytes, b"cleared");
    let a_result = join_within(a_task, Duration::from_secs(5), "A 끝나기")
        .await
        .expect("A 성공해야 한다");
    assert_eq!(a_result.bytes, b"cleared");
}

/// 계약 5: 갈아탄 요청의 전송 시각은 실제로 보낸 때보다 늦지 않아야 한다.
/// 풀 연결이 아직 풀에 들어오기 전 시각을 기준으로 그보다 이르거나 같아야 한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switched_request_records_a_conservative_send_time() {
    let server = GatedTlsServer::start(None).await;
    let transport = Arc::new(server.transport_with_read_timeout(
        Duration::from_secs(5),
        RetryPolicy::new(
            Duration::from_secs(5),
            Duration::from_millis(10),
            Duration::from_secs(5),
        ),
    ));
    let second_handshake = server.gate_handshake(2);
    let a_response = server.gate_response("/a");
    let a_url = server.url("/a");
    let b_url = server.url("/b");
    let a_task = spawn_fetch(&transport, SiteRequest::document(a_url));
    wait_for_gated_arrivals(&server, "/a", 1).await;
    let b_task = spawn_fetch(&transport, SiteRequest::document(b_url));
    wait_for_accepts(&server.accepts, 2).await;
    let before_pool_available = tokio::time::Instant::from_std(Instant::now());
    a_response.send(()).expect("A 응답을 놓아준다");
    let b_result = join_within(b_task, Duration::from_secs(5), "B 끝나기")
        .await
        .expect("B가 갈아타 성공해야 한다");
    assert_eq!(b_result.bytes, b"cleared");
    assert!(
        b_result.sent_at <= before_pool_available,
        "갈아탄 요청의 sent_at은 실제 전송보다 이르거나 같아야 한다: sent_at={:?}, 풀 준비 뒤={:?}",
        b_result.sent_at,
        before_pool_available
    );
    let a_result = join_within(a_task, Duration::from_secs(5), "A 끝나기")
        .await
        .expect("A 성공해야 한다");
    assert_eq!(a_result.bytes, b"cleared");
    drop(second_handshake);
}

async fn wait_for_h2_requests(server: &H2TestServer, count: usize) {
    wait_until(
        || server.requests().len() >= count,
        &format!("HTTP/2 요청 {count}회 도착"),
    )
    .await;
}

/// 이슈 재현 1: 다른 요청의 HTTP/2 연결로 갈아탄 요청의 연결이
/// `GOAWAY(NO_ERROR, last_stream_id=0)`로 끊기고 새 TLS 핸드셰이크가 답하지
/// 않으면, 재연결 대기 시간은 응답 헤더 제한에 들지 않는다. 연결 예산을 다 쓴
/// 뒤 `response_timeout`이 아니라 연결 실패로 끝난다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_switched_http2_request_reconnects_without_a_header_timeout() {
    let server = H2TestServer::start(
        H2Mode::GoAway {
            requests: 3,
            goaway_delay: Duration::ZERO,
            fresh: H2Fresh::Stall,
        },
        Some(2),
    )
    .await;
    let first_handshake = server.gate_handshake(1);
    let transport = Arc::new(server.transport(
        Duration::from_millis(600),
        RetryPolicy::new(
            Duration::from_millis(1200),
            Duration::from_millis(20),
            Duration::from_millis(200),
        ),
    ));
    let a_url = server.url("/a");
    let b_url = server.url("/b");
    let c_url = server.url("/c");
    let a_task = spawn_fetch(&transport, SiteRequest::document(a_url));
    wait_for_accepts(&server.accepts, 1).await;
    let b_task = spawn_fetch(&transport, SiteRequest::document(b_url));
    // B는 A가 호스트 연결 차례를 쥐고 있는 동안 자기 연결기를 시작해야 한다.
    tokio::time::sleep(Duration::from_millis(50)).await;
    first_handshake.send(()).expect("첫 핸드셰이크를 놓아준다");
    wait_for_h2_requests(&server, 1).await;
    let c_task = spawn_fetch(&transport, SiteRequest::document(c_url));
    wait_for_h2_requests(&server, 3).await;
    assert!(
        server.accepts.load(Ordering::SeqCst) >= 2,
        "갈아탄 요청이 두 번째 연결 시도를 시작했어야 한다"
    );
    let (a, b, c) = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::join!(a_task, b_task, c_task)
    })
    .await
    .expect("모든 요청이 연결 예산 안에 끝나야 한다");
    for (label, outcome) in [
        ("A", a.expect("A 태스크")),
        ("B", b.expect("B 태스크")),
        ("C", c.expect("C 태스크")),
    ] {
        assert!(
            matches!(outcome, Err(TransportError::ConnectionResetExhausted)),
            "{label}은 응답 시간 초과가 아니라 연결 실패로 끝나야 한다: {:?}",
            outcome
        );
    }
}

/// 계약 1: 갈아탄 요청이 새 연결로 다시 보낸 뒤에는 연결이 준비된 때부터
/// 응답 헤더 제한을 처음부터 다시 준다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_reconnected_http2_request_gets_a_fresh_header_timeout() {
    let read_timeout = Duration::from_secs(3);
    let goaway_delay = Duration::from_secs(2);
    let response_delay = Duration::from_millis(1500);
    let server = H2TestServer::start(
        H2Mode::GoAway {
            requests: 3,
            goaway_delay,
            fresh: H2Fresh::RespondAfter(response_delay),
        },
        None,
    )
    .await;
    let first_handshake = server.gate_handshake(1);
    let transport = Arc::new(server.transport(
        read_timeout,
        RetryPolicy::new(
            Duration::from_secs(10),
            Duration::from_millis(20),
            Duration::from_secs(5),
        ),
    ));
    let a_url = server.url("/a");
    let b_url = server.url("/b");
    let c_url = server.url("/c");
    let a_task = spawn_fetch(&transport, SiteRequest::document(a_url));
    wait_for_accepts(&server.accepts, 1).await;
    let b_task = spawn_fetch(&transport, SiteRequest::document(b_url));
    tokio::time::sleep(Duration::from_millis(50)).await;
    first_handshake.send(()).expect("첫 핸드셰이크를 놓아준다");
    wait_for_h2_requests(&server, 1).await;
    let c_task = spawn_fetch(&transport, SiteRequest::document(c_url));
    wait_for_h2_requests(&server, 3).await;
    let (a, b, c) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(a_task, b_task, c_task)
    })
    .await
    .expect("다시 연결한 요청들이 끝나야 한다");
    for (label, outcome) in [
        ("A", a.expect("A 태스크")),
        ("B", b.expect("B 태스크")),
        ("C", c.expect("C 태스크")),
    ] {
        let response = outcome
            .unwrap_or_else(|error| panic!("{label}: 새 응답 헤더 제한을 받아야 한다: {error:?}"));
        assert_eq!(response.bytes, b"cleared");
    }
}

/// 계약 4(HTTP/2): 다시 쓰는 연결이 응답 헤더 전에 끊기면 같은 요청을 새
/// 연결로 다시 보내 결과를 얻는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cut_reused_http2_connection_is_resent_on_a_fresh_connection() {
    let server = H2TestServer::start(H2Mode::CutReusedThenServeFresh, None).await;
    let transport = server.transport(
        Duration::from_secs(2),
        RetryPolicy::new(
            Duration::from_secs(2),
            Duration::from_millis(20),
            Duration::from_millis(500),
        ),
    );
    let first = fetch_within(
        &transport,
        SiteRequest::document(server.url("/one")),
        Duration::from_secs(3),
        "첫 HTTP/2 요청",
    )
    .await
    .result
    .expect("첫 요청이 풀 HTTP/2 연결을 만들어야 한다");
    assert_eq!(first.bytes, b"cleared");
    let second = fetch_within(
        &transport,
        SiteRequest::document(server.url("/two")),
        Duration::from_secs(5),
        "끊긴 HTTP/2 연결의 다시 보내기",
    )
    .await
    .result
    .expect("끊긴 다시 쓰는 HTTP/2 연결은 다시 보내야 한다");
    assert_eq!(second.bytes, b"cleared");
    let requests = server.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|arrival| arrival.connection == 1)
            .count(),
        2,
        "오래된 풀 연결이 두 요청을 모두 받아야 한다: {requests:?}"
    );
    assert!(
        requests.iter().any(|arrival| arrival.connection >= 2),
        "다시 보내기는 새 연결을 써야 한다: {requests:?}"
    );
}

/// 계약 4: 다시 쓰는 HTTP/2 연결에서 동시 스트림 한도 때문에 스트림 자리를
/// 기다리던 요청도, 그 연결이 TCP로 끊기거나 `GOAWAY`하면 새 연결에서 다시
/// 보내 결과를 얻는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_parked_http2_request_is_resent_when_the_reused_connection_closes() {
    for (label, close) in [
        ("TCP cut", H2Close::Cut),
        ("GOAWAY(NO_ERROR)", H2Close::GoAway(0x0)),
        ("GOAWAY(INTERNAL_ERROR)", H2Close::GoAway(0x2)),
    ] {
        let server = H2TestServer::start(H2Mode::StreamLimitThenClose { close }, None).await;
        let close_gate = server.gate_connection_close(1);
        let transport = Arc::new(server.transport(
            Duration::from_secs(2),
            RetryPolicy::new(
                Duration::from_secs(2),
                Duration::from_millis(20),
                Duration::from_millis(500),
            ),
        ));
        let a_task = spawn_fetch(&transport, SiteRequest::document(server.url("/a")));
        wait_for_accepts(&server.accepts, 1).await;
        wait_for_h2_requests(&server, 1).await;
        let b_task = spawn_fetch(&transport, SiteRequest::document(server.url("/b")));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            server.requests().len(),
            1,
            "{label}: 동시 스트림 한도 때문에 B는 아직 서버에 도착하지 않아야 한다"
        );
        assert_eq!(
            server.accepts.load(Ordering::SeqCst),
            1,
            "{label}: 연결도 하나여야 한다"
        );
        close_gate.send(()).expect("연결을 닫는다");
        let b_outcome = join_within(
            b_task,
            Duration::from_secs(4),
            &format!("{label}: 자리를 기다리던 B의 다시 보내기"),
        )
        .await;
        let b_result = b_outcome.unwrap_or_else(|error| {
            panic!("{label}: 자리를 기다리던 B가 성공해야 한다: {error:?}")
        });
        assert_eq!(
            b_result.bytes, b"cleared",
            "{label}: 다시 보낸 B의 응답 본문"
        );
        let a_outcome = join_within(
            a_task,
            Duration::from_secs(4),
            &format!("{label}: 첫 요청 끝나기"),
        )
        .await;
        drop(a_outcome);
        let requests = server.requests();
        assert_eq!(
            requests
                .iter()
                .filter(|arrival| arrival.connection == 1)
                .count(),
            1,
            "{label}: 첫 연결에는 A만 도착해야 한다: {requests:?}"
        );
        assert!(
            requests.iter().any(|arrival| arrival.connection >= 2),
            "{label}: B는 새 연결로 다시 나가야 한다: {requests:?}"
        );
        assert!(
            server.accepts.load(Ordering::SeqCst) >= 2,
            "{label}: 다시 보내기는 새 연결을 열어야 한다"
        );
    }
}

/// 계약 4: 살아 있는 HTTP/2 연결에서 서버가 스트림만 재설정한 오류는 연결이
/// 끊긴 오류가 아니므로 엔진이 다시 보내지 않는다. 같은 연결로 끝없이 다시
/// 보내는 회귀는 시한으로 잡는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stream_reset_on_a_live_http2_connection_is_not_resent() {
    for (label, reason, expected_resets) in [
        ("CANCEL", 0x8u32, 1usize),
        // REFUSED_STREAM은 reqwest가 한 send() 안에서 최대 두 번까지 다시 보낸다.
        ("REFUSED_STREAM", 0x7u32, 3usize),
    ] {
        let server = H2TestServer::start(H2Mode::ResetAfterPrime { reason }, None).await;
        let transport = server.transport(
            Duration::from_secs(2),
            RetryPolicy::new(
                Duration::from_secs(2),
                Duration::from_millis(20),
                Duration::from_millis(500),
            ),
        );
        let prime = fetch_within(
            &transport,
            SiteRequest::document(server.url("/prime")),
            Duration::from_secs(3),
            &format!("{label}: 준비 요청"),
        )
        .await
        .result
        .expect("준비 요청이 살아 있는 HTTP/2 연결을 만들어야 한다");
        assert_eq!(prime.bytes, b"cleared");
        let outcome = fetch_within(
            &transport,
            SiteRequest::document(server.url("/reset")),
            Duration::from_secs(3),
            &format!("{label}: 스트림 재설정"),
        )
        .await
        .result;
        assert!(
            outcome.is_err(),
            "{label}: 스트림 재설정은 계속 실패해야 한다: {outcome:?}"
        );
        let requests = server.requests();
        assert_eq!(
            requests.len(),
            1 + expected_resets,
            "{label}: 살아 있는 연결에서는 클라이언트 자체 재전송만 허용된다: {requests:?}"
        );
        assert!(
            requests.iter().all(|arrival| arrival.connection == 1),
            "{label}: 준비 요청과 거부된 요청은 같은 연결에 머물러야 한다: {requests:?}"
        );
        assert_eq!(
            server.accepts.load(Ordering::SeqCst),
            1,
            "{label}: 살아 있는 연결의 스트림 재설정은 새 연결을 열지 않아야 한다"
        );
    }
}

#[derive(Clone, Copy, Debug)]
enum ResendKind {
    Document,
    Slide,
    Cover,
    VerifySession,
}

fn spawn_resend(
    transport: &Arc<ReqwestSiteTransport>,
    kind: ResendKind,
    url: Url,
    candidate: ClearanceSession,
) -> JoinHandle<Result<Vec<u8>, TransportError>> {
    let transport = Arc::clone(transport);
    tokio::spawn(async move {
        match kind {
            ResendKind::Document => transport
                .fetch(SiteRequest::document(url))
                .await
                .result
                .map(|response| response.bytes),
            ResendKind::Slide => transport
                .fetch(SiteRequest::slide(url))
                .await
                .result
                .map(|response| response.bytes),
            ResendKind::Cover => transport
                .fetch_cover(SiteRequest::slide(url), 1024)
                .await
                .result
                .map(|response| response.bytes),
            ResendKind::VerifySession => transport
                .verify_session(candidate, &url)
                .await
                .map(|_| b"cleared".to_vec()),
        }
    })
}

async fn reused_connection_cut_is_resent(kind: ResendKind) {
    let server = GatedTlsServer::start(None).await;
    let transport = Arc::new(server.transport_with_read_timeout(
        Duration::from_secs(3),
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(20),
            Duration::from_millis(500),
        ),
    ));
    let prime_one = server.gate_response("/prime1");
    let prime_two = server.gate_response("/prime2");
    let prime_one_url = server.url("/prime1");
    let prime_two_url = server.url("/prime2");
    let one_task = spawn_fetch(&transport, SiteRequest::document(prime_one_url));
    wait_for_gated_arrivals(&server, "/prime1", 1).await;
    let two_task = spawn_fetch(&transport, SiteRequest::document(prime_two_url));
    wait_for_gated_arrivals(&server, "/prime2", 1).await;
    assert_eq!(
        server.accepts.load(Ordering::SeqCst),
        2,
        "쉬는 keep-alive 연결 두 개가 풀에 있어야 한다"
    );
    prime_one.send(()).expect("첫 준비 요청을 놓아준다");
    prime_two.send(()).expect("둘째 준비 요청을 놓아준다");
    assert_eq!(
        join_within(one_task, Duration::from_secs(5), "첫 준비 요청")
            .await
            .expect("첫 준비 요청이 성공해야 한다")
            .bytes,
        b"cleared"
    );
    assert_eq!(
        join_within(two_task, Duration::from_secs(5), "둘째 준비 요청")
            .await
            .expect("둘째 준비 요청이 성공해야 한다")
            .bytes,
        b"cleared"
    );
    server.close_next("/cut-twice", 2);
    let candidate = ClearanceSession::new(
        [("cf_clearance", "candidate")],
        "Mozilla/5.0 (Windows NT 10.0) WebView2 Test UA",
    );
    let task = spawn_resend(&transport, kind, server.url("/cut-twice"), candidate);
    let result = join_within(
        task,
        Duration::from_secs(6),
        &format!("{kind:?}: 끊긴 다시 쓰는 연결 두 개 뒤 다시 보내기"),
    )
    .await
    .unwrap_or_else(|error| {
        panic!("{kind:?}: 끊긴 연결 두 개 뒤 세 번째에 성공해야 한다: {error:?}")
    });
    assert_eq!(result, b"cleared", "{kind:?}: 다시 보낸 요청의 응답");
    let arrivals = server.arrivals_for("/cut-twice");
    assert_eq!(
        arrivals.len(),
        3,
        "{kind:?}: 한 요청이 끊긴 연결 두 개를 연달아 만난 뒤 세 번째에 성공해야 한다: {arrivals:?}"
    );
    let mut cut_connections: Vec<usize> = arrivals[..2]
        .iter()
        .map(|arrival| arrival.connection)
        .collect();
    cut_connections.sort_unstable();
    assert_eq!(
        cut_connections,
        vec![1, 2],
        "{kind:?}: 처음 두 번은 쉬던 오래된 연결 두 개에서 끊겨야 한다"
    );
    assert_eq!(
        arrivals[2].connection, 3,
        "{kind:?}: 세 번째 시도는 새 연결로 나가야 한다: {arrivals:?}"
    );
    assert_eq!(
        server.accepts.load(Ordering::SeqCst),
        3,
        "{kind:?}: 두 오래된 연결 뒤 새 연결 하나만 열어야 한다"
    );
}

/// 계약 4(HTTP/1.1): 한 요청이 쉬던 연결 두 개에서 연달아 끊겨도 요청을 새
/// 연결로 다시 보내 결과를 얻는다. 문서·Slide·표지·세션 확인이 같은 경로를 쓴다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cut_reused_http1_connections_are_resent_for_every_request_kind() {
    for kind in [
        ResendKind::Document,
        ResendKind::Slide,
        ResendKind::Cover,
        ResendKind::VerifySession,
    ] {
        reused_connection_cut_is_resent(kind).await;
    }
}

/// 계약 4: 새로 만든 연결에서 끊기면 지금처럼 실패하며 다시 보내지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cut_on_a_fresh_connection_is_not_resent() {
    let server = GatedTlsServer::start(None).await;
    server.close_next("/fresh", 1);
    let transport = server.transport_with_read_timeout(
        Duration::from_secs(2),
        RetryPolicy::new(
            Duration::from_secs(2),
            Duration::from_millis(20),
            Duration::from_millis(500),
        ),
    );
    let outcome = fetch_within(
        &transport,
        SiteRequest::document(server.url("/fresh")),
        Duration::from_secs(3),
        "새 연결에서 끊긴 요청",
    )
    .await
    .result;
    assert!(
        outcome.is_err(),
        "새 연결에서 끊기면 계속 실패해야 한다: {outcome:?}"
    );
    assert_eq!(
        server.arrivals_for("/fresh").len(),
        1,
        "새 연결에서 끊긴 요청은 다시 보내지 않아야 한다"
    );
    assert_eq!(server.accepts.load(Ordering::SeqCst), 1);
}

/// 계약 4: 다시 보낼 때는 그 시점에 설치된 세션을 쓴다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resend_uses_the_session_installed_while_the_first_attempt_was_in_flight() {
    let server = GatedTlsServer::start(None).await;
    let transport = Arc::new(server.transport_with_read_timeout(
        Duration::from_secs(3),
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(20),
            Duration::from_millis(500),
        ),
    ));
    let prime = fetch_within(
        &transport,
        SiteRequest::document(server.url("/prime")),
        Duration::from_secs(3),
        "준비 요청",
    )
    .await
    .result
    .expect("준비 요청이 성공해야 한다");
    assert_eq!(prime.bytes, b"cleared");
    let close_gate = server.gate_close("/stale");
    let task = spawn_fetch(&transport, SiteRequest::document(server.url("/stale")));
    wait_for_gated_arrivals(&server, "/stale", 1).await;
    let session = ClearanceSession::new(
        [("cf_clearance", "new-session-value")],
        "Mozilla/5.0 (Windows NT 10.0) WebView2 Resend Test UA",
    );
    transport
        .install_session(VerifiedSession {
            session,
            origin: SiteOrigin::from_url(&server.url("/")).expect("유효한 출처"),
            route_generation: transport.route_generation(),
        })
        .expect("세션을 설치한다");
    close_gate.send(()).expect("오래된 연결을 닫는다");
    let response = join_within(task, Duration::from_secs(4), "다시 보낸 요청 끝나기")
        .await
        .expect("끊긴 다시 쓰는 연결은 다시 보내져야 한다");
    assert_eq!(response.bytes, b"cleared");
    let arrivals = server.arrivals_for("/stale");
    assert_eq!(arrivals.len(), 2);
    assert!(
        !arrivals[0].headers.contains_key("cookie"),
        "첫 시도는 세션을 설치하기 전에 보내져야 한다"
    );
    assert!(
        arrivals[1]
            .headers
            .get("cookie")
            .is_some_and(|cookie| cookie.contains("cf_clearance=new-session-value")),
        "다시 보낼 때는 그 시점에 설치된 세션을 써야 한다: {:?}",
        arrivals[1].headers
    );
    assert!(
        arrivals[1]
            .headers
            .get("user-agent")
            .is_some_and(|agent| agent.contains("WebView2 Resend Test UA")),
        "다시 보낼 때는 현재 세션의 user agent를 써야 한다: {:?}",
        arrivals[1].headers
    );
    assert_ne!(arrivals[0].connection, arrivals[1].connection);
}

/// 계약 4: 다시 보내기 전에도 보류와 서버 `429` 대기를 다시 확인한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_resend_rechecks_the_pre_send_gates() {
    resend_respects_hold_gate().await;
    resend_waits_for_rate_limit_gate().await;
}

async fn resend_respects_hold_gate() {
    let server = GatedTlsServer::start(None).await;
    let transport = Arc::new(server.transport_with_read_timeout(
        Duration::from_secs(3),
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(20),
            Duration::from_millis(500),
        ),
    ));
    let (hold_tx, hold_rx) = tokio::sync::watch::channel(false);
    transport.set_hold_gate(hold_rx);
    fetch_within(
        &transport,
        SiteRequest::document(server.url("/prime")),
        Duration::from_secs(3),
        "준비 요청",
    )
    .await
    .result
    .expect("준비 요청이 성공해야 한다");
    let close_gate = server.gate_close("/stale-hold");
    let tracking = RequestTracking {
        hold_gated: true,
        ..RequestTracking::default()
    };
    let task = spawn_tracked_fetch(
        &transport,
        tracking,
        SiteRequest::document(server.url("/stale-hold")),
    );
    wait_for_gated_arrivals(&server, "/stale-hold", 1).await;
    hold_tx.send_replace(true);
    close_gate.send(()).expect("오래된 연결을 닫는다");
    let outcome = join_within(task, Duration::from_secs(3), "보류 중인 다시 보내기").await;
    assert!(
        matches!(outcome, Err(TransportError::HoldBlocked)),
        "다시 보내기는 보류 게이트에서 멈춰야 한다: {outcome:?}"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        server.arrivals_for("/stale-hold").len(),
        1,
        "보류 중인 요청은 서버로 다시 보내지 않아야 한다"
    );
    hold_tx.send_replace(false);
    let after = fetch_within(
        &transport,
        SiteRequest::document(server.url("/after-hold")),
        Duration::from_secs(3),
        "보류 뒤 요청",
    )
    .await
    .result
    .expect("보류가 풀린 뒤 요청은 성공해야 한다");
    assert_eq!(after.bytes, b"cleared");
}

async fn resend_waits_for_rate_limit_gate() {
    let server = GatedTlsServer::start(None).await;
    let transport = Arc::new(server.transport_with_read_timeout(
        Duration::from_secs(3),
        RetryPolicy {
            budget: Duration::from_secs(3),
            interval: Duration::from_millis(20),
            attempt_timeout: Duration::from_millis(500),
            response_retry_initial_delay: Duration::from_millis(10),
            rate_limit_retry_initial_delay: Duration::from_millis(10),
            ..RetryPolicy::default()
        },
    ));
    fetch_within(
        &transport,
        SiteRequest::document(server.url("/prime")),
        Duration::from_secs(3),
        "준비 요청",
    )
    .await
    .result
    .expect("준비 요청이 성공해야 한다");
    server.set_response("/limited", 429, &[("retry-after", "1")], b"slow down");
    let close_gate = server.gate_close("/stale-429");
    let task = spawn_fetch(&transport, SiteRequest::document(server.url("/stale-429")));
    wait_for_gated_arrivals(&server, "/stale-429", 1).await;
    let limited = fetch_within(
        &transport,
        SiteRequest::document(server.url("/limited")),
        Duration::from_secs(3),
        "429를 받는 요청",
    )
    .await
    .result;
    assert!(
        matches!(
            limited,
            Err(TransportError::RateLimited {
                retry_after: Some(_)
            })
        ),
        "서버가 429 대기를 걸어야 한다: {limited:?}"
    );
    close_gate.send(()).expect("오래된 연결을 닫는다");
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        server.arrivals_for("/stale-429").len(),
        1,
        "다시 보내기는 바로 연결하지 않고 429 대기를 기다려야 한다"
    );
    let response = join_within(task, Duration::from_secs(4), "429 대기 뒤 다시 보내기")
        .await
        .expect("429 대기 뒤 다시 보내기가 성공해야 한다");
    assert_eq!(response.bytes, b"cleared");
    let arrivals = server.arrivals_for("/stale-429");
    assert_eq!(arrivals.len(), 2);
    let gap = arrivals[1].at.saturating_duration_since(arrivals[0].at);
    assert!(
        gap >= Duration::from_millis(900),
        "다시 보내기는 Retry-After 1초를 지켜야 한다: {gap:?}"
    );
}

struct PendingThenConnectFailure {
    polled: bool,
}

impl Future for PendingThenConnectFailure {
    type Output = Result<(), io::Error>;

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.as_mut().get_mut();
        if !this.polled {
            this.polled = true;
            return Poll::Pending;
        }
        Poll::Ready(Err(io::Error::new(
            ErrorKind::ConnectionReset,
            "모의 연결 실패",
        )))
    }
}

#[derive(Clone)]
struct FakeConnector {
    calls: Arc<AtomicUsize>,
}

impl Service<u8> for FakeConnector {
    type Response = ();
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<(), io::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _request: u8) -> Self::Future {
        let call = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
        if call == 1 {
            Box::pin(PendingThenConnectFailure { polled: false })
        } else {
            Box::pin(std::future::ready(Err(io::Error::new(
                ErrorKind::ConnectionReset,
                "모의 연결 실패",
            ))))
        }
    }
}

/// 한 `send()` 안의 새 호출이든 다음 전송 시도든, 버려진 커넥터 호출을 늦게
/// 폴링해도 새 호출의 예산 칸·응답 제한·전송 시각·연결 구분을 바꾸지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_poll_of_a_superseded_connector_call_cannot_change_the_new_call() {
    late_poll_of_call_from_previous_attempt().await;
    late_poll_after_new_call_in_same_send().await;
}

async fn late_poll_after_new_call_in_same_send() {
    let origin = OriginConnections::new();
    let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
    let header = HeaderDeadline::new(Duration::from_millis(200));
    let context = ConnectionContext {
        origin: Arc::clone(&origin),
        budget: Arc::clone(&budget),
        attempt_timeout: Duration::from_secs(1),
        budget_duration: Duration::from_secs(1),
        retry_delay: Duration::ZERO,
        header: Arc::clone(&header),
    };
    let calls = Arc::new(AtomicUsize::new(0));
    let mut service = ConnectionTurnService {
        inner: FakeConnector {
            calls: Arc::clone(&calls),
        },
    };
    let mut first = CONNECTION_CONTEXT
        .scope(
            context.clone(),
            std::future::poll_fn(|_| Poll::Ready(service.call(1u8))),
        )
        .await;
    let first_poll = CONNECTION_CONTEXT
        .scope(context.clone(), async { poll_once(&mut first).await })
        .await;
    assert!(
        first_poll.is_pending(),
        "첫 커넥터 호출이 진행 중이어야 한다"
    );
    let sent_before_late_poll = header.sent_at();
    let mut second = CONNECTION_CONTEXT
        .scope(
            context.clone(),
            std::future::poll_fn(|_| Poll::Ready(service.call(2u8))),
        )
        .await;
    // 새 호출이 시작된 뒤 이전 호출을 백그라운드 태스크에서 폴링한다.
    let _late_poll = poll_once(&mut first).await;
    let second_result = CONNECTION_CONTEXT
        .scope(context.clone(), async { poll_once(&mut second).await })
        .await;
    assert!(
        matches!(second_result, Poll::Ready(Err(_))),
        "새 호출은 연결 실패로 끝나야 한다"
    );
    assert!(
        header.deadline.borrow().is_none(),
        "버려진 호출은 새 호출이 연결하는 동안 응답 제한을 걸지 않아야 한다: {:?}",
        *header.deadline.borrow()
    );
    assert_eq!(
        header.sent_at(),
        sent_before_late_poll,
        "버려진 호출은 전송 시각을 늦추지 않아야 한다"
    );
    assert!(
        budget
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some(),
        "연결 실패 뒤에도 새 호출의 예산 칸이 남아 있어야 한다"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    drop(origin);
}

#[derive(Clone)]
struct PendingConnector {
    calls: Arc<AtomicUsize>,
}

impl Service<u8> for PendingConnector {
    type Response = ();
    type Error = io::Error;
    type Future = Pin<Box<dyn Future<Output = Result<(), io::Error>> + Send>>;

    fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        Poll::Ready(Ok(()))
    }

    fn call(&mut self, _request: u8) -> Self::Future {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(PendingThenConnectFailure { polled: false })
    }
}

async fn late_poll_of_call_from_previous_attempt() {
    let origin = OriginConnections::new();
    let budget: Arc<BudgetSlot> = Arc::new(StdMutex::new(None));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut service = ConnectionTurnService {
        inner: PendingConnector {
            calls: Arc::clone(&calls),
        },
    };
    let first_header = HeaderDeadline::new(Duration::from_millis(200));
    let second_header = HeaderDeadline::new(Duration::from_millis(200));
    let make_context = |header: &Arc<HeaderDeadline>| ConnectionContext {
        origin: Arc::clone(&origin),
        budget: Arc::clone(&budget),
        attempt_timeout: Duration::from_secs(1),
        budget_duration: Duration::from_secs(1),
        retry_delay: Duration::ZERO,
        header: Arc::clone(header),
    };
    let first_context = make_context(&first_header);
    let second_context = make_context(&second_header);
    // 실제 hyper-util처럼 `call()`이 돌려준 첫 호출을 같은 폴링에서
    // `Pending`까지 진행한다.
    let mut first = CONNECTION_CONTEXT
        .scope(
            first_context.clone(),
            std::future::poll_fn(|_| Poll::Ready(service.call(1u8))),
        )
        .await;
    let first_poll = CONNECTION_CONTEXT
        .scope(first_context.clone(), async { poll_once(&mut first).await })
        .await;
    assert!(
        first_poll.is_pending(),
        "첫 시도의 연결 호출이 진행 중이어야 한다"
    );
    // 첫 시도가 끝나고 다음 시도가 예산과 차례를 이어받는다.
    first_header.finish_attempt(&budget, true);
    let mut second = CONNECTION_CONTEXT
        .scope(
            second_context.clone(),
            std::future::poll_fn(|_| Poll::Ready(service.call(2u8))),
        )
        .await;
    let second_poll = CONNECTION_CONTEXT
        .scope(second_context.clone(), async {
            poll_once(&mut second).await
        })
        .await;
    assert!(
        second_poll.is_pending(),
        "새 시도의 연결 호출이 진행 중이어야 한다"
    );
    let budget_before = budget
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .expect("새 호출이 연결 예산 칸을 채워야 한다");

    // 버려진 첫 시도 호출을 이제 늦게 폴링한다.
    let late_poll = poll_once(&mut first).await;
    assert!(
        late_poll.is_ready(),
        "버려진 호출은 늦게 폴링되어도 스스로 끝나야 한다"
    );
    assert!(
        matches!(late_poll, Poll::Ready(Err(_))),
        "버려진 호출은 오류로 끝나야 한다"
    );
    let budget_after_late_poll = budget
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .expect("버려진 호출은 새 시도의 예산 칸을 비우지 않아야 한다");
    assert_eq!(
        budget_after_late_poll.deadline, budget_before.deadline,
        "버려진 호출은 새 시도의 예산을 바꾸지 않아야 한다"
    );

    let mut second_result = CONNECTION_CONTEXT
        .scope(second_context.clone(), async {
            poll_once(&mut second).await
        })
        .await;
    for _ in 0..4 {
        if second_result.is_ready() {
            break;
        }
        second_result = CONNECTION_CONTEXT
            .scope(second_context.clone(), async {
                poll_once(&mut second).await
            })
            .await;
    }
    assert!(
        matches!(second_result, Poll::Ready(Err(_))),
        "새 시도의 연결 호출은 연결 실패로 끝나야 한다"
    );
    let budget_after_failure = budget
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
        .expect("연결 실패 뒤에도 예산 칸이 남아 있어야 한다");
    assert_eq!(
        budget_after_failure.deadline, budget_before.deadline,
        "다음 시도의 예산은 그대로 남아야 한다"
    );
    assert!(
        Instant::now() < budget_after_failure.deadline,
        "남은 예산의 마감이 아직 지나지 않았어야 한다"
    );
    drop(calls);
    drop(origin);
}

async fn start_connect_proxy() -> (String, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local CONNECT proxy");
    let address = listener.local_addr().expect("CONNECT proxy address");
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut client, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0u8; 4096];
                loop {
                    let Ok(read) = client.read(&mut buffer).await else {
                        return;
                    };
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&buffer[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let head = String::from_utf8_lossy(&request);
                let mut parts = head.lines().next().unwrap_or_default().split_whitespace();
                if parts.next() != Some("CONNECT") {
                    let _ = client
                        .write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                }
                let Some(target) = parts.next() else {
                    return;
                };
                let Ok(mut upstream) = tokio::net::TcpStream::connect(target).await else {
                    let _ = client
                        .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                    return;
                };
                if client
                    .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                    .await
                    .is_err()
                {
                    return;
                }
                let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
            });
        }
    });
    (format!("127.0.0.1:{}", address.port()), task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn destination_tls_certificate_failure_through_an_http_proxy_is_not_proxy_blocked() {
    let tls_server = start_tls_server(0).await;
    let (proxy_address, proxy_task) = start_connect_proxy().await;
    let url = tls_url(tls_server.port);
    let origin = SiteOrigin::from_url(&url).expect("valid TLS origin");
    let transport = ReqwestSiteTransport::with_policy(
        origin,
        Duration::from_secs(2),
        RetryPolicy::new(
            Duration::from_secs(2),
            Duration::from_millis(10),
            Duration::from_millis(500),
        ),
    )
    .expect("build transport");
    let settings = ProxySettings {
        mode: crate::proxy::ProxyMode::Http,
        address: proxy_address,
    };
    let system = SystemProxySettings::default();
    transport
        .prepare_proxy_route(&settings, &system)
        .expect("prepare proxy");
    transport.apply_proxy_route();
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        transport.fetch(SiteRequest::document(url)),
    )
    .await
    .expect("TLS certificate failure through a proxy must finish");
    assert!(
        matches!(outcome.result, Err(TransportError::RequestFailed(_))),
        "destination TLS certificate failure must stay a request failure, got {:?}",
        outcome.result
    );
    assert!(
        tls_server.accepts.load(Ordering::SeqCst) >= 1,
        "the tunnel must have reached the TLS server"
    );
    proxy_task.abort();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_transient_tls_reset_after_connect_is_retried_through_an_http_proxy() {
    let tls_server = start_tls_server(1).await;
    let (proxy_address, proxy_task) = start_connect_proxy().await;
    let url = tls_url(tls_server.port);
    let origin = SiteOrigin::from_url(&url).expect("valid TLS origin");
    let root =
        reqwest::Certificate::from_der(&tls_server.root_der).expect("valid local root certificate");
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
    let settings = ProxySettings {
        mode: crate::proxy::ProxyMode::Http,
        address: proxy_address,
    };
    let system = SystemProxySettings::default();
    transport
        .prepare_proxy_route(&settings, &system)
        .expect("prepare proxy");
    transport.apply_proxy_route();
    let outcome = tokio::time::timeout(
        Duration::from_secs(5),
        transport.fetch(SiteRequest::document(url)),
    )
    .await
    .expect("retry through the proxy must finish");
    let response = outcome
        .result
        .expect("a transient TLS reset after CONNECT must be retried within the connection budget");
    assert_eq!(response.bytes, b"cleared");
    assert!(
        tls_server.accepts.load(Ordering::SeqCst) >= 2,
        "the first tunneled TLS connection was reset and a second one succeeded"
    );
    proxy_task.abort();
}

struct BlockingPause {
    state: StdMutex<(bool, bool)>,
    cv: Condvar,
}

impl BlockingPause {
    fn new() -> Self {
        Self {
            state: StdMutex::new((false, false)),
            cv: Condvar::new(),
        }
    }

    fn pause(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.0 = true;
        self.cv.notify_all();
        while !state.1 {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, _) = self
                .cv
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
        }
        true
    }

    fn wait_entered(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while !state.0 {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, _) = self
                .cv
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
        }
        true
    }

    fn release(&self) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .1 = true;
        self.cv.notify_all();
    }
}

struct BlockingPollFuture {
    polls: Arc<AtomicUsize>,
    pause: Arc<BlockingPause>,
}

impl Future for BlockingPollFuture {
    type Output = Result<(), TransportError>;

    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        this.polls.fetch_add(1, Ordering::SeqCst);
        let _ = tokio::task::block_in_place(|| this.pause.pause(Duration::from_secs(5)));
        Poll::Pending
    }
}

fn route_switch_settings() -> ProxySettings {
    ProxySettings {
        mode: crate::proxy::ProxyMode::Http,
        address: "127.0.0.1:9".to_string(),
    }
}

fn route_switch_transport() -> Arc<ReqwestSiteTransport> {
    let origin =
        SiteOrigin::from_url(&Url::parse("http://example.test/").expect("valid origin URL"))
            .expect("valid origin");
    Arc::new(ReqwestSiteTransport::new(origin).expect("build route switch transport"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pending_request_future_does_not_delay_route_apply() {
    let transport = route_switch_transport();
    let settings = route_switch_settings();
    let system = SystemProxySettings::default();
    transport
        .prepare_proxy_route(&settings, &system)
        .expect("prepare route switch");
    let old_generation = transport.route_generation();
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let mut entered_tx = Some(entered_tx);
    let request = {
        let transport = Arc::clone(&transport);
        tokio::spawn(async move {
            transport
                .run_on_route(
                    old_generation,
                    std::future::poll_fn(move |_| {
                        if let Some(tx) = entered_tx.take() {
                            let _ = tx.send(());
                        }
                        Poll::<Result<(), TransportError>>::Pending
                    }),
                )
                .await
        })
    };
    entered_rx.await.expect("request future is polled once");
    let (result_tx, result_rx) = std::sync::mpsc::channel();
    let applying = Arc::clone(&transport);
    let apply_thread = std::thread::spawn(move || {
        let _ = result_tx.send(applying.apply_proxy_route());
    });
    let switched = result_rx
        .recv_timeout(Duration::from_millis(500))
        .expect("route apply must not wait for a pending request");
    assert!(switched.is_some());
    request.abort();
    let _ = request.await;
    let _ = apply_thread.join();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn route_apply_waits_for_active_poll_and_old_generation_is_not_polled_again() {
    let transport = route_switch_transport();
    let settings = route_switch_settings();
    let system = SystemProxySettings::default();
    transport
        .prepare_proxy_route(&settings, &system)
        .expect("prepare route switch");
    let old_generation = transport.route_generation();
    let pause = Arc::new(BlockingPause::new());
    let polls = Arc::new(AtomicUsize::new(0));
    let request = {
        let transport = Arc::clone(&transport);
        let pause = Arc::clone(&pause);
        let polls = Arc::clone(&polls);
        tokio::spawn(async move {
            transport
                .run_on_route(old_generation, BlockingPollFuture { polls, pause })
                .await
        })
    };
    assert!(
        pause.wait_entered(Duration::from_secs(3)),
        "the old-generation poll must start"
    );
    let apply_started = Arc::new(AtomicBool::new(false));
    let applied = Arc::new(AtomicBool::new(false));
    let apply_task = {
        let transport = Arc::clone(&transport);
        let apply_started = Arc::clone(&apply_started);
        let applied = Arc::clone(&applied);
        tokio::spawn(async move {
            apply_started.store(true, Ordering::SeqCst);
            let switched = transport.apply_proxy_route();
            applied.store(true, Ordering::SeqCst);
            switched
        })
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    while !apply_started.load(Ordering::SeqCst) {
        assert!(Instant::now() < deadline, "route apply task must start");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !applied.load(Ordering::SeqCst) && !apply_task.is_finished(),
        "route apply must wait for the poll that is already running"
    );
    pause.release();
    let switched = tokio::time::timeout(Duration::from_secs(3), apply_task)
        .await
        .expect("route apply finishes after the active poll returns")
        .expect("route apply task joins");
    assert!(switched.is_some());
    assert!(applied.load(Ordering::SeqCst));
    let result = tokio::time::timeout(Duration::from_secs(3), request)
        .await
        .expect("old-generation request finishes")
        .expect("old-generation request task joins");
    assert!(
        matches!(result, Err(TransportError::NetworkChanged)),
        "old-generation request must end with NetworkChanged: {result:?}"
    );
    assert_eq!(
        polls.load(Ordering::SeqCst),
        1,
        "the old-generation future must not be polled again after route apply"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn old_generation_request_is_rejected_without_polling_its_future() {
    let transport = route_switch_transport();
    let settings = route_switch_settings();
    let system = SystemProxySettings::default();
    transport
        .prepare_proxy_route(&settings, &system)
        .expect("prepare route switch");
    let old_generation = transport.route_generation();
    assert!(transport.apply_proxy_route().is_some());
    let polled = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&polled);
    let result = transport
        .run_on_route(old_generation, async move {
            flag.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await;
    assert!(matches!(result, Err(TransportError::NetworkChanged)));
    assert!(!polled.load(Ordering::SeqCst));
}

#[test]
fn stale_route_429_recording_is_ignored_after_route_switch() {
    let transport = route_switch_transport();
    let url = Url::parse("http://example.test/limited").expect("limited URL");
    let old_generation = transport.route_generation();
    let settings = route_switch_settings();
    let system = SystemProxySettings::default();
    transport
        .prepare_proxy_route(&settings, &system)
        .expect("prepare route switch");
    let new_generation = transport
        .apply_proxy_route()
        .expect("route switch advances the generation");
    assert_ne!(old_generation, new_generation);
    transport.note_rate_limit_for_generation(
        &url,
        Some(Duration::from_secs(60)),
        0,
        0,
        old_generation,
    );
    assert_eq!(
        transport.rate_limit_gate.deadline_for(&origin_key(&url)),
        None,
        "an old-generation 429 recording must not make the new route wait"
    );
    transport.note_rate_limit_for_generation(
        &url,
        Some(Duration::from_secs(60)),
        0,
        0,
        new_generation,
    );
    assert!(
        transport
            .rate_limit_gate
            .deadline_for(&origin_key(&url))
            .is_some(),
        "the current generation must still be able to record a 429 wait"
    );
}
