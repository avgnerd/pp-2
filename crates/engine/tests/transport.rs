//! `ReqwestSiteTransport`의 실제 동작을 로컬 서버로 검증한다.
//!
//! 실제 사이트나 외부 호스트에는 접속하지 않는다. 모든 서버는 127.0.0.1의
//! 임시 포트에서 뜬다.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use hentaipaw_engine::{
    ClearanceSession, ReqwestSiteTransport, RetryPolicy, SiteOrigin, SiteRequest, SiteTransport,
    TransportError, Url,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

const WEBVIEW_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0";
const OLD_SECRET: &str = "SECRET_OLD_COOKIE_VALUE_7Q";
const NEW_SECRET: &str = "SECRET_NEW_COOKIE_VALUE_8Z";
const BAD_SECRET: &str = "SECRET_BAD_COOKIE_VALUE_9X";
/// 잘못된 Location의 쿼리 앞부분에 넣어 주소 자체가 드러나지 않는지 확인하는 표식.
const BAD_LOCATION_MARKER: &str = "LEAK_BAD_LOCATION_QUERY_PREFIX_6M";
const SLIDE_BYTES: &[u8] = b"RIFF\x10\x00\x00\x00WEBPVP8 fake-slide-bytes";

fn non_text_location_with_cookies() -> Vec<u8> {
    let mut value = vec![0xFF, b' '];
    value.extend_from_slice(format!("cf_clearance={OLD_SECRET}&__cf_bm={BAD_SECRET}").as_bytes());
    value
}

fn app_user_agent() -> String {
    format!("HentaiPawDownloader/{}", env!("CARGO_PKG_VERSION"))
}

fn session(cookies: &[(&str, &str)], user_agent: &str) -> ClearanceSession {
    ClearanceSession::new(
        cookies.iter().map(|(name, value)| (*name, *value)),
        user_agent,
    )
}

// ---------------------------------------------------------------------------
// 작은 로컬 HTTP/1.1 서버. 요청 헤더를 기록하고, 연결 수를 세고, 원하는 응답을
// 돌려준다. 연결 재사용과 응답 중간 절단까지 시험하려고 직접 구현했다.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    fn cookie(&self) -> Option<&str> {
        self.header("cookie")
    }

    fn user_agent(&self) -> Option<&str> {
        self.header("user-agent")
    }
}

#[derive(Debug, Clone)]
struct HttpReply {
    status: u16,
    headers: Vec<(String, String)>,
    raw_headers: Vec<(String, Vec<u8>)>,
    body: Vec<u8>,
    close: bool,
    delay: Duration,
    declared_length: Option<usize>,
}

impl HttpReply {
    fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![(
                "content-type".to_string(),
                "text/plain; charset=utf-8".to_string(),
            )],
            raw_headers: Vec::new(),
            body: body.as_bytes().to_vec(),
            close: false,
            delay: Duration::ZERO,
            declared_length: None,
        }
    }

    fn html(body: &str) -> Self {
        Self {
            status: 200,
            headers: vec![(
                "content-type".to_string(),
                "text/html; charset=utf-8".to_string(),
            )],
            raw_headers: Vec::new(),
            body: body.as_bytes().to_vec(),
            close: false,
            delay: Duration::ZERO,
            declared_length: None,
        }
    }

    fn bytes(body: &[u8]) -> Self {
        Self {
            status: 200,
            headers: vec![(
                "content-type".to_string(),
                "application/octet-stream".to_string(),
            )],
            raw_headers: Vec::new(),
            body: body.to_vec(),
            close: false,
            delay: Duration::ZERO,
            declared_length: None,
        }
    }

    fn redirect(location: &str) -> Self {
        Self::text(302, "")
            .with_header("location", location)
            .close()
    }

    fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    fn with_raw_header(mut self, name: &str, value: &[u8]) -> Self {
        self.raw_headers.push((name.to_string(), value.to_vec()));
        self
    }

    fn close(mut self) -> Self {
        self.close = true;
        self
    }

    fn delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    fn with_declared_length(mut self, length: usize) -> Self {
        self.declared_length = Some(length);
        self
    }
}

struct ServerState {
    requests: Mutex<Vec<RecordedRequest>>,
    connections: AtomicUsize,
}

type Handler = Arc<dyn Fn(&RecordedRequest) -> HttpReply + Send + Sync>;

struct TestServer {
    origin: Url,
    state: Arc<ServerState>,
    task: JoinHandle<()>,
}

impl TestServer {
    async fn start(
        handler: impl Fn(&RecordedRequest) -> HttpReply + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local test server");
        let address = listener.local_addr().expect("local test server address");
        let state = Arc::new(ServerState {
            requests: Mutex::new(Vec::new()),
            connections: AtomicUsize::new(0),
        });
        let handler: Handler = Arc::new(handler);
        let accept_state = Arc::clone(&state);
        let task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                accept_state.connections.fetch_add(1, Ordering::SeqCst);
                let state = Arc::clone(&accept_state);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    serve_connection(stream, state, handler).await;
                });
            }
        });
        Self {
            origin: Url::parse(&format!("http://127.0.0.1:{}/", address.port()))
                .expect("valid local origin"),
            state,
            task,
        }
    }

    fn url(&self, path: &str) -> Url {
        self.origin.join(path).expect("valid local path")
    }

    fn origin(&self) -> SiteOrigin {
        SiteOrigin::from_url(&self.origin).expect("valid local site origin")
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.state.requests.lock().expect("requests lock").clone()
    }

    fn requests_for(&self, path: &str) -> Vec<RecordedRequest> {
        self.requests()
            .into_iter()
            .filter(|request| request.path == path)
            .collect()
    }

    fn connection_count(&self) -> usize {
        self.state.connections.load(Ordering::SeqCst)
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn serve_connection(mut stream: TcpStream, state: Arc<ServerState>, handler: Handler) {
    let mut buffer = Vec::new();
    loop {
        let Some(request) = read_request(&mut stream, &mut buffer).await else {
            return;
        };
        state
            .requests
            .lock()
            .expect("requests lock")
            .push(request.clone());
        let reply = handler(&request);
        if !reply.delay.is_zero() {
            tokio::time::sleep(reply.delay).await;
        }
        let request_wants_close = request
            .header("connection")
            .is_some_and(|value| value.eq_ignore_ascii_case("close"));
        let close = reply.close || request_wants_close;
        let declared_length = reply.declared_length.unwrap_or(reply.body.len());
        let mut head = format!(
            "HTTP/1.1 {} {}\r\n",
            reply.status,
            reason_phrase(reply.status)
        );
        for (name, value) in &reply.headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str(&format!("Content-Length: {declared_length}\r\n"));
        head.push_str(if close {
            "Connection: close\r\n"
        } else {
            "Connection: keep-alive\r\n"
        });
        let mut head = head.into_bytes();
        for (name, value) in &reply.raw_headers {
            head.extend_from_slice(name.as_bytes());
            head.extend_from_slice(b": ");
            head.extend_from_slice(value);
            head.extend_from_slice(b"\r\n");
        }
        head.extend_from_slice(b"\r\n");
        if stream.write_all(&head).await.is_err() {
            return;
        }
        if !reply.body.is_empty() && stream.write_all(&reply.body).await.is_err() {
            return;
        }
        let _ = stream.flush().await;
        if close {
            return;
        }
    }
}

fn reason_phrase(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        403 => "Forbidden",
        404 => "Not Found",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        _ => "Status",
    }
}

async fn read_request(stream: &mut TcpStream, buffer: &mut Vec<u8>) -> Option<RecordedRequest> {
    loop {
        if let Some(position) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..position]).into_owned();
            buffer.drain(..position + 4);
            return Some(parse_request(&head));
        }
        let mut chunk = [0u8; 4096];
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
}

fn parse_request(head: &str) -> RecordedRequest {
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_string();
    let path = parts.next().unwrap_or_default().to_string();
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let name = name.trim().to_ascii_lowercase();
            let value = value.trim().to_string();
            headers
                .entry(name)
                .and_modify(|existing| {
                    existing.push_str(", ");
                    existing.push_str(&value);
                })
                .or_insert(value);
        }
    }
    RecordedRequest {
        method,
        path,
        headers,
    }
}

fn redirect_with_received_cookie(request: &RecordedRequest, target: &str) -> HttpReply {
    let cookie = request
        .cookie()
        .expect("request must carry the session cookies");
    let separator = if target.contains('?') { '&' } else { '?' };
    HttpReply::redirect(&format!(
        "{target}{separator}received={}",
        cookie.replace(' ', "%20")
    ))
}

fn assert_errors_do_not_echo_server_addresses_or_cookies(error: &TransportError, label: &str) {
    let engine = error.clone().into_engine_error("viewer document");
    for (kind, rendered) in [
        ("transport display", format!("{error}")),
        ("transport debug", format!("{error:?}")),
        ("engine display", format!("{engine}")),
        ("engine debug", format!("{engine:?}")),
    ] {
        for forbidden in [
            "cf_clearance",
            "__cf_bm",
            OLD_SECRET,
            NEW_SECRET,
            BAD_SECRET,
            "received=",
            "leak-",
            "outside.invalid",
            BAD_LOCATION_MARKER,
        ] {
            assert!(
                !rendered.contains(forbidden),
                "{label}: {kind} leaked {forbidden:?}: {rendered}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 헤더와 본문
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn document_and_slide_requests_send_their_expected_headers() {
    let server = TestServer::start(|request| {
        if request.path.starts_with("/cdn/") {
            HttpReply::bytes(SLIDE_BYTES).with_header("content-type", "image/webp")
        } else {
            HttpReply::html("<html>article</html>")
        }
    })
    .await;
    let transport = ReqwestSiteTransport::new(server.origin()).expect("build transport");

    let document_url = server.url("/articles/123");
    let slide_url = server.url("/cdn/1/1.webp");
    let document = transport
        .fetch(SiteRequest::document(document_url.clone()))
        .await
        .result
        .expect("document fetch succeeds");
    let slide = transport
        .fetch(SiteRequest::slide(slide_url.clone()))
        .await
        .result
        .expect("slide fetch succeeds");

    assert_eq!(document.bytes, b"<html>article</html>");
    assert_eq!(document.final_url, document_url);
    assert_eq!(slide.bytes, SLIDE_BYTES);
    assert_eq!(slide.final_url, slide_url);

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let document_request = &requests[0];
    let slide_request = &requests[1];
    let app_ua = app_user_agent();

    assert_eq!(document_request.method, "GET");
    assert_eq!(slide_request.method, "GET");
    assert_eq!(document_request.header("accept"), Some("text/html"));
    assert_eq!(document_request.user_agent(), Some(app_ua.as_str()));
    assert_eq!(
        document_request.header("accept-language"),
        Some("ko,en;q=0.8")
    );
    assert_eq!(document_request.cookie(), None);
    assert_eq!(document_request.header("referer"), None);
    let encodings = document_request
        .header("accept-encoding")
        .unwrap_or_default();
    assert!(encodings.contains("gzip"), "accept-encoding: {encodings}");
    assert!(encodings.contains("br"), "accept-encoding: {encodings}");

    assert_eq!(slide_request.header("accept"), Some("image/*,*/*;q=0.8"));
    assert_eq!(
        slide_request.header("referer"),
        Some(server.origin.as_str())
    );
    assert_eq!(slide_request.user_agent(), Some(app_ua.as_str()));
    assert_eq!(slide_request.cookie(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gzip_and_brotli_responses_are_decoded_for_the_caller() {
    const GZIP_BYTES: &[u8] = include_bytes!("fixtures/transport/gzip-body.bin");
    const BROTLI_BYTES: &[u8] = include_bytes!("fixtures/transport/brotli-body.bin");
    let server = TestServer::start(move |request| match request.path.as_str() {
        "/gzip" => HttpReply {
            status: 200,
            headers: vec![
                ("content-type".to_string(), "text/plain".to_string()),
                ("content-encoding".to_string(), "gzip".to_string()),
            ],
            raw_headers: Vec::new(),
            body: GZIP_BYTES.to_vec(),
            close: false,
            delay: Duration::ZERO,
            declared_length: None,
        },
        "/brotli" => HttpReply {
            status: 200,
            headers: vec![
                ("content-type".to_string(), "text/plain".to_string()),
                ("content-encoding".to_string(), "br".to_string()),
            ],
            raw_headers: Vec::new(),
            body: BROTLI_BYTES.to_vec(),
            close: false,
            delay: Duration::ZERO,
            declared_length: None,
        },
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let transport = ReqwestSiteTransport::new(server.origin()).expect("build transport");

    let gzip = transport
        .fetch(SiteRequest::document(server.url("/gzip")))
        .await
        .result
        .expect("gzip response decodes");
    assert_eq!(gzip.bytes, b"gzip clearance payload 0123456789");

    let brotli = transport
        .fetch(SiteRequest::document(server.url("/brotli")))
        .await
        .result
        .expect("brotli response decodes");
    assert_eq!(brotli.bytes, b"brotli clearance payload abcdefghij");
}

// ---------------------------------------------------------------------------
// 세션: 정확한 출처에만 쿠키, 리다이렉트 홉마다 재판단, 실패 시 이전 세션 유지
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cookies_follow_only_the_exact_site_origin_across_redirects() {
    let site_url: Arc<OnceLock<Url>> = Arc::new(OnceLock::new());
    let other_url: Arc<OnceLock<Url>> = Arc::new(OnceLock::new());
    let other = {
        let site_url = Arc::clone(&site_url);
        TestServer::start(move |request| match request.path.as_str() {
            "/landing" => HttpReply::html("other landing"),
            "/back" => HttpReply::redirect(
                site_url
                    .get()
                    .expect("site URL set")
                    .join("final")
                    .unwrap()
                    .as_str(),
            ),
            _ => HttpReply::text(404, "missing"),
        })
        .await
    };
    let site = {
        let other_url = Arc::clone(&other_url);
        TestServer::start(move |request| match request.path.as_str() {
            "/verify" => {
                if request
                    .cookie()
                    .is_some_and(|cookie| cookie.contains("cf_clearance=good"))
                {
                    HttpReply::html("verified")
                } else {
                    HttpReply::text(403, "no").with_header("cf-mitigated", "challenge")
                }
            }
            "/doc" => HttpReply::html("document"),
            "/redirect-to-other" => {
                let target = other_url
                    .get()
                    .expect("other URL set")
                    .join("landing")
                    .unwrap();
                HttpReply::redirect(target.as_str())
            }
            "/round-trip" => {
                let target = other_url
                    .get()
                    .expect("other URL set")
                    .join("back")
                    .unwrap();
                HttpReply::redirect(target.as_str())
            }
            "/final" => HttpReply::html("site final"),
            _ => HttpReply::text(404, "missing"),
        })
        .await
    };
    site_url.set(site.origin.clone()).unwrap();
    other_url.set(other.origin.clone()).unwrap();

    let transport = ReqwestSiteTransport::new(site.origin()).expect("build transport");
    let candidate = session(
        &[("cf_clearance", "good"), ("__cf_bm", "preauth-value")],
        WEBVIEW_UA,
    );
    let verified = transport
        .verify_session(candidate, &site.url("/verify"))
        .await
        .expect("candidate verifies");
    transport
        .install_session(verified)
        .expect("verified session installs on its own origin");

    let site_document = transport
        .fetch(SiteRequest::document(site.url("/doc")))
        .await
        .result
        .expect("site document");
    assert_eq!(site_document.bytes, b"document");

    // 다른 포트(다른 출처)로 가는 요청에는 쿠키가 없어야 하고, User-Agent는
    // 세션의 WebView2 UA를 그대로 쓴다.
    let other_document = transport
        .fetch(SiteRequest::document(other.url("/landing")))
        .await
        .result
        .expect("other document");
    assert_eq!(other_document.bytes, b"other landing");

    let cross_origin_redirect = transport
        .fetch(SiteRequest::document(site.url("/redirect-to-other")))
        .await
        .result
        .expect("cross-origin redirect is followed");
    assert_eq!(cross_origin_redirect.final_url, other.url("/landing"));

    // 다른 출처로 갔다가 다시 사이트로 돌아오면 사이트 홉에만 쿠키를 다시 붙인다.
    let round_trip = transport
        .fetch(SiteRequest::document(site.url("/round-trip")))
        .await
        .result
        .expect("round-trip redirect");
    assert_eq!(round_trip.final_url, site.url("/final"));

    for request in site.requests() {
        let expected = request.path == "/verify"
            || request.path == "/doc"
            || request.path == "/redirect-to-other"
            || request.path == "/round-trip"
            || request.path == "/final";
        assert_eq!(
            request.cookie().is_some(),
            expected,
            "site hop {} cookie policy",
            request.path
        );
        if expected {
            let cookie = request.cookie().expect("site cookie");
            assert!(cookie.contains("cf_clearance=good"), "{cookie}");
            assert!(cookie.contains("__cf_bm=preauth-value"), "{cookie}");
        }
        assert_eq!(request.user_agent(), Some(WEBVIEW_UA), "site UA");
    }
    for request in other.requests() {
        assert_eq!(
            request.cookie(),
            None,
            "other-origin hop {} must never receive site cookies",
            request.path
        );
        assert_eq!(
            request.user_agent(),
            Some(WEBVIEW_UA),
            "session UA is used on all hosts while a session exists"
        );
    }
    assert!(
        !other.requests().is_empty(),
        "other origin was actually visited"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failed_session_verification_keeps_the_previous_session_and_leaks_nothing() {
    let server = TestServer::start(|request| match request.path.as_str() {
        "/verify" => match request.cookie() {
            Some(cookie) if cookie.contains(&format!("cf_clearance={OLD_SECRET}")) => {
                HttpReply::html("old session works")
            }
            Some(cookie) if cookie.contains(&format!("cf_clearance={BAD_SECRET}")) => {
                HttpReply::text(403, "plain denied")
            }
            _ => HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge"),
        },
        "/doc" => match request.cookie() {
            Some(cookie) if cookie.contains(&format!("cf_clearance={OLD_SECRET}")) => {
                HttpReply::html("document for old")
            }
            _ => HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge"),
        },
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let transport = ReqwestSiteTransport::new(server.origin()).expect("build transport");
    let verify_url = server.url("/verify");

    let old_session = session(&[("cf_clearance", OLD_SECRET)], WEBVIEW_UA);
    let verified = transport
        .verify_session(old_session.clone(), &verify_url)
        .await
        .expect("old session verifies");
    transport
        .install_session(verified)
        .expect("verified session installs on its own origin");

    // 후보가 챌린지를 받으면 실패하고 이전 세션이 남는다.
    let challenged_candidate = session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA);
    let error = transport
        .verify_session(challenged_candidate, &verify_url)
        .await
        .expect_err("challenged candidate must fail");
    assert_eq!(error, TransportError::ChallengeRequired(verify_url.clone()));

    // 후보가 챌린지가 아닌 403을 받아도 실패하고 이전 세션이 남는다.
    let denied_candidate = session(&[("cf_clearance", BAD_SECRET)], WEBVIEW_UA);
    let error = transport
        .verify_session(denied_candidate, &verify_url)
        .await
        .expect_err("denied candidate must fail");
    assert_eq!(error, TransportError::AccessDenied);

    // 실패한 후보의 쿠키 이름·값·세션 표현은 오류 문자열에 나오지 않는다.
    let error_text = format!("{error} {error:?}");
    for secret in [OLD_SECRET, NEW_SECRET, BAD_SECRET, "cf_clearance"] {
        assert!(
            !error_text.contains(secret),
            "error leaked cookie material {secret:?}: {error_text}"
        );
    }
    let candidate_debug = format!("{old_session:?}");
    assert!(!candidate_debug.contains(OLD_SECRET));
    assert!(!candidate_debug.contains("cf_clearance"));

    // 실패한 뒤에도 다운로드용 연결은 이전 세션(쿠키와 UA)을 쓴다.
    let document = transport
        .fetch(SiteRequest::document(server.url("/doc")))
        .await
        .result
        .expect("old session still works");
    assert_eq!(document.bytes, b"document for old");
    let document_request = server
        .requests_for("/doc")
        .pop()
        .expect("document request recorded");
    assert_eq!(
        document_request.cookie(),
        Some(format!("cf_clearance={OLD_SECRET}").as_str())
    );
    assert_eq!(document_request.user_agent(), Some(WEBVIEW_UA));

    // 빈 쿠키·빈 UA·다른 출처의 확인 URL은 요청조차 만들지 않고 거부한다.
    let requests_before = server.requests().len();
    let empty = ClearanceSession::new(Vec::<(String, String)>::new(), WEBVIEW_UA);
    assert!(matches!(
        transport.verify_session(empty, &verify_url).await,
        Err(TransportError::UnexpectedContent(_))
    ));
    let no_ua = session(&[("cf_clearance", NEW_SECRET)], "   ");
    assert!(matches!(
        transport.verify_session(no_ua, &verify_url).await,
        Err(TransportError::UnexpectedContent(_))
    ));
    let foreign_url = Url::parse("https://example.invalid/verify").expect("valid URL");
    let valid_material = session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA);
    assert!(matches!(
        transport.verify_session(valid_material, &foreign_url).await,
        Err(TransportError::UnexpectedContent(_))
    ));
    assert_eq!(
        server.requests().len(),
        requests_before,
        "rejected candidates must not send a verification request"
    );

    // 이전 세션은 여전히 그대로다.
    transport
        .fetch(SiteRequest::document(server.url("/doc")))
        .await
        .result
        .expect("previous session survives every rejected candidate");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_redirect_off_the_site_origin_during_verification_is_not_followed() {
    let other = TestServer::start(|request| match request.path.as_str() {
        "/landing" => HttpReply::html("other landing"),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let other_landing = other.url("/landing").to_string();
    let site = {
        let other_landing = other_landing.clone();
        TestServer::start(move |request| match request.path.as_str() {
            "/verify" => match request.cookie() {
                Some(cookie) if cookie.contains(&format!("cf_clearance={OLD_SECRET}")) => {
                    HttpReply::html("old session verified")
                }
                Some(cookie) if cookie.contains(&format!("cf_clearance={NEW_SECRET}")) => {
                    HttpReply::redirect(&other_landing)
                }
                _ => HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge"),
            },
            "/doc" => HttpReply::html("document for old"),
            _ => HttpReply::text(404, "missing"),
        })
        .await
    };

    let transport = ReqwestSiteTransport::new(site.origin()).expect("build transport");
    let verify_url = site.url("/verify");
    let old_session = session(&[("cf_clearance", OLD_SECRET)], WEBVIEW_UA);
    let verified = transport
        .verify_session(old_session, &verify_url)
        .await
        .expect("the old session verifies");
    transport
        .install_session(verified)
        .expect("verified session installs on its own origin");

    let candidate = session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA);
    let error = transport
        .verify_session(candidate, &verify_url)
        .await
        .expect_err("a verification redirect to another origin must not verify a session");
    assert!(
        matches!(error, TransportError::UnexpectedContent(_)),
        "a verification redirect off the site origin must be UnexpectedContent, got {error:?}"
    );
    let rendered = format!("{error} {error:?}");
    for secret in [OLD_SECRET, NEW_SECRET, "cf_clearance"] {
        assert!(
            !rendered.contains(secret),
            "verification error leaked cookie material {secret:?}: {rendered}"
        );
    }

    // 후보는 설치되지 않았으므로 다운로드용 연결은 이전 세션을 그대로 쓴다.
    let document = transport
        .fetch(SiteRequest::document(site.url("/doc")))
        .await
        .result
        .expect("the previous session still works");
    assert_eq!(document.bytes, b"document for old");
    let document_request = site
        .requests_for("/doc")
        .pop()
        .expect("document request recorded");
    assert_eq!(
        document_request.cookie(),
        Some(format!("cf_clearance={OLD_SECRET}").as_str())
    );
    assert_eq!(document_request.user_agent(), Some(WEBVIEW_UA));

    // 다른 출처로 가는 리다이렉트는 따라가지 않는다: 그 서버는 요청을 하나도
    // 받지 않았어야 한다.
    assert_eq!(
        other.requests().len(),
        0,
        "the off-origin redirect target must not receive any request"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_same_origin_redirect_during_verification_is_followed() {
    let server = TestServer::start(|request| match request.path.as_str() {
        "/verify" => HttpReply::redirect("/verify-final"),
        "/verify-final" => match request.cookie() {
            Some(cookie) if cookie.contains(&format!("cf_clearance={NEW_SECRET}")) => {
                HttpReply::html("same-origin redirect verified")
            }
            _ => HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge"),
        },
        "/doc" => HttpReply::html("document"),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let transport = ReqwestSiteTransport::new(server.origin()).expect("build transport");
    let candidate = session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA);
    let verified = transport
        .verify_session(candidate, &server.url("/verify"))
        .await
        .expect("a same-origin redirect during verification is followed");
    transport
        .install_session(verified)
        .expect("verified session installs on its own origin");

    transport
        .fetch(SiteRequest::document(server.url("/doc")))
        .await
        .result
        .expect("document fetch uses the verified session");
    let document_request = server
        .requests_for("/doc")
        .pop()
        .expect("document request recorded");
    assert_eq!(
        document_request.cookie(),
        Some(format!("cf_clearance={NEW_SECRET}").as_str())
    );
    assert_eq!(server.requests_for("/verify").len(), 1);
    assert_eq!(server.requests_for("/verify-final").len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_verification_errors_hide_cookie_bearing_redirect_targets() {
    let other = TestServer::start(|request| match request.path.as_str() {
        path if path.starts_with("/leak-offsite-ok") => HttpReply::html("other landing"),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let other_ok = other.url("/leak-offsite-ok").to_string();
    let non_text = non_text_location_with_cookies();
    let site = {
        let other_ok = other_ok.clone();
        let non_text = non_text.clone();
        TestServer::start(move |request| {
            let path = request.path.split('?').next().unwrap_or_default();
            match path {
                "/verify-ok" => HttpReply::html("verified"),
                "/verify-offsite" => redirect_with_received_cookie(request, &other_ok),
                "/verify-http" => redirect_with_received_cookie(request, "/leak-http-target"),
                "/verify-body" => redirect_with_received_cookie(request, "/leak-body-target"),
                "/verify-loop" => redirect_with_received_cookie(request, "/verify-loop"),
                "/verify-bad-location" => redirect_with_received_cookie(
                    request,
                    &format!("http://[bad-{BAD_LOCATION_MARKER}"),
                ),
                "/verify-non-text" => {
                    HttpReply::text(302, "").with_raw_header("location", &non_text)
                }
                "/verify-challenge" => {
                    redirect_with_received_cookie(request, "/leak-challenge-target")
                }
                "/leak-http-target" => HttpReply::text(503, "unavailable"),
                "/leak-body-target" => HttpReply::text(200, "short")
                    .with_declared_length(100)
                    .close(),
                "/leak-challenge-target" => {
                    HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge")
                }
                _ => HttpReply::text(404, "missing"),
            }
        })
        .await
    };
    let transport = ReqwestSiteTransport::new(site.origin()).expect("build transport");
    let candidate = session(
        &[("cf_clearance", OLD_SECRET), ("__cf_bm", BAD_SECRET)],
        WEBVIEW_UA,
    );

    // (a) 출처 밖 리다이렉트: 대상 서버에 요청하지 않고 실패한다.
    let error = transport
        .verify_session(candidate.clone(), &site.url("/verify-offsite"))
        .await
        .expect_err("an off-origin verification redirect must fail");
    assert!(
        matches!(&error, TransportError::UnexpectedContent(_)),
        "an off-origin verification redirect must be UnexpectedContent, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(&error, "verify off-origin redirect");
    assert_eq!(
        other.requests().len(),
        0,
        "the off-origin redirect target must not receive a request"
    );

    // (b) 같은 출처 리다이렉트 뒤 HTTP 오류.
    let error = transport
        .verify_session(candidate.clone(), &site.url("/verify-http"))
        .await
        .expect_err("an HTTP error after a same-origin redirect must fail verification");
    assert!(
        matches!(&error, TransportError::HttpError { status: 503 }),
        "an HTTP error after a same-origin redirect must be HttpError(503), got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "verify HTTP error after redirect",
    );

    // (b) 같은 출처 리다이렉트 뒤 본문 읽기 실패.
    let error = transport
        .verify_session(candidate.clone(), &site.url("/verify-body"))
        .await
        .expect_err("a body read failure after a same-origin redirect must fail verification");
    assert!(
        matches!(&error, TransportError::RequestFailed(_)),
        "a body read failure must be RequestFailed, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "verify body failure after redirect",
    );
    assert_eq!(
        site.requests()
            .iter()
            .filter(|request| request.path.starts_with("/leak-body-target"))
            .count(),
        1
    );

    // (b) 같은 출처 리다이렉트 횟수 초과.
    let error = transport
        .verify_session(candidate.clone(), &site.url("/verify-loop"))
        .await
        .expect_err("a redirect loop must fail verification");
    assert!(
        matches!(&error, TransportError::RequestFailed(_)),
        "too many verification redirects must be RequestFailed, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(&error, "verify redirect limit");
    assert_eq!(
        site.requests()
            .iter()
            .filter(|request| request.path.starts_with("/verify-loop"))
            .count(),
        11,
        "the initial request plus ten followed redirects"
    );

    // (b) 서버가 돌려준 잘못된 Location(파싱 실패·비텍스트)에도 주소와 쿠키가
    // 오류 문자열에 나오지 않는다. Location 값에는 쿠키가 들어 있다.
    for (path, label, expected_detail) in [
        (
            "/verify-bad-location",
            "verify invalid Location URL",
            "invalid Location URL",
        ),
        (
            "/verify-non-text",
            "verify non-text Location header",
            "non-text Location header",
        ),
    ] {
        let error = transport
            .verify_session(candidate.clone(), &site.url(path))
            .await
            .expect_err("an unusable redirect Location must fail verification");
        assert!(
            matches!(&error, TransportError::UnexpectedContent(_)),
            "{label} must be UnexpectedContent, got {error:?}"
        );
        assert!(
            error.to_string().contains(expected_detail),
            "{label} must reject that Location: {error}"
        );
        assert_errors_do_not_echo_server_addresses_or_cookies(&error, label);
    }

    // (c) 같은 출처 리다이렉트 뒤 챌린지: 오류는 챌린지 URL을 들고 있지만
    // 표시·디버그 문자열에는 그 주소도 쿠키도 나오지 않는다.
    let challenge_target = site.url("/leak-challenge-target").to_string();
    let error = transport
        .verify_session(candidate, &site.url("/verify-challenge"))
        .await
        .expect_err("a challenge after a same-origin redirect must fail verification");
    match &error {
        TransportError::ChallengeRequired(url) => {
            assert!(
                url.as_str().starts_with(&challenge_target),
                "the challenge URL must be the redirected target: {url}"
            );
            assert!(url.as_str().contains("received="), "{url}");
            assert!(url.as_str().contains(OLD_SECRET), "{url}");
            assert!(url.as_str().contains(BAD_SECRET), "{url}");
        }
        other => panic!("a challenge after a redirect must be ChallengeRequired, got {other:?}"),
    }
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "verify challenge after redirect",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_errors_hide_cookie_bearing_redirect_targets() {
    let other = TestServer::start(|request| match request.path.as_str() {
        path if path.starts_with("/leak-offsite-broken") => HttpReply::text(200, "short")
            .with_declared_length(100)
            .close(),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let other_broken = other.url("/leak-offsite-broken").to_string();
    let reset_peer = failling_tcp_server(false).await;
    let reset_target = format!("http://127.0.0.1:{}/leak-offsite-reset", reset_peer.port);
    let non_text = non_text_location_with_cookies();
    let site = {
        let other_broken = other_broken.clone();
        let reset_target = reset_target.clone();
        let non_text = non_text.clone();
        TestServer::start(move |request| {
            let path = request.path.split('?').next().unwrap_or_default();
            match path {
                "/verify-ok" => HttpReply::html("verified"),
                "/go-offsite-broken" => redirect_with_received_cookie(request, &other_broken),
                "/go-offsite-reset" => redirect_with_received_cookie(request, &reset_target),
                "/go-offsite-loopback" => redirect_with_received_cookie(
                    request,
                    "http://outside.invalid/leak-outside-target",
                ),
                "/go-http" => redirect_with_received_cookie(request, "/leak-http-target"),
                "/go-body" => redirect_with_received_cookie(request, "/leak-body-target"),
                "/go-loop" => redirect_with_received_cookie(request, "/go-loop"),
                "/go-bad-location" => redirect_with_received_cookie(
                    request,
                    &format!("http://[bad-{BAD_LOCATION_MARKER}"),
                ),
                "/go-non-text" => HttpReply::text(302, "").with_raw_header("location", &non_text),
                "/go-challenge" => redirect_with_received_cookie(request, "/leak-challenge-target"),
                "/leak-http-target" => HttpReply::text(503, "unavailable"),
                "/leak-body-target" => HttpReply::text(200, "short")
                    .with_declared_length(100)
                    .close(),
                "/leak-challenge-target" => {
                    HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge")
                }
                _ => HttpReply::text(404, "missing"),
            }
        })
        .await
    };
    let transport = ReqwestSiteTransport::with_policy(
        site.origin(),
        Duration::from_secs(30),
        RetryPolicy {
            response_retry_initial_delay: Duration::ZERO,
            rate_limit_retry_initial_delay: Duration::ZERO,
            ..RetryPolicy::default()
        },
    )
    .expect("build transport");
    let candidate = session(
        &[("cf_clearance", OLD_SECRET), ("__cf_bm", BAD_SECRET)],
        WEBVIEW_UA,
    );
    let verified = transport
        .verify_session(candidate.clone(), &site.url("/verify-ok"))
        .await
        .expect("the old session verifies");
    transport
        .install_session(verified)
        .expect("verified session installs on its own origin");

    // (a) 출처 밖 리다이렉트는 다운로드에서도 따라가지만, 그 뒤 실패의 오류
    // 문자열에는 대상 주소와 쿠키가 나오지 않는다.
    let error = transport
        .fetch(SiteRequest::document(site.url("/go-offsite-broken")))
        .await
        .result
        .expect_err("a body failure at the off-origin redirect target must fail the download");
    assert!(
        matches!(&error, TransportError::RequestFailed(_)),
        "a body failure at the off-origin target must be RequestFailed, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "download off-origin target body failure",
    );
    assert_eq!(
        other
            .requests()
            .iter()
            .filter(|request| request.path.starts_with("/leak-offsite-broken"))
            .count(),
        1,
        "a download follows an off-origin redirect"
    );

    // (a) loopback 전용 전송은 출처 밖 홉을 거부하며 대상 주소를 오류에 남기지 않는다.
    let loopback = ReqwestSiteTransport::loopback_only(site.origin()).expect("build loopback");
    let loopback_verified = loopback
        .verify_session(candidate, &site.url("/verify-ok"))
        .await
        .expect("the old session verifies on the loopback transport");
    loopback
        .install_session(loopback_verified)
        .expect("verified session installs on the loopback transport");
    let error = loopback
        .fetch(SiteRequest::document(site.url("/go-offsite-loopback")))
        .await
        .result
        .expect_err("the loopback policy must refuse the off-origin redirect hop");
    assert!(
        matches!(&error, TransportError::UnexpectedContent(_)),
        "a loopback redirect refusal must be UnexpectedContent, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(&error, "download loopback refusal");

    // (a) 출처 밖 리다이렉트 대상과의 연결이 실패한 경우(map_request_error).
    let error = transport
        .fetch(SiteRequest::document(site.url("/go-offsite-reset")))
        .await
        .result
        .expect_err(
            "a connection failure at the off-origin redirect target must fail the download",
        );
    assert!(
        matches!(&error, TransportError::RequestFailed(_)),
        "an off-origin target connection failure must be RequestFailed, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "download off-origin connection failure",
    );

    // (b) 같은 출처 리다이렉트 뒤 HTTP 오류.
    let error = transport
        .fetch(SiteRequest::document(site.url("/go-http")))
        .await
        .result
        .expect_err("an HTTP error after a same-origin redirect must fail the download");
    assert!(
        matches!(&error, TransportError::HttpError { status: 503 }),
        "an HTTP error after a same-origin redirect must be HttpError(503), got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "download HTTP error after redirect",
    );

    // (b) 같은 출처 리다이렉트 뒤 본문 읽기 실패.
    let error = transport
        .fetch(SiteRequest::document(site.url("/go-body")))
        .await
        .result
        .expect_err("a body read failure after a same-origin redirect must fail the download");
    assert!(
        matches!(&error, TransportError::RequestFailed(_)),
        "a body read failure must be RequestFailed, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "download body failure after redirect",
    );
    assert_eq!(
        site.requests()
            .iter()
            .filter(|request| request.path.starts_with("/leak-body-target"))
            .count(),
        1
    );

    // (b) 같은 출처 리다이렉트 횟수 초과.
    let error = transport
        .fetch(SiteRequest::document(site.url("/go-loop")))
        .await
        .result
        .expect_err("a redirect loop must fail the download");
    assert!(
        matches!(&error, TransportError::RequestFailed(_)),
        "too many download redirects must be RequestFailed, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(&error, "download redirect limit");
    assert_eq!(
        site.requests()
            .iter()
            .filter(|request| request.path.starts_with("/go-loop"))
            .count(),
        11,
        "the initial request plus ten followed redirects"
    );

    // (b) 서버가 돌려준 잘못된 Location(파싱 실패·비텍스트)에도 주소와 쿠키가
    // 오류 문자열에 나오지 않는다. Location 값에는 쿠키가 들어 있다.
    for (path, label, expected_detail) in [
        (
            "/go-bad-location",
            "download invalid Location URL",
            "invalid Location URL",
        ),
        (
            "/go-non-text",
            "download non-text Location header",
            "non-text Location header",
        ),
    ] {
        let error = transport
            .fetch(SiteRequest::document(site.url(path)))
            .await
            .result
            .expect_err("an unusable redirect Location must fail the download");
        assert!(
            matches!(&error, TransportError::UnexpectedContent(_)),
            "{label} must be UnexpectedContent, got {error:?}"
        );
        assert!(
            error.to_string().contains(expected_detail),
            "{label} must reject that Location: {error}"
        );
        assert_errors_do_not_echo_server_addresses_or_cookies(&error, label);
    }

    // (c) 같은 출처 리다이렉트 뒤 챌린지.
    let challenge_target = site.url("/leak-challenge-target").to_string();
    let error = transport
        .fetch(SiteRequest::document(site.url("/go-challenge")))
        .await
        .result
        .expect_err("a challenge after a same-origin redirect must fail the download");
    match &error {
        TransportError::ChallengeRequired(url) => {
            assert!(
                url.as_str().starts_with(&challenge_target),
                "the challenge URL must be the redirected target: {url}"
            );
            assert!(url.as_str().contains("received="), "{url}");
            assert!(url.as_str().contains(OLD_SECRET), "{url}");
            assert!(url.as_str().contains(BAD_SECRET), "{url}");
        }
        other => panic!("a challenge after a redirect must be ChallengeRequired, got {other:?}"),
    }
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "download challenge after redirect",
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_challenge_header_wins_over_an_off_origin_redirect_without_requesting_the_target() {
    let other =
        TestServer::start(|_| HttpReply::html("the redirect target must stay unrequested")).await;
    let target = other.url("/leak-offsite-target").to_string();
    let site = {
        let target = target.clone();
        TestServer::start(move |request| {
            let path = request.path.split('?').next().unwrap_or_default();
            match path {
                "/verify-ok" => HttpReply::html("verified"),
                "/challenge-redirect-verify" | "/challenge-redirect-download" => {
                    redirect_with_received_cookie(request, &target)
                        .with_header("cf-mitigated", "challenge")
                }
                _ => HttpReply::text(404, "missing"),
            }
        })
        .await
    };
    let transport = ReqwestSiteTransport::new(site.origin()).expect("build transport");
    let candidate = session(
        &[("cf_clearance", OLD_SECRET), ("__cf_bm", BAD_SECRET)],
        WEBVIEW_UA,
    );

    let verify_url = site.url("/challenge-redirect-verify");
    let error = transport
        .verify_session(candidate.clone(), &verify_url)
        .await
        .expect_err("a challenged off-origin redirect response must fail verification");
    assert_eq!(
        error,
        TransportError::ChallengeRequired(verify_url),
        "the challenge header must take precedence over the off-origin redirect"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "verify challenge header precedence",
    );

    let verified = transport
        .verify_session(candidate, &site.url("/verify-ok"))
        .await
        .expect("the old session verifies");
    transport
        .install_session(verified)
        .expect("verified session installs on its own origin");
    let download_url = site.url("/challenge-redirect-download");
    let error = transport
        .fetch(SiteRequest::document(download_url.clone()))
        .await
        .result
        .expect_err("a challenged off-origin redirect response must fail the download");
    assert_eq!(
        error,
        TransportError::ChallengeRequired(download_url),
        "the challenge header must take precedence over the off-origin redirect"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "download challenge header precedence",
    );
    assert_eq!(
        other.requests().len(),
        0,
        "the off-origin redirect target must not receive any request"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_errors_never_echo_a_cookie_bearing_verify_url() {
    let other =
        TestServer::start(|_| HttpReply::html("the off-origin server must stay unrequested")).await;
    let other_target = other.url("/landing").to_string();
    let site = {
        let other_target = other_target.clone();
        TestServer::start(move |request| {
            let path = request.path.split('?').next().unwrap_or_default();
            match path {
                "/verify-offsite" => redirect_with_received_cookie(request, &other_target),
                "/verify-http" => HttpReply::text(503, "unavailable"),
                _ => HttpReply::text(404, "missing"),
            }
        })
        .await
    };
    let transport = ReqwestSiteTransport::new(site.origin()).expect("build transport");
    let candidate = session(
        &[("cf_clearance", OLD_SECRET), ("__cf_bm", BAD_SECRET)],
        WEBVIEW_UA,
    );
    let cookie_query = format!("cf_clearance={OLD_SECRET}&__cf_bm={BAD_SECRET}");

    // (a) 확인 URL 자체에 쿠키가 든 채 출처 밖 리다이렉트를 받는다.
    let verify_url = site.url(&format!("/verify-offsite?{cookie_query}"));
    let error = transport
        .verify_session(candidate.clone(), &verify_url)
        .await
        .expect_err("an off-origin verification redirect must fail");
    assert!(
        matches!(&error, TransportError::UnexpectedContent(_)),
        "an off-origin verification redirect must be UnexpectedContent, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "verify off-origin redirect with a cookie-bearing verify_url",
    );
    assert_eq!(
        other.requests().len(),
        0,
        "the off-origin redirect target must not receive a request"
    );

    // (b) 확인 URL 자체에 쿠키가 든 채 HTTP 오류를 받는다.
    let verify_url = site.url(&format!("/verify-http?{cookie_query}"));
    let error = transport
        .verify_session(candidate.clone(), &verify_url)
        .await
        .expect_err("an HTTP error must fail verification");
    assert!(
        matches!(&error, TransportError::HttpError { status: 503 }),
        "an HTTP error must be HttpError(503), got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "verify HTTP error with a cookie-bearing verify_url",
    );

    // (c) 확인 URL 자체에 쿠키가 든 채 연결이 실패한다.
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind a port that will be closed");
    let closed_port = listener.local_addr().expect("closed port address").port();
    drop(listener);
    let closed_origin =
        Url::parse(&format!("http://127.0.0.1:{closed_port}/")).expect("valid closed origin");
    let closed_transport = ReqwestSiteTransport::new(
        SiteOrigin::from_url(&closed_origin).expect("valid closed site origin"),
    )
    .expect("build transport for the closed port");
    let verify_url = closed_origin
        .join(&format!("verify?{cookie_query}"))
        .expect("valid verify URL");
    let error = closed_transport
        .verify_session(candidate.clone(), &verify_url)
        .await
        .expect_err("connecting to the closed port must fail verification");
    assert!(
        matches!(&error, TransportError::RequestFailed(_)),
        "a connection failure must be RequestFailed, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "verify connection failure with a cookie-bearing verify_url",
    );

    // (d) 확인 URL 자체가 출처 밖이고 쿠키가 쿼리에 들어 있다.
    let verify_url = other.url(&format!("/verify?{cookie_query}"));
    let error = transport
        .verify_session(candidate, &verify_url)
        .await
        .expect_err("a verify URL outside the configured site origin must fail");
    assert!(
        matches!(&error, TransportError::UnexpectedContent(_)),
        "a verify URL outside the configured site origin must be UnexpectedContent, got {error:?}"
    );
    assert_errors_do_not_echo_server_addresses_or_cookies(
        &error,
        "verify URL outside the site origin with a cookie-bearing query",
    );
    assert_eq!(
        other.requests().len(),
        0,
        "a verify URL outside the configured site origin must not be requested"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_verified_session_is_only_installed_when_the_caller_installs_it() {
    let server = TestServer::start(|request| match request.path.as_str() {
        "/verify" => match request.cookie() {
            Some(cookie) if cookie.contains(&format!("cf_clearance={OLD_SECRET}")) => {
                HttpReply::html("old session verified")
            }
            Some(cookie) if cookie.contains(&format!("cf_clearance={NEW_SECRET}")) => {
                HttpReply::html("new session verified")
            }
            _ => HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge"),
        },
        "/doc" => HttpReply::html("document"),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let transport = ReqwestSiteTransport::new(server.origin()).expect("build transport");
    let verify_url = server.url("/verify");

    let old = session(&[("cf_clearance", OLD_SECRET)], WEBVIEW_UA);
    let verified_old = transport
        .verify_session(old, &verify_url)
        .await
        .expect("old session verifies");
    // 확인만으로는 설치되지 않는다.
    transport
        .fetch(SiteRequest::document(server.url("/doc")))
        .await
        .result
        .expect("document fetch succeeds without a session");
    let before_install = server
        .requests_for("/doc")
        .pop()
        .expect("document request recorded");
    assert_eq!(
        before_install.cookie(),
        None,
        "verify_session must not install the session"
    );
    assert_eq!(
        before_install.user_agent(),
        Some(app_user_agent().as_str()),
        "without an installed session the app User-Agent is used"
    );

    transport
        .install_session(verified_old)
        .expect("verified old session installs on its own origin");
    let new = session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA);
    let verified_new = transport
        .verify_session(new, &verify_url)
        .await
        .expect("new session verifies");
    // 새 세션도 설치하기 전에는 이전 세션이 그대로 다운로드에 쓰인다.
    transport
        .fetch(SiteRequest::document(server.url("/doc")))
        .await
        .result
        .expect("document fetch uses the old session");
    let before_reinstall = server
        .requests_for("/doc")
        .pop()
        .expect("document request recorded");
    assert_eq!(
        before_reinstall.cookie(),
        Some(format!("cf_clearance={OLD_SECRET}").as_str()),
        "a verified candidate must not replace the installed session until install_session"
    );
    assert_eq!(before_reinstall.user_agent(), Some(WEBVIEW_UA));

    let verified_debug = format!("{verified_new:?}");
    for secret in [OLD_SECRET, NEW_SECRET, "cf_clearance"] {
        assert!(
            !verified_debug.contains(secret),
            "VerifiedSession Debug leaked cookie material {secret:?}: {verified_debug}"
        );
    }

    transport
        .install_session(verified_new)
        .expect("verified new session installs on its own origin");
    transport
        .fetch(SiteRequest::document(server.url("/doc")))
        .await
        .result
        .expect("document fetch uses the installed session");
    let after_install = server
        .requests_for("/doc")
        .pop()
        .expect("document request recorded");
    assert_eq!(
        after_install.cookie(),
        Some(format!("cf_clearance={NEW_SECRET}").as_str()),
        "install_session installs the verified candidate"
    );
    assert_eq!(after_install.user_agent(), Some(WEBVIEW_UA));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn installing_a_session_bumps_a_monotonic_generation_and_notifies_subscribers() {
    let server = TestServer::start(|request| match request.path.as_str() {
        "/verify" => HttpReply::html("verified"),
        "/verify-fail" => {
            HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge")
        }
        _ => HttpReply::html("document"),
    })
    .await;
    let transport = ReqwestSiteTransport::new(server.origin()).expect("build transport");
    let verify_url = server.url("/verify");
    assert_eq!(
        transport.session_generation(),
        0,
        "a transport without an installed session is generation 0"
    );
    let mut changes = transport.session_changes();
    assert_eq!(*changes.borrow_and_update(), 0);

    let first = transport
        .verify_session(
            session(&[("cf_clearance", OLD_SECRET)], WEBVIEW_UA),
            &verify_url,
        )
        .await
        .expect("the first session verifies");
    assert_eq!(
        transport.session_generation(),
        0,
        "verification alone does not apply a session or bump the generation"
    );
    transport
        .install_session(first)
        .expect("the verified session installs");
    assert_eq!(transport.session_generation(), 1);
    assert!(
        changes.has_changed().expect("watch sender is alive"),
        "installing a session notifies generation subscribers"
    );
    assert_eq!(*changes.borrow_and_update(), 1);

    let failed = transport
        .verify_session(
            session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA),
            &server.url("/verify-fail"),
        )
        .await;
    assert!(failed.is_err(), "a challenged candidate fails verification");
    assert_eq!(
        transport.session_generation(),
        1,
        "a failed verification leaves the generation and session unchanged"
    );
    assert!(
        !changes.has_changed().expect("watch sender is alive"),
        "a failed verification does not notify generation subscribers"
    );

    let second = transport
        .verify_session(
            session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA),
            &verify_url,
        )
        .await
        .expect("the second session verifies");
    transport
        .install_session(second)
        .expect("the second verified session installs");
    assert_eq!(transport.session_generation(), 2);
    assert_eq!(*changes.borrow_and_update(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_verified_session_cannot_be_installed_into_another_origin_transport() {
    let site = TestServer::start(|request| match request.path.as_str() {
        "/verify" => match request.cookie() {
            Some(cookie) if cookie.contains(&format!("cf_clearance={NEW_SECRET}")) => {
                HttpReply::html("candidate verified on the site")
            }
            _ => HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge"),
        },
        "/doc" => HttpReply::html("site document"),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let other = TestServer::start(|request| match request.path.as_str() {
        "/verify" => match request.cookie() {
            Some(cookie) if cookie.contains(&format!("cf_clearance={OLD_SECRET}")) => {
                HttpReply::html("old session verified on the other origin")
            }
            _ => HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge"),
        },
        "/doc" => HttpReply::html("other document"),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let site_transport = ReqwestSiteTransport::new(site.origin()).expect("build site transport");
    let other_transport = ReqwestSiteTransport::new(other.origin()).expect("build other transport");

    // 다른 출처의 전송에는 그 출처에서 확인한 세션을 먼저 설치해 둔다.
    let old = session(&[("cf_clearance", OLD_SECRET)], WEBVIEW_UA);
    let verified_old = other_transport
        .verify_session(old, &other.url("/verify"))
        .await
        .expect("the old session verifies on the other origin");
    other_transport
        .install_session(verified_old)
        .expect("a session verified on the same origin installs");

    // 사이트에서 통과한 세션은 다른 출처 전송에 설치할 수 없다.
    let candidate = session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA);
    let verified = site_transport
        .verify_session(candidate, &site.url("/verify"))
        .await
        .expect("the candidate verifies on the site");
    let error = other_transport
        .install_session(verified)
        .expect_err("a session verified for another origin must not install");
    assert!(
        matches!(error, TransportError::UnexpectedContent(_)),
        "a mismatched-origin install must be UnexpectedContent, got {error:?}"
    );
    let rendered = format!("{error} {error:?}");
    for secret in [OLD_SECRET, NEW_SECRET, "cf_clearance"] {
        assert!(
            !rendered.contains(secret),
            "mismatched-origin error leaked cookie material {secret:?}: {rendered}"
        );
    }

    // 기존 세션은 그대로 남고, 사이트 쪽에도 후보가 설치되지 않았다.
    let other_document = other_transport
        .fetch(SiteRequest::document(other.url("/doc")))
        .await
        .result
        .expect("the other transport still downloads with its old session");
    assert_eq!(other_document.bytes, b"other document");
    let other_request = other
        .requests_for("/doc")
        .pop()
        .expect("other document request recorded");
    assert_eq!(
        other_request.cookie(),
        Some(format!("cf_clearance={OLD_SECRET}").as_str())
    );
    assert_eq!(other_request.user_agent(), Some(WEBVIEW_UA));

    let site_document = site_transport
        .fetch(SiteRequest::document(site.url("/doc")))
        .await
        .result
        .expect("the site transport downloads without a session");
    assert_eq!(site_document.bytes, b"site document");
    let site_request = site
        .requests_for("/doc")
        .pop()
        .expect("site document request recorded");
    assert_eq!(site_request.cookie(), None);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_timeout_fails_fast_and_leaves_no_candidate_installed() {
    let server = TestServer::start(|request| match request.path.as_str() {
        "/verify" => match request.cookie() {
            Some(cookie) if cookie.contains(&format!("cf_clearance={OLD_SECRET}")) => {
                HttpReply::html("old session verified")
            }
            _ => HttpReply::html("late candidate verification").delay(Duration::from_millis(600)),
        },
        "/doc" => HttpReply::html("document"),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let transport = ReqwestSiteTransport::with_policy(
        server.origin(),
        Duration::from_secs(2),
        RetryPolicy {
            verification_timeout: Duration::from_millis(150),
            ..RetryPolicy::new(
                Duration::from_secs(3),
                Duration::from_millis(20),
                Duration::from_millis(500),
            )
        },
    )
    .expect("build transport");
    let candidate = session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA);
    let started = Instant::now();
    let error = transport
        .verify_session(candidate, &server.url("/verify"))
        .await
        .expect_err("a response slower than verification_timeout must not verify");
    let elapsed = started.elapsed();
    assert!(
        matches!(error, TransportError::RequestFailed(_)),
        "a verification deadline must be RequestFailed, got {error:?}"
    );
    let rendered = format!("{error} {error:?}").to_ascii_lowercase();
    assert!(
        rendered.contains("timed out") || rendered.contains("timeout"),
        "the error must say the verification timed out: {rendered}"
    );
    for secret in [OLD_SECRET, NEW_SECRET, "cf_clearance"] {
        assert!(
            !rendered.contains(secret),
            "verification timeout error leaked cookie material {secret:?}: {rendered}"
        );
    }
    assert!(
        elapsed < Duration::from_millis(1200),
        "verification timeout must stop waiting long before the 600ms response; took {elapsed:?}"
    );

    transport
        .fetch(SiteRequest::document(server.url("/doc")))
        .await
        .result
        .expect("a download still works without a session");
    let document_request = server
        .requests_for("/doc")
        .pop()
        .expect("document request recorded");
    assert_eq!(
        document_request.cookie(),
        None,
        "a timed-out candidate must not be installed"
    );
    assert_eq!(
        document_request.user_agent(),
        Some(app_user_agent().as_str())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_timeout_keeps_the_previous_session_while_downloads_keep_the_read_timeout() {
    let server = TestServer::start(|request| match request.path.as_str() {
        "/verify" => match request.cookie() {
            Some(cookie) if cookie.contains(&format!("cf_clearance={OLD_SECRET}")) => {
                HttpReply::html("old session verified")
            }
            _ => HttpReply::html("late candidate verification").delay(Duration::from_millis(600)),
        },
        "/doc" => HttpReply::html("document"),
        "/slow" => HttpReply::html("slow document").delay(Duration::from_millis(250)),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let transport = ReqwestSiteTransport::with_policy(
        server.origin(),
        Duration::from_secs(2),
        RetryPolicy {
            verification_timeout: Duration::from_millis(150),
            ..RetryPolicy::new(
                Duration::from_secs(3),
                Duration::from_millis(20),
                Duration::from_millis(500),
            )
        },
    )
    .expect("build transport");
    let verify_url = server.url("/verify");

    let old = session(&[("cf_clearance", OLD_SECRET)], WEBVIEW_UA);
    let verified = transport
        .verify_session(old, &verify_url)
        .await
        .expect("the fast old session verifies");
    transport
        .install_session(verified)
        .expect("verified session installs on its own origin");

    let candidate = session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA);
    let started = Instant::now();
    let error = transport
        .verify_session(candidate, &verify_url)
        .await
        .expect_err("a response slower than verification_timeout must not verify");
    let elapsed = started.elapsed();
    assert!(
        matches!(error, TransportError::RequestFailed(_)),
        "a verification deadline must be RequestFailed, got {error:?}"
    );
    assert!(
        elapsed < Duration::from_millis(1200),
        "verification timeout must not wait for the delayed response; took {elapsed:?}"
    );

    transport
        .fetch(SiteRequest::document(server.url("/doc")))
        .await
        .result
        .expect("the previous session still works");
    let document_request = server
        .requests_for("/doc")
        .pop()
        .expect("document request recorded");
    assert_eq!(
        document_request.cookie(),
        Some(format!("cf_clearance={OLD_SECRET}").as_str()),
        "a timed-out verification must leave the previous session installed"
    );
    assert_eq!(document_request.user_agent(), Some(WEBVIEW_UA));

    // 같은 전송의 다운로드 읽기 제한은 read_timeout(2초) 그대로다. 지연 응답이
    // verification_timeout(150ms)보다 오래 걸려도 다운로드는 성공한다.
    let started = Instant::now();
    let slow = transport
        .fetch(SiteRequest::document(server.url("/slow")))
        .await
        .result
        .expect("download read timeout must not be replaced by verification_timeout");
    assert_eq!(slow.bytes, b"slow document");
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "the slow download response really was delayed past verification_timeout"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_timeout_also_bounds_retried_connection_attempts() {
    let server = stalling_tcp_server().await;
    let origin = SiteOrigin::from_url(&transport_url(server.port)).expect("valid origin");
    let transport = ReqwestSiteTransport::with_policy(
        origin,
        Duration::from_secs(2),
        RetryPolicy {
            verification_timeout: Duration::from_millis(280),
            ..RetryPolicy::new(
                Duration::from_secs(5),
                Duration::from_millis(15),
                Duration::from_millis(100),
            )
        },
    )
    .expect("build transport");
    let candidate = session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA);
    let started = Instant::now();
    let error = tokio::time::timeout(
        Duration::from_millis(1500),
        transport.verify_session(candidate, &transport_url(server.port)),
    )
    .await
    .expect("the verification deadline must fire before the retry budget")
    .expect_err("stalled connection attempts cannot verify");
    let elapsed = started.elapsed();
    assert!(
        matches!(error, TransportError::RequestFailed(_)),
        "the verification deadline must be RequestFailed, got {error:?}"
    );
    assert!(
        format!("{error}")
            .to_ascii_lowercase()
            .contains("timed out"),
        "deadline error must mention the timeout: {error}"
    );
    assert!(
        elapsed < Duration::from_millis(1400),
        "verification_timeout must end the retry loop; took {elapsed:?}"
    );
    let accepts = server.accepts.load(Ordering::SeqCst);
    assert!(
        accepts >= 2,
        "the retry loop should have started more than one attempt before the deadline; accepts={accepts}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verification_timeout_covers_reading_the_response_body() {
    // 헤더와 본문 일부만 보내고 연결을 유지해 본문 읽기가 끝나지 않게 한다.
    let server = TestServer::start(|request| match request.path.as_str() {
        "/verify" => HttpReply::text(200, "partial").with_declared_length(1000),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let transport = ReqwestSiteTransport::with_policy(
        server.origin(),
        Duration::from_secs(2),
        RetryPolicy {
            verification_timeout: Duration::from_millis(150),
            ..RetryPolicy::new(
                Duration::from_secs(3),
                Duration::from_millis(20),
                Duration::from_millis(500),
            )
        },
    )
    .expect("build transport");
    let candidate = session(&[("cf_clearance", NEW_SECRET)], WEBVIEW_UA);
    let started = Instant::now();
    let error = tokio::time::timeout(
        Duration::from_millis(1200),
        transport.verify_session(candidate, &server.url("/verify")),
    )
    .await
    .expect("reading a stalled body must be bounded by verification_timeout")
    .expect_err("a stalled response body cannot verify");
    assert!(
        matches!(error, TransportError::RequestFailed(_)),
        "a body-read deadline must be RequestFailed, got {error:?}"
    );
    assert!(
        format!("{error}")
            .to_ascii_lowercase()
            .contains("timed out"),
        "deadline error must mention the timeout: {error}"
    );
    assert!(
        started.elapsed() < Duration::from_millis(1000),
        "verification_timeout must interrupt a stalled body read"
    );
    assert_eq!(
        server.requests_for("/verify").len(),
        1,
        "a response that already started must not be retried"
    );
}

// ---------------------------------------------------------------------------
// 타입이 있는 오류
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_typed_transport_failure_is_produced_from_a_real_response() {
    let server = TestServer::start(|request| match request.path.as_str() {
        "/challenge" => HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge"),
        "/challenge-redirect" => HttpReply::redirect("/challenge-target"),
        "/challenge-target" => {
            HttpReply::text(403, "challenged").with_header("cf-mitigated", "challenge")
        }
        "/not-a-challenge" => {
            HttpReply::text(403, "denied").with_header("cf-mitigated", "challenge-not")
        }
        "/denied" => HttpReply::text(403, "denied"),
        "/missing" => HttpReply::text(404, "missing"),
        "/limited" => HttpReply::text(429, "slow down").with_header("retry-after", "61"),
        "/limited-without-header" => HttpReply::text(429, "slow down"),
        "/server-error" => HttpReply::text(500, "boom"),
        "/no-content" => HttpReply::text(204, ""),
        "/created" => HttpReply::text(201, "made"),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let transport = ReqwestSiteTransport::with_policy(
        server.origin(),
        Duration::from_secs(30),
        RetryPolicy {
            response_retry_initial_delay: Duration::ZERO,
            rate_limit_retry_initial_delay: Duration::ZERO,
            ..RetryPolicy::default()
        },
    )
    .expect("build transport");

    let challenge_url = server.url("/challenge");
    assert_eq!(
        transport
            .fetch(SiteRequest::document(challenge_url.clone()))
            .await
            .result,
        Err(TransportError::ChallengeRequired(challenge_url))
    );

    // 리다이렉트 홉이 챌린지를 받으면 그 홉의 URL이 오류에 실린다.
    assert_eq!(
        transport
            .fetch(SiteRequest::document(server.url("/challenge-redirect")))
            .await
            .result,
        Err(TransportError::ChallengeRequired(
            server.url("/challenge-target")
        ))
    );

    assert_eq!(
        transport
            .fetch(SiteRequest::document(server.url("/not-a-challenge")))
            .await
            .result,
        Err(TransportError::AccessDenied)
    );
    assert_eq!(
        transport
            .fetch(SiteRequest::document(server.url("/denied")))
            .await
            .result,
        Err(TransportError::AccessDenied)
    );
    assert_eq!(
        transport
            .fetch(SiteRequest::document(server.url("/missing")))
            .await
            .result,
        Err(TransportError::NotFound)
    );
    assert_eq!(
        transport
            .fetch(SiteRequest::document(server.url("/limited-without-header")))
            .await
            .result,
        Err(TransportError::RateLimited { retry_after: None })
    );
    assert_eq!(
        transport
            .fetch(SiteRequest::document(server.url("/server-error")))
            .await
            .result,
        Err(TransportError::HttpError { status: 500 })
    );
    assert!(matches!(
        transport
            .fetch(SiteRequest::document(server.url("/no-content")))
            .await
            .result,
        Err(TransportError::UnexpectedContent(_))
    ));
    assert!(matches!(
        transport
            .fetch(SiteRequest::document(server.url("/created")))
            .await
            .result,
        Err(TransportError::UnexpectedContent(_))
    ));

    // 챌린지 응답 본문은 오류로 노출되지 않는다.
    let error_text = format!(
        "{:?}",
        transport
            .fetch(SiteRequest::document(server.url("/challenge")))
            .await
            .result
            .unwrap_err()
    );
    assert!(!error_text.contains("challenged"), "{error_text}");

    // 61초 대기는 이 서버의 다른 요청을 막으므로 마지막에 확인한다.
    assert_eq!(
        transport
            .fetch(SiteRequest::document(server.url("/limited")))
            .await
            .result,
        Err(TransportError::RateLimited {
            retry_after: Some(Duration::from_secs(61))
        })
    );
}

// ---------------------------------------------------------------------------
// 연결 수립 실패 분류와 재시도
// ---------------------------------------------------------------------------

struct RawAcceptServer {
    port: u16,
    accepts: Arc<AtomicUsize>,
    task: JoinHandle<()>,
    _held: Arc<Mutex<Vec<TcpStream>>>,
}

/// TCP 연결은 받아들이되 아무것도 응답하지 않는 서버. TLS 핸드셰이크가
/// 진행되지 않으므로 `connect_timeout`이 걸린다.
async fn stalling_tcp_server() -> RawAcceptServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let accepts = Arc::new(AtomicUsize::new(0));
    let held: Arc<Mutex<Vec<TcpStream>>> = Arc::new(Mutex::new(Vec::new()));
    let task = {
        let accepts = Arc::clone(&accepts);
        let held = Arc::clone(&held);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                accepts.fetch_add(1, Ordering::SeqCst);
                held.lock().expect("held lock").push(stream);
            }
        })
    };
    RawAcceptServer {
        port,
        accepts,
        task,
        _held: held,
    }
}

/// TCP 연결을 받자마자 실패시키는 서버. `reset`이 참이면 RST, 아니면 FIN으로
/// 닫아 TLS 핸드셰이크 도중 종료를 만든다.
async fn failling_tcp_server(reset: bool) -> RawAcceptServer {
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let port = listener.local_addr().expect("address").port();
    let accepts = Arc::new(AtomicUsize::new(0));
    let held: Arc<Mutex<Vec<TcpStream>>> = Arc::new(Mutex::new(Vec::new()));
    let task = {
        let accepts = Arc::clone(&accepts);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                accepts.fetch_add(1, Ordering::SeqCst);
                if reset {
                    // SO_LINGER 0은 TCP 연결을 RST로 끊어 Windows의 10054
                    // (ConnectionReset) 경로를 만든다.
                    #[allow(deprecated)]
                    let _ = stream.set_linger(Some(Duration::ZERO));
                }
                drop(stream);
            }
        })
    };
    RawAcceptServer {
        port,
        accepts,
        task,
        _held: held,
    }
}

impl Drop for RawAcceptServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn https_transport(
    port: u16,
    budget: Duration,
    interval: Duration,
    attempt: Duration,
) -> ReqwestSiteTransport {
    https_transport_with_read_timeout(port, Duration::from_secs(2), budget, interval, attempt)
}

fn https_transport_with_read_timeout(
    port: u16,
    read_timeout: Duration,
    budget: Duration,
    interval: Duration,
    attempt: Duration,
) -> ReqwestSiteTransport {
    let url = Url::parse(&format!("https://127.0.0.1:{port}/verify")).expect("valid URL");
    let origin = SiteOrigin::from_url(&url).expect("valid origin");
    ReqwestSiteTransport::with_policy(
        origin,
        read_timeout,
        RetryPolicy::new(budget, interval, attempt),
    )
    .expect("build transport")
}

// 이 환경의 Windows 방화벽은 닫힌 loopback 포트로 가는 SYN을 RST 대신 버려서
// 실제 연결 거부 오류를 로컬 서버로 만들 수 없다. 연결 거부가 즉시 실패인지는
// transport.rs 단위 테스트의 분류 규칙과, 인증서처럼 일시적이지 않은 연결
// 실패가 재시도 없이 RequestFailed로 끝나는 실제 TLS 시험으로 고정한다.

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dns_failure_fails_immediately_without_retrying() {
    let url = Url::parse("http://clearance-retry-test.invalid/doc").expect("valid URL");
    let origin = SiteOrigin::from_url(&url).expect("valid origin");
    let transport = ReqwestSiteTransport::with_policy(
        origin,
        Duration::from_secs(1),
        RetryPolicy::new(
            Duration::from_secs(3),
            Duration::from_millis(50),
            Duration::from_millis(500),
        ),
    )
    .expect("build transport");

    let started = Instant::now();
    let error = transport
        .fetch(SiteRequest::document(url))
        .await
        .result
        .expect_err("invalid hostname does not resolve");
    let elapsed = started.elapsed();
    assert!(
        matches!(error, TransportError::RequestFailed(_)),
        "DNS failure must be RequestFailed, got {error:?}"
    );
    assert!(
        elapsed < Duration::from_millis(2500),
        "DNS failure must not spend the retry budget; took {elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_timeouts_are_retried_in_order_until_the_budget_is_exhausted() {
    let server = stalling_tcp_server().await;
    let budget = Duration::from_millis(450);
    let transport = https_transport(
        server.port,
        budget,
        Duration::from_millis(20),
        Duration::from_millis(100),
    );
    let url = transport_url(server.port);

    let started = Instant::now();
    let error = tokio::time::timeout(Duration::from_secs(5), async {
        transport.fetch(SiteRequest::document(url)).await.result
    })
    .await
    .expect("connect timeout must bound each attempt, not hang")
    .expect_err("every attempt times out");
    let elapsed = started.elapsed();

    assert_eq!(error, TransportError::ConnectionResetExhausted);
    let accepts = server.accepts.load(Ordering::SeqCst);
    assert!(
        accepts >= 3,
        "connect timeout should be retried; accepts={accepts}"
    );
    assert!(
        elapsed >= budget && elapsed <= Duration::from_millis(2000),
        "the last attempt may finish just past the {budget:?} budget, took {elapsed:?}"
    );
}

/// 예산이 `interval + attempt_timeout`보다 짧아도 마감 전이면 다음 시도를
/// 시작하고, 그 시도는 마감을 넘겨 끝날 수 있다. 예전 규칙은 두 번째 시도가
/// 끝난 직후(약 420ms) 남은 시간이 `interval + attempt_timeout`보다 짧다며
/// 포기했지만, 새 규칙은 세 번째 시도를 시작해 예산을 조금 넘겨 끝난다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retry_starts_before_the_deadline_even_when_it_will_finish_after_the_budget() {
    let server = stalling_tcp_server().await;
    let budget = Duration::from_millis(630);
    let transport = https_transport(
        server.port,
        budget,
        Duration::from_millis(20),
        Duration::from_millis(200),
    );
    let url = transport_url(server.port);

    let started = Instant::now();
    let error = tokio::time::timeout(Duration::from_secs(5), async {
        transport.fetch(SiteRequest::document(url)).await.result
    })
    .await
    .expect("the last attempt must still be bounded by attempt_timeout")
    .expect_err("every attempt times out");
    let elapsed = started.elapsed();

    assert_eq!(error, TransportError::ConnectionResetExhausted);
    let accepts = server.accepts.load(Ordering::SeqCst);
    assert!(
        accepts >= 3,
        "a third attempt must start while the deadline has not passed, accepts={accepts}"
    );
    assert!(
        elapsed >= budget && elapsed <= Duration::from_millis(2000),
        "the attempt that started before the deadline ends just past the {budget:?} budget, took {elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tls_handshake_eof_is_retried_until_the_budget_is_exhausted() {
    let server = failling_tcp_server(false).await;
    let budget = Duration::from_millis(500);
    let transport = https_transport(
        server.port,
        budget,
        Duration::from_millis(20),
        Duration::from_millis(200),
    );
    let url = transport_url(server.port);

    let started = Instant::now();
    let error = transport
        .fetch(SiteRequest::document(url))
        .await
        .result
        .expect_err("TLS handshake is cut off");
    let elapsed = started.elapsed();

    assert_eq!(error, TransportError::ConnectionResetExhausted);
    let accepts = server.accepts.load(Ordering::SeqCst);
    assert!(accepts >= 3, "TLS EOF should be retried; accepts={accepts}");
    assert!(
        elapsed >= budget && elapsed <= Duration::from_millis(2500),
        "retries must continue until the {budget:?} budget expires, took {elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tls_handshake_reset_is_retried_until_the_budget_is_exhausted() {
    let server = failling_tcp_server(true).await;
    let budget = Duration::from_millis(500);
    let transport = https_transport(
        server.port,
        budget,
        Duration::from_millis(20),
        Duration::from_millis(200),
    );
    let url = transport_url(server.port);

    let started = Instant::now();
    let error = transport
        .fetch(SiteRequest::document(url))
        .await
        .result
        .expect_err("TLS handshake is reset");
    let elapsed = started.elapsed();

    assert_eq!(error, TransportError::ConnectionResetExhausted);
    let accepts = server.accepts.load(Ordering::SeqCst);
    assert!(
        accepts >= 3,
        "TLS reset should be retried; accepts={accepts}"
    );
    assert!(
        elapsed >= budget && elapsed <= Duration::from_millis(2500),
        "retries must continue until the {budget:?} budget expires, took {elapsed:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_fetch_future_stops_the_retries_immediately() {
    let server = failling_tcp_server(false).await;
    let transport = Arc::new(https_transport(
        server.port,
        Duration::from_secs(5),
        Duration::from_millis(100),
        Duration::from_millis(300),
    ));
    let url = transport_url(server.port);
    let handle = tokio::spawn({
        let transport = Arc::clone(&transport);
        async move { transport.fetch(SiteRequest::document(url)).await.result }
    });

    let wait_started = Instant::now();
    while server.accepts.load(Ordering::SeqCst) == 0 {
        assert!(
            wait_started.elapsed() < Duration::from_secs(3),
            "first attempt never connected"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    handle.abort();
    let _ = handle.await;
    // 취소 직후 이미 커널에 들어가 있던 연결 하나가 수락될 수 있으므로 잠깐
    // 기다린 뒤 기준을 잡는다. 그 뒤로는 새 연결 시도가 없어야 한다.
    tokio::time::sleep(Duration::from_millis(150)).await;
    let after_abort = server.accepts.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(600)).await;
    let later = server.accepts.load(Ordering::SeqCst);
    assert_eq!(
        later, after_abort,
        "dropped future must not keep retrying in the background (accepts {after_abort} -> {later})"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn warm_connections_are_reused_between_requests() {
    const REQUEST_COUNT: usize = 20;
    let server = TestServer::start(|_| HttpReply::html("<html>reused</html>")).await;
    let transport = ReqwestSiteTransport::new(server.origin()).expect("build transport");

    for index in 0..REQUEST_COUNT {
        let response = transport
            .fetch(SiteRequest::document(server.url(&format!("/warm/{index}"))))
            .await
            .result
            .expect("요청이 성공해야 한다");
        assert_eq!(
            response.bytes, b"<html>reused</html>",
            "응답 본문이 같아야 한다"
        );
    }
    assert_eq!(
        server.requests().len(),
        REQUEST_COUNT,
        "모든 요청이 서버에 도착해야 한다"
    );
    // 본문을 다 읽은 직후 다음 요청을 보내면 hyper-util 0.1.22의 on_idle 작업이
    // 연결을 풀에 돌려놓기 전이라 새 연결이 열릴 수 있다. 그래서 1개인지가 아니라
    // 요청 수보다 적은지만 본다.
    let connections = server.connection_count();
    assert!(
        connections < REQUEST_COUNT,
        "연결 재사용이 일어나면 열린 연결 수가 요청 수보다 적어야 한다: \
         연결 {connections}개, 요청 {REQUEST_COUNT}개"
    );
}

/// 같은 호스트로 요청 셋이 동시에 연결을 세우면 예산을 함께 쓰고, 서버가 TLS
/// 핸드셰이크에 응답하지 않아도 연결에 쓴 시간이 읽기 제한에 끼지 않아 예산
/// 안에서 함께 `ConnectionResetExhausted`로 끝난다(계약 10·11·12).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_share_one_connection_budget_when_tls_handshakes_stall() {
    let server = stalling_tcp_server().await;
    let budget = Duration::from_millis(600);
    let read_timeout = Duration::from_millis(120);
    let attempt_timeout = Duration::from_millis(200);
    let transport = Arc::new(https_transport_with_read_timeout(
        server.port,
        read_timeout,
        budget,
        Duration::from_millis(40),
        attempt_timeout,
    ));
    assert!(read_timeout < attempt_timeout && attempt_timeout < budget);
    let url = transport_url(server.port);
    let started = Instant::now();
    let (first, second, third) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(
            transport.fetch(SiteRequest::document(url.clone())),
            transport.fetch(SiteRequest::document(url.clone())),
            transport.fetch(SiteRequest::document(url.clone())),
        )
    })
    .await
    .expect("세 요청이 공유 예산 안에서 함께 끝나야 한다");
    let elapsed = started.elapsed();
    for result in [first, second, third] {
        assert!(
            matches!(result.result, Err(TransportError::ConnectionResetExhausted)),
            "all three requests must fail together with the exhausted budget: {result:?}"
        );
    }
    assert!(
        elapsed >= budget,
        "예산을 다 쓰기 전에는 실패하지 않는다: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "세 요청이 각자 예산을 쓰지 않고 함께 끝난다: {elapsed:?}"
    );
    assert!(
        server.accepts.load(Ordering::SeqCst) >= 2,
        "요청들이 같은 예산으로 연결을 시도한다"
    );
}

/// loopback 전용 전송의 probe도 fetch와 같은 주소 제한을 거친다. 로컬로 풀리는
/// loopback 밖 호스트 이름도 거부하므로 연결을 시도하지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn probe_obeys_the_loopback_only_address_restriction() {
    let server = TestServer::start(|_| HttpReply::html("local response")).await;
    let loopback =
        ReqwestSiteTransport::loopback_only(server.origin()).expect("loopback transport");
    let port = server.origin.port().expect("server port");
    let outside = Url::parse(&format!("http://localhost.:{port}/")).expect("valid URL");
    assert!(
        !loopback.probe(SiteRequest::document(outside)).await,
        "loopback 전용 전송의 probe는 loopback 밖 주소를 거부해야 한다"
    );
    assert_eq!(
        server.requests().len(),
        0,
        "거부한 probe는 서버에 요청하지 않는다"
    );
}

fn transport_url(port: u16) -> Url {
    Url::parse(&format!("https://127.0.0.1:{port}/verify")).expect("valid URL")
}

const COVER_BYTES: &[u8] = b"RIFF\x10\x00\x00\x00WEBPVP8 cover-image";

fn cover_reply() -> HttpReply {
    HttpReply::bytes(COVER_BYTES).with_header("content-type", "image/webp")
}

/// 표지 전용 경로도 loopback 전용 제한과 리다이렉트 홉마다의 주소 검사를
/// 그대로 받는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cover_fetch_obeys_loopback_only_and_per_hop_redirect_checks() {
    let server = TestServer::start(|request| match request.path.as_str() {
        "/covers/ok" => cover_reply(),
        "/covers/redirect-outside" => {
            let host = request.header("host").unwrap_or("127.0.0.1:1");
            let port = host.rsplit_once(':').map(|(_, port)| port).unwrap_or("1");
            HttpReply::redirect(&format!("http://localhost.:{port}/covers/outside"))
        }
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let transport =
        ReqwestSiteTransport::loopback_only(server.origin()).expect("loopback transport");

    let ok = transport
        .fetch_cover(SiteRequest::slide(server.url("/covers/ok")), 1024)
        .await
        .result
        .expect("loopback cover succeeds");
    assert_eq!(ok.bytes, COVER_BYTES);

    let port = server.origin.port().expect("server port");
    let outside = Url::parse(&format!("http://localhost.:{port}/covers/outside"))
        .expect("outside loopback URL");
    let refused = transport
        .fetch_cover(SiteRequest::slide(outside), 1024)
        .await
        .result
        .expect_err("a non-loopback cover URL is refused before connecting");
    assert!(matches!(refused, TransportError::UnexpectedContent(_)));

    let redirected = transport
        .fetch_cover(
            SiteRequest::slide(server.url("/covers/redirect-outside")),
            1024,
        )
        .await
        .result
        .expect_err("a redirect hop outside loopback is refused");
    assert!(
        matches!(&redirected, TransportError::UnexpectedContent(detail) if detail.contains("redirect")),
        "unexpected error: {redirected:?}"
    );
    let paths = server
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect::<Vec<_>>();
    assert_eq!(paths, vec!["/covers/ok", "/covers/redirect-outside"]);
    assert!(
        !paths.iter().any(|path| path == "/covers/outside"),
        "the refused redirect target must never be requested: {paths:?}"
    );
}

/// 표지 요청도 사이트 출처와 정확히 같을 때만 쿠키를 보내고, 다른 출처로 가는
/// 리다이렉트 홉과 돌아오는 홉을 홉마다 다시 판단한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cover_fetch_sends_cookies_only_to_the_exact_site_origin_across_redirects() {
    let site_url: Arc<OnceLock<Url>> = Arc::new(OnceLock::new());
    let other_url: Arc<OnceLock<Url>> = Arc::new(OnceLock::new());
    let other = {
        let site_url = Arc::clone(&site_url);
        TestServer::start(move |request| match request.path.as_str() {
            "/covers/direct" => cover_reply(),
            "/covers/to-site" => HttpReply::redirect(
                site_url
                    .get()
                    .expect("site URL set")
                    .join("covers/on-site")
                    .unwrap()
                    .as_str(),
            ),
            _ => HttpReply::text(404, "missing"),
        })
        .await
    };
    let site = {
        let other_url = Arc::clone(&other_url);
        TestServer::start(move |request| match request.path.as_str() {
            "/verify" => {
                if request
                    .cookie()
                    .is_some_and(|cookie| cookie.contains("cf_clearance=good"))
                {
                    HttpReply::html("verified")
                } else {
                    HttpReply::text(403, "no").with_header("cf-mitigated", "challenge")
                }
            }
            "/covers/on-site" => cover_reply(),
            "/covers/to-other" => HttpReply::redirect(
                other_url
                    .get()
                    .expect("other URL set")
                    .join("covers/direct")
                    .unwrap()
                    .as_str(),
            ),
            _ => HttpReply::text(404, "missing"),
        })
        .await
    };
    site_url.set(site.origin.clone()).unwrap();
    other_url.set(other.origin.clone()).unwrap();

    let transport = ReqwestSiteTransport::new(site.origin()).expect("build transport");
    let candidate = session(&[("cf_clearance", "good")], WEBVIEW_UA);
    let verified = transport
        .verify_session(candidate, &site.url("/verify"))
        .await
        .expect("candidate verifies");
    transport
        .install_session(verified)
        .expect("verified session installs");

    let other_direct = transport
        .fetch_cover(SiteRequest::slide(other.url("/covers/direct")), 1024)
        .await
        .result
        .expect("other-origin cover");
    assert_eq!(other_direct.bytes, COVER_BYTES);

    let to_site = transport
        .fetch_cover(SiteRequest::slide(other.url("/covers/to-site")), 1024)
        .await
        .result
        .expect("other to site cover redirect");
    assert_eq!(to_site.final_url, site.url("/covers/on-site"));
    assert_eq!(to_site.bytes, COVER_BYTES);

    let to_other = transport
        .fetch_cover(SiteRequest::slide(site.url("/covers/to-other")), 1024)
        .await
        .result
        .expect("site to other cover redirect");
    assert_eq!(to_other.final_url, other.url("/covers/direct"));
    assert_eq!(to_other.bytes, COVER_BYTES);

    for request in site.requests() {
        let expected = request.path == "/verify"
            || request.path == "/covers/on-site"
            || request.path == "/covers/to-other";
        assert_eq!(
            request.cookie().is_some(),
            expected,
            "site cover hop {} cookie policy",
            request.path
        );
        if expected {
            assert!(request
                .cookie()
                .expect("site cookie")
                .contains("cf_clearance=good"));
        }
    }
    for request in other.requests() {
        assert_eq!(
            request.cookie(),
            None,
            "other-origin cover hop {} must never receive site cookies",
            request.path
        );
    }
    assert!(!other.requests().is_empty(), "other origin was visited");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cover_fetch_enforces_the_byte_limit_and_reports_unexpected_content() {
    let server = TestServer::start(|request| match request.path.as_str() {
        "/covers/small" => cover_reply(),
        "/covers/exact" => HttpReply::bytes(&COVER_BYTES[..16]),
        _ => HttpReply::text(404, "missing"),
    })
    .await;
    let transport = ReqwestSiteTransport::new(server.origin()).expect("build transport");

    let rejected = transport
        .fetch_cover(SiteRequest::slide(server.url("/covers/small")), 16)
        .await
        .result
        .expect_err("a body over the limit is rejected");
    assert!(
        matches!(&rejected, TransportError::UnexpectedContent(detail) if detail.contains("limit")),
        "unexpected error: {rejected:?}"
    );
    assert_eq!(server.requests_for("/covers/small").len(), 1);

    let allowed = transport
        .fetch_cover(SiteRequest::slide(server.url("/covers/small")), 64)
        .await
        .result
        .expect("a body within the limit succeeds");
    assert_eq!(allowed.bytes, COVER_BYTES);
    let exact = transport
        .fetch_cover(SiteRequest::slide(server.url("/covers/exact")), 16)
        .await
        .result
        .expect("a body exactly at the limit succeeds");
    assert_eq!(exact.bytes, &COVER_BYTES[..16]);
}

/// 표지 요청은 Slide와 같은 호스트라도 연결 재시도 예산을 다운로드와 나누지
/// 않는다(계약 10).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cover_and_download_requests_use_separate_connection_budgets() {
    let budget = Duration::from_millis(500);
    let attempt = Duration::from_millis(150);
    let interval = Duration::from_millis(40);
    let read_timeout = Duration::from_millis(100);

    // 표지를 먼저 시작하고 다운로드는 그 뒤에 시작한다. 다운로드가 표지의
    // 예산에 합류하면 약 300ms 만에 끝나고, 자기 예산을 쓰면 약 500ms 걸린다.
    let server = stalling_tcp_server().await;
    let transport = Arc::new(https_transport_with_read_timeout(
        server.port,
        read_timeout,
        budget,
        interval,
        attempt,
    ));
    let url = transport_url(server.port);
    let cover = tokio::spawn({
        let transport = Arc::clone(&transport);
        let url = url.clone();
        async move {
            transport
                .fetch_cover(SiteRequest::slide(url), 1024)
                .await
                .result
        }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let download_started = Instant::now();
    let download = tokio::time::timeout(
        Duration::from_secs(3),
        transport.fetch(SiteRequest::document(url.clone())),
    )
    .await
    .expect("download finishes within its own budget");
    let download_elapsed = download_started.elapsed();
    let cover = tokio::time::timeout(Duration::from_secs(3), cover)
        .await
        .expect("cover finishes")
        .expect("join cover");
    assert!(
        matches!(cover, Err(TransportError::ConnectionResetExhausted)),
        "cover must exhaust its own budget: {cover:?}"
    );
    assert!(
        matches!(
            download.result,
            Err(TransportError::ConnectionResetExhausted)
        ),
        "download must exhaust its own budget: {download:?}"
    );
    assert!(
        download_elapsed >= Duration::from_millis(400),
        "download must not inherit the cover request's earlier budget deadline: {download_elapsed:?}"
    );

    // 반대 순서: 다운로드가 먼저 예산을 쓰고 있어도 표지는 새 예산을 쓴다.
    let server = stalling_tcp_server().await;
    let transport = Arc::new(https_transport_with_read_timeout(
        server.port,
        read_timeout,
        budget,
        interval,
        attempt,
    ));
    let url = transport_url(server.port);
    let download = tokio::spawn({
        let transport = Arc::clone(&transport);
        let url = url.clone();
        async move { transport.fetch(SiteRequest::document(url)).await.result }
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let cover_started = Instant::now();
    let cover = tokio::time::timeout(
        Duration::from_secs(3),
        transport.fetch_cover(SiteRequest::slide(url.clone()), 1024),
    )
    .await
    .expect("cover finishes within its own budget");
    let cover_elapsed = cover_started.elapsed();
    let _ = tokio::time::timeout(Duration::from_secs(3), download)
        .await
        .expect("download finishes")
        .expect("join download");
    assert!(
        matches!(cover.result, Err(TransportError::ConnectionResetExhausted)),
        "cover must exhaust its own budget: {cover:?}"
    );
    assert!(
        cover_elapsed >= Duration::from_millis(400),
        "cover must not inherit the download request's earlier budget deadline: {cover_elapsed:?}"
    );
}
