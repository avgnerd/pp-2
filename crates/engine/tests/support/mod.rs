use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::Read;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::State;
use axum::http::{header, Request, Response, StatusCode};
use axum::Router;
use futures_util::stream;
use hentaipaw_engine::{
    ClearanceProvider, ClearanceSession, DownloadJob, DownloaderEngine, EngineConfig, EngineError,
    EngineSnapshot, EngineUpdate, QueueHold, ReqwestSiteTransport, RetryPolicy, Settings,
    SiteOrigin, SiteTransport, SystemProxySettings, TrashBin, Url, VerifiedSession,
    WindowsTrashBin,
};
use tempfile::TempDir;
use time::OffsetDateTime;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, oneshot};

pub const VALID_WEBP: &[u8] = include_bytes!("../fixtures/images/slide.webp");
pub const VALID_JPEG: &[u8] = include_bytes!("../fixtures/images/slide.jpg");
pub const VALID_PNG: &[u8] = include_bytes!("../fixtures/images/slide.png");
pub const VALID_GIF: &[u8] = include_bytes!("../fixtures/images/slide.gif");
pub const VALID_AVIF: &[u8] = include_bytes!("../fixtures/images/slide.avif");

/// `.cbz` 만들기·검증을 관찰할 수 있을 만큼 큰, 그래도 유효한 이미지 서명을 가진
/// **Slide** 바이트. 압축하지 않으므로 크기가 그대로 ZIP에 들어간다.
pub const LARGE_SLIDE_BYTES: usize = 64 * 1024 * 1024;

pub fn large_webp(size: usize) -> Vec<u8> {
    assert!(size > VALID_WEBP.len());
    let mut bytes = Vec::with_capacity(size);
    bytes.extend_from_slice(VALID_WEBP);
    bytes.resize(size, 0x5a);
    bytes
}

/// 기존 시험 서버가 `5xx`와 시간 초과를 돌려줄 때 자동 재시도가 빨리 끝나게
/// 대기 시간을 줄인 정책이다. 연결 시도 제한도 2초로 줄여, 응답을 붙잡아 둔
/// 시험에서 같은 호스트의 다른 요청이 연결을 이어 만들 때 오래 기다리지 않게
/// 한다. `localhost`처럼 주소를 찾는 연결은 2초 안에 끝난다. 연결 예산과 읽기
/// 제한은 기본값을 그대로 쓴다.
pub fn fast_response_retry_policy() -> RetryPolicy {
    RetryPolicy {
        response_retry_initial_delay: Duration::from_millis(2),
        rate_limit_retry_initial_delay: Duration::from_millis(2),
        attempt_timeout: Duration::from_secs(2),
        ..RetryPolicy::default()
    }
}

pub fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[derive(Clone, Debug)]
pub struct TestArticle {
    pub id: u64,
    pub title: String,
    pub artists: Vec<(u32, String)>,
    pub groups: Vec<(u32, String)>,
    pub parodies: Vec<(u32, String)>,
    pub characters: Vec<(u32, String)>,
    pub tags: Vec<(u32, String)>,
    pub language: Option<String>,
    pub category: Option<(u32, String)>,
    /// Absolute URL, or empty to use a relative `/covers/{id}.webp` URL.
    pub cover_url: String,
    pub slide_urls: Vec<String>,
}

impl TestArticle {
    pub fn new(id: u64) -> Self {
        Self {
            id,
            title: format!("Sample Article {id}"),
            artists: vec![(44557, "sample artist".to_string())],
            groups: Vec::new(),
            parodies: Vec::new(),
            characters: Vec::new(),
            tags: vec![(165, "sample tag".to_string())],
            language: Some("中文".to_string()),
            category: Some((1, "Hentai CG".to_string())),
            cover_url: String::new(),
            slide_urls: Vec::new(),
        }
    }

    fn field(label: &str, route: &str, values: &[(u32, String)]) -> String {
        let body = if values.is_empty() {
            "<p class=\"py-1 text-sm text-neutral-300\">N/A</p>".to_string()
        } else {
            values
                .iter()
                .map(|(id, name)| {
                    format!(
                        "<a href=\"/{route}/{id}\"><div class=\"inline-flex items-center\">{}</div></a>",
                        escape_html(name)
                    )
                })
                .collect::<Vec<_>>()
                .join("")
        };
        format!(
            "<div class=\"flex flex-wrap gap-1\"><h3 class=\"mt-1 text-sm font-bold text-neutral-300\">{label}<!-- -->:</h3>{body}</div>"
        )
    }

    pub fn article_html(&self) -> String {
        let title = escape_html(&self.title);
        let cover = if self.cover_url.is_empty() {
            format!("/covers/{}.webp", self.id)
        } else {
            self.cover_url.clone()
        };
        let language = self
            .language
            .iter()
            .map(|name| (3, name.clone()))
            .collect::<Vec<_>>();
        let category = self.category.iter().cloned().collect::<Vec<_>>();
        let fields = [
            Self::field("Artists", "artists", &self.artists),
            Self::field("Groups", "groups", &self.groups),
            Self::field("Parodies", "parodies", &self.parodies),
            Self::field("Characters", "characters", &self.characters),
            Self::field("Tags", "tags", &self.tags),
            Self::field("Language", "languages", &language),
            Self::field("Category", "categories", &category),
        ]
        .join("");
        format!(
            concat!(
                "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">",
                "<title>{title} - HentaiPaw</title></head><body><main><div id=\"article-details\">",
                "<div class=\"container rounded-2xl bg-accent p-5\"><div class=\"flex flex-col gap-4 rounded-2xl bg-neutral-900 px-2 py-4 md:px-16 lg:flex-row\">",
                "<div class=\"flex h-[490px] w-full items-center justify-center overflow-hidden rounded-md lg:w-1/2\">",
                "<a class=\"group\" href=\"/viewer?articleId={id}&amp;page=1\"><img src=\"{cover}\" alt=\"{title}\" class=\"h-full w-full rounded-lg object-cover\"/></a></div>",
                "<div class=\"flex w-full flex-col lg:w-1/2\"><h1 class=\"text-wrap text-lg font-semibold md:text-2xl\">{title}</h1>",
                "<div id=\"article-tag-information\" class=\"mt-4\"><div class=\"flex flex-col gap-2\">{fields}</div></div>",
                "</div></div></div></div></main></body></html>"
            ),
            id = self.id,
            title = title,
            cover = escape_html(&cover),
            fields = fields,
        )
    }

    pub fn viewer_html(&self) -> String {
        viewer_html_for(self.id, &self.slide_urls)
    }
}

fn viewer_payload(article_id: u64, slide_urls: &[String]) -> String {
    let slides = slide_urls
        .iter()
        .map(|url| {
            format!(
                "{{\"src\":{}}}",
                serde_json::to_string(url).expect("JSON string")
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    let text =
        format!("{{\"articleId\":\"{article_id}\",\"slides\":[{slides}],\"startingPage\":0}}");
    // 실제 viewer 처럼 Article JSON 은 LF 로 끝나는 모델 행에 둔다.
    // T 행은 언제나 글자이므로 Article 을 그 안에 넣지 않는다.
    format!("15:{text}\n")
}

/// 주어진 모델 행을 담은 합성 Next.js Flight viewer 문서.
pub fn viewer_html_with_payload(payload: &str) -> String {
    let script_payload = serde_json::to_string(payload).expect("JSON string");
    format!(
        concat!(
            "<!DOCTYPE html><html><head><title>Viewer - HentaiPaw</title></head><body>",
            "<div id=\"viewer\"></div>",
            "<script>(self.__next_f=self.__next_f||[]).push([0]);self.__next_f.push([2,null])</script>",
            "<script>self.__next_f.push([1,{script_payload}])</script>",
            "</body></html>"
        ),
        script_payload = script_payload,
    )
}

pub fn viewer_html_for(article_id: u64, slide_urls: &[String]) -> String {
    viewer_html_with_payload(&viewer_payload(article_id, slide_urls))
}

/// 작품 문서와 viewer를 게시하고 Slide 응답을 모두 준비한 뒤, 만든 Slide 경로를
/// `article.slide_urls` 순서대로 돌려준다.
pub fn publish_article(site: &TestSite, article_id: u64, slide_count: u32) -> Vec<String> {
    let mut article = TestArticle::new(article_id);
    let mut paths = Vec::new();
    for number in 1..=slide_count {
        let path = format!("/cdn/{article_id}/{number}.webp");
        site.serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        article.slide_urls.push(site.url(&path));
        paths.push(path);
    }
    site.publish(&article);
    paths
}

/// 주어진 **Slide** 바이트로 Article과 viewer를 게시하고, 준비한 Slide 경로를
/// 순서대로 돌려준다.
pub fn publish_slides(site: &TestSite, article_id: u64, slides: &[&[u8]]) -> Vec<String> {
    let mut article = TestArticle::new(article_id);
    let mut paths = Vec::new();
    for (offset, bytes) in slides.iter().enumerate() {
        let path = format!("/cdn/{article_id}/{}.webp", offset + 1);
        site.serve(&path, TestResponse::bytes(bytes.to_vec()));
        article.slide_urls.push(site.url(&path));
        paths.push(path);
    }
    site.publish(&article);
    paths
}

pub fn article_url(site: &TestSite, article_id: u64) -> String {
    site.url(&format!("/articles/{article_id}"))
}

pub fn viewer_path(article_id: u64) -> String {
    format!("/viewer?articleId={article_id}&page=1")
}

#[derive(Clone)]
pub struct TestResponse {
    pub status: u16,
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// `Some`이면 본문을 이 개수만큼 나눠 보낸다.
    pub chunks: Option<usize>,
    /// 본문을 나눠 보낼 때 각 조각 전에 기다리는 시간.
    pub gap: Duration,
}

impl TestResponse {
    pub fn html(body: impl Into<String>) -> Self {
        Self {
            status: 200,
            content_type: "text/html; charset=utf-8".to_string(),
            headers: Vec::new(),
            body: body.into().into_bytes(),
            chunks: None,
            gap: Duration::ZERO,
        }
    }

    pub fn bytes(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            content_type: "application/octet-stream".to_string(),
            headers: Vec::new(),
            body: body.into(),
            chunks: None,
            gap: Duration::ZERO,
        }
    }

    pub fn status(status: u16) -> Self {
        Self {
            status,
            content_type: "text/plain; charset=utf-8".to_string(),
            headers: Vec::new(),
            body: Vec::new(),
            chunks: None,
            gap: Duration::ZERO,
        }
    }

    /// 본문을 `chunks`개로 나눠 각 조각을 보내기 전에 `gap`만큼 기다린다.
    /// 응답 헤더는 첫 조각보다 먼저 보낸다.
    pub fn chunks(mut self, chunks: usize, gap: Duration) -> Self {
        self.chunks = Some(chunks);
        self.gap = gap;
        self
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_string(), value.to_string()));
        self
    }

    /// Cloudflare 챌린지 응답: HTTP 403과 `cf-mitigated: challenge`.
    pub fn challenge() -> Self {
        Self {
            status: 403,
            content_type: "text/html; charset=utf-8".to_string(),
            headers: vec![("cf-mitigated".to_string(), "challenge".to_string())],
            body: b"<html><body>Just a moment...</body></html>".to_vec(),
            chunks: None,
            gap: Duration::ZERO,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordedRequest {
    pub method: String,
    pub path: String,
    pub host: String,
    pub cookie: Option<String>,
    pub user_agent: Option<String>,
    pub accept: Option<String>,
    pub accept_encoding: Option<String>,
    pub referer: Option<String>,
    /// 시험 서버가 이 요청을 받은 시각.
    pub arrived_at: OffsetDateTime,
}

impl RecordedRequest {
    /// `Cookie` 헤더에 `name=value` 쌍이 정확히 들어 있는지 확인한다.
    pub fn has_cookie(&self, name: &str, value: &str) -> bool {
        self.cookie.as_deref().is_some_and(|header| {
            header.split(';').any(|pair| {
                let Some((pair_name, pair_value)) = pair.trim().split_once('=') else {
                    return false;
                };
                pair_name.trim() == name && pair_value.trim() == value
            })
        })
    }
}

struct SiteState {
    routes: Mutex<HashMap<String, TestResponse>>,
    sequences: Mutex<HashMap<String, VecDeque<TestResponse>>>,
    requests: Mutex<Vec<RecordedRequest>>,
    path_challenges: Mutex<HashMap<String, usize>>,
    gates: Mutex<HashMap<String, oneshot::Receiver<()>>>,
    /// 설정되면 이 쿠키 쌍을 `Cookie` 헤더에 싣지 않은 요청은 모두 챌린지를 받는다.
    required_cookie: Mutex<Option<(String, String)>>,
    /// 서버가 요청을 받은 뒤 응답 본문을 다 보내거나 버릴 때까지 실행 중인 요청 수.
    active: AtomicUsize,
    max_active: AtomicUsize,
}

/// Release handle for one gated response. The sender stays with the test, so
/// releasing works whether the request arrived before or after `release()`.
pub struct ResponseGate {
    sender: oneshot::Sender<()>,
}

impl ResponseGate {
    pub fn release(self) {
        let _ = self.sender.send(());
    }
}

/// A real local HTTP/1.1 server backing the Seam 1 tests.
#[derive(Clone)]
pub struct TestSite {
    base: Url,
    state: Arc<SiteState>,
}

impl TestSite {
    pub async fn start() -> Self {
        let state = Arc::new(SiteState {
            routes: Mutex::new(HashMap::new()),
            sequences: Mutex::new(HashMap::new()),
            requests: Mutex::new(Vec::new()),
            path_challenges: Mutex::new(HashMap::new()),
            gates: Mutex::new(HashMap::new()),
            required_cookie: Mutex::new(None),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
        });
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local test server");
        let addr: SocketAddr = listener.local_addr().expect("test server address");
        let app = Router::new()
            .fallback(handle_request)
            .with_state(state.clone());
        tokio::spawn(async move {
            if let Err(error) = axum::serve(listener, app).await {
                eprintln!("local test server stopped: {error}");
            }
        });
        let base =
            Url::parse(&format!("http://127.0.0.1:{}/", addr.port())).expect("valid base URL");
        Self { base, state }
    }

    pub fn base_url(&self) -> &Url {
        &self.base
    }

    pub fn url(&self, path: &str) -> String {
        self.base.join(path).expect("valid path").to_string()
    }

    pub fn serve(&self, path: &str, response: TestResponse) {
        self.state
            .routes
            .lock()
            .expect("routes lock")
            .insert(path.to_string(), response);
    }

    pub fn serve_url(&self, url: &str, response: TestResponse) {
        let parsed = Url::parse(url).expect("valid absolute URL");
        let mut path = parsed.path().to_string();
        if let Some(query) = parsed.query() {
            path.push('?');
            path.push_str(query);
        }
        self.serve(&path, response);
    }

    /// 그 경로의 다음 요청부터 `responses`를 순서대로 돌려주고, 다 쓰면
    /// `serve`로 등록한 응답으로 돌아간다.
    pub fn serve_sequence(&self, path: &str, responses: Vec<TestResponse>) {
        self.state
            .sequences
            .lock()
            .expect("sequences lock")
            .insert(path.to_string(), VecDeque::from(responses));
    }

    pub fn serve_html(&self, path: &str, html: impl Into<String>) {
        self.serve(path, TestResponse::html(html));
    }

    /// Registers the Article document, viewer document, and nothing else.
    pub fn publish(&self, article: &TestArticle) {
        self.serve_html(&format!("/articles/{}", article.id), article.article_html());
        self.serve_html(
            &format!("/viewer?articleId={}&page=1", article.id),
            article.viewer_html(),
        );
    }

    /// Answers the next `count` requests for exactly `path` with a challenge response.
    pub fn challenge_path_next(&self, path: &str, count: usize) {
        self.state
            .path_challenges
            .lock()
            .expect("challenge lock")
            .insert(path.to_string(), count);
    }

    /// `name=value` 쿠키 쌍이 없는 요청에는 경로와 관계없이 챌린지로 답한다.
    ///
    /// 세션을 넣기 전에는 모든 요청이 challenged 상태이고, 세션을 넣은 뒤에는
    /// 다운로드용 요청이 쿠키를 실제로 싣는지 확인할 때 쓴다.
    pub fn challenge_unless_cookie(&self, name: &str, value: &str) {
        *self
            .state
            .required_cookie
            .lock()
            .expect("required cookie lock") = Some((name.to_string(), value.to_string()));
    }

    /// Holds the next response for `path` until the returned handle is
    /// released, so a test can observe progress before the next Slide
    /// completes. The receiver is taken by the handler, so the test must keep
    /// the returned handle instead of looking the gate up again.
    pub fn hold_response(&self, path: &str) -> ResponseGate {
        let (sender, receiver) = oneshot::channel();
        self.state
            .gates
            .lock()
            .expect("gates lock")
            .insert(path.to_string(), receiver);
        ResponseGate { sender }
    }

    pub fn requests(&self) -> Vec<RecordedRequest> {
        self.state.requests.lock().expect("requests lock").clone()
    }

    pub fn request_paths(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.path).collect()
    }

    /// 지금 서버가 처리 중인 요청 수(응답 본문을 다 보내거나 버릴 때까지).
    pub fn active_requests(&self) -> usize {
        self.state.active.load(Ordering::SeqCst)
    }

    /// 이 시험 서버가 동시에 처리한 요청 수의 최댓값.
    pub fn max_active_requests(&self) -> usize {
        self.state.max_active.load(Ordering::SeqCst)
    }
}

fn header_text(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned)
}

async fn handle_request(
    State(state): State<Arc<SiteState>>,
    request: Request<Body>,
) -> Response<Body> {
    let active = ActiveRequest::new(Arc::clone(&state));
    let method = request.method().as_str().to_string();
    let path = request
        .uri()
        .path_and_query()
        .map(|value| value.as_str().to_string())
        .unwrap_or_else(|| "/".to_string());
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let recorded = RecordedRequest {
        method,
        path: path.clone(),
        host,
        cookie: header_text(request.headers(), "cookie"),
        user_agent: header_text(request.headers(), "user-agent"),
        accept: header_text(request.headers(), "accept"),
        accept_encoding: header_text(request.headers(), "accept-encoding"),
        referer: header_text(request.headers(), "referer"),
        arrived_at: OffsetDateTime::now_utc(),
    };
    let missing_required_cookie = match state
        .required_cookie
        .lock()
        .expect("required cookie lock")
        .as_ref()
    {
        Some((name, value)) => !recorded.has_cookie(name, value),
        None => false,
    };
    state.requests.lock().expect("requests lock").push(recorded);

    let gate = state.gates.lock().expect("gates lock").remove(&path);
    if let Some(gate) = gate {
        let _ = gate.await;
    }

    let path_challenge = {
        let mut challenges = state.path_challenges.lock().expect("challenge lock");
        match challenges.get_mut(&path) {
            Some(remaining) if *remaining > 0 => {
                *remaining -= 1;
                true
            }
            _ => false,
        }
    };
    if path_challenge || missing_required_cookie {
        return build_response(TestResponse::challenge(), active);
    }

    let sequenced = state
        .sequences
        .lock()
        .expect("sequences lock")
        .get_mut(&path)
        .and_then(VecDeque::pop_front);
    let response = match sequenced {
        Some(response) => response,
        None => state
            .routes
            .lock()
            .expect("routes lock")
            .get(&path)
            .cloned()
            .unwrap_or_else(|| TestResponse::status(404)),
    };
    build_response(response, active)
}

/// 요청 하나가 응답 본문을 다 보내거나 버려질 때까지 서버의 활성 요청 수에 남는다.
struct ActiveRequest {
    state: Arc<SiteState>,
}

impl ActiveRequest {
    fn new(state: Arc<SiteState>) -> Self {
        let active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
        state.max_active.fetch_max(active, Ordering::SeqCst);
        Self { state }
    }
}

impl Drop for ActiveRequest {
    fn drop(&mut self) {
        self.state.active.fetch_sub(1, Ordering::SeqCst);
    }
}

fn build_response(response: TestResponse, active: ActiveRequest) -> Response<Body> {
    let mut builder = Response::builder()
        .status(StatusCode::from_u16(response.status).expect("valid status code"))
        .header(header::CONTENT_TYPE, response.content_type);
    for (name, value) in &response.headers {
        builder = builder.header(name, value);
    }
    let body = match response.chunks {
        None => Body::from(response.body),
        Some(chunks) => {
            let gap = response.gap;
            let chunk_size = response.body.len().div_ceil(chunks.max(1)).max(1);
            let parts = response
                .body
                .chunks(chunk_size)
                .map(<[u8]>::to_vec)
                .collect::<Vec<_>>();
            // 응답 헤더를 먼저 보낸 뒤 각 조각 전에 gap만큼 기다려 보낸다.
            // 활성 요청 표시는 본문 스트림이 끝나거나 버려질 때까지 함께 간다.
            Body::from_stream(stream::unfold(
                (parts.into_iter(), active),
                move |(mut parts, active)| async move {
                    let part = parts.next()?;
                    tokio::time::sleep(gap).await;
                    Some((Ok::<_, std::convert::Infallible>(part), (parts, active)))
                },
            ))
        }
    };
    builder.body(body).expect("valid test response")
}

/// 챌린지 알림만 기록하는 셸 대역. 세션 설치는 시험이 전송에 직접 한다.
pub struct TestClearanceProvider {
    calls: AtomicUsize,
    started: AtomicUsize,
    challenged_urls: Mutex<Vec<Url>>,
    rejecteds: Mutex<Vec<bool>>,
    challenge_gate: Mutex<Option<oneshot::Receiver<()>>>,
}

impl TestClearanceProvider {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            calls: AtomicUsize::new(0),
            started: AtomicUsize::new(0),
            challenged_urls: Mutex::new(Vec::new()),
            rejecteds: Mutex::new(Vec::new()),
            challenge_gate: Mutex::new(None),
        })
    }

    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// 다음 `challenge_received`가 호출 기록을 남기기 전에 기다릴 문을 연다.
    pub fn hold_next_challenge(&self) -> oneshot::Sender<()> {
        let (sender, receiver) = oneshot::channel();
        *self.challenge_gate.lock().expect("challenge gate lock") = Some(receiver);
        sender
    }

    pub fn started_calls(&self) -> usize {
        self.started.load(Ordering::SeqCst)
    }

    /// `challenge_received`가 호출 순서대로 받은 챌린지 URL.
    pub fn received_urls(&self) -> Vec<Url> {
        self.challenged_urls
            .lock()
            .expect("challenged URLs lock")
            .clone()
    }

    /// `challenge_received`가 호출 순서대로 받은 `rejected` 값.
    pub fn rejecteds(&self) -> Vec<bool> {
        self.rejecteds.lock().expect("rejecteds lock").clone()
    }
}

#[async_trait]
impl ClearanceProvider for TestClearanceProvider {
    async fn challenge_received(
        self: Arc<Self>,
        challenged_url: Url,
        rejected: bool,
        _route_generation: u64,
    ) {
        self.started.fetch_add(1, Ordering::SeqCst);
        let gate = self
            .challenge_gate
            .lock()
            .expect("challenge gate lock")
            .take();
        if let Some(gate) = gate {
            let _ = gate.await;
        }
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.challenged_urls
            .lock()
            .expect("challenged URLs lock")
            .push(challenged_url);
        self.rejecteds
            .lock()
            .expect("rejecteds lock")
            .push(rejected);
    }
}

pub struct EngineHarness {
    pub engine: DownloaderEngine,
    pub site: TestSite,
    pub clearance: Arc<TestClearanceProvider>,
    /// 실제 `ReqwestSiteTransport`. 세션 교체처럼 transport에 직접 해야 하는 검증에 쓴다.
    pub transport: Arc<ReqwestSiteTransport>,
    downloads: TempDir,
}

impl EngineHarness {
    pub async fn start() -> Self {
        let site = TestSite::start().await;
        Self::with_site(site).await
    }

    pub async fn with_site(site: TestSite) -> Self {
        let transport = Arc::new(
            ReqwestSiteTransport::with_policy(
                SiteOrigin::from_url(site.base_url()).expect("TestSite URL is an http origin"),
                Duration::from_secs(30),
                fast_response_retry_policy(),
            )
            .expect("build reqwest transport"),
        );
        Self::with_transport(site, transport).await
    }

    pub async fn start_loopback_override() -> Self {
        let site = TestSite::start().await;
        let transport = Arc::new(
            ReqwestSiteTransport::loopback_only(
                SiteOrigin::from_url(site.base_url()).expect("TestSite URL is an http origin"),
            )
            .expect("build loopback transport"),
        );
        Self::with_transport(site, transport).await
    }

    pub async fn start_with_read_timeout(read_timeout: Duration) -> Self {
        Self::start_with_policy(read_timeout, fast_response_retry_policy()).await
    }

    pub async fn start_with_policy(read_timeout: Duration, retry: RetryPolicy) -> Self {
        let site = TestSite::start().await;
        let transport = Arc::new(
            ReqwestSiteTransport::with_policy(
                SiteOrigin::from_url(site.base_url()).expect("TestSite URL is an http origin"),
                read_timeout,
                retry,
            )
            .expect("build reqwest transport"),
        );
        Self::with_transport(site, transport).await
    }

    async fn with_transport(site: TestSite, transport: Arc<ReqwestSiteTransport>) -> Self {
        Self::with_transport_and_base(
            site,
            None,
            transport,
            Arc::new(|| Ok(SystemProxySettings::default())),
        )
        .await
    }

    pub async fn with_site_base_and_proxy_reader(
        site: TestSite,
        base_url: Url,
        retry: RetryPolicy,
        system_proxy_reader: Arc<dyn Fn() -> Result<SystemProxySettings, String> + Send + Sync>,
    ) -> Self {
        let transport = Arc::new(
            ReqwestSiteTransport::with_policy(
                SiteOrigin::from_url(&base_url).expect("base URL is an http origin"),
                Duration::from_secs(30),
                retry,
            )
            .expect("build reqwest transport"),
        );
        Self::with_transport_and_base(site, Some(base_url), transport, system_proxy_reader).await
    }

    async fn with_transport_and_base(
        site: TestSite,
        base_url: Option<Url>,
        transport: Arc<ReqwestSiteTransport>,
        system_proxy_reader: Arc<dyn Fn() -> Result<SystemProxySettings, String> + Send + Sync>,
    ) -> Self {
        let downloads = tempfile::tempdir().expect("create temporary download root");
        let clearance = TestClearanceProvider::new();
        let base_url = base_url.unwrap_or_else(|| site.base_url().clone());
        let config = EngineConfig::new(base_url, downloads.path().join("downloads"))
            .expect("valid engine config");
        let data_root = downloads.path().join("data");
        let trash = Arc::new(WindowsTrashBin::new(data_root.clone()));
        let engine = DownloaderEngine::open_with_trash_and_proxy_reader(
            config,
            data_root,
            transport.clone(),
            clearance.clone(),
            trash,
            system_proxy_reader,
        )
        .await
        .expect("open durable test engine");
        Self {
            engine,
            site,
            clearance,
            transport,
            downloads,
        }
    }

    pub fn download_root(&self) -> PathBuf {
        self.downloads.path().join("downloads")
    }

    pub fn data_root(&self) -> PathBuf {
        self.downloads.path().join("data")
    }

    pub fn database_path(&self) -> PathBuf {
        hentaipaw_engine::database_path(&self.data_root())
    }

    /// 기존 시험이 `<articleId>` 폴더를 기대하므로 그 시험의 목적이 이름이
    /// 아닐 때만 `{id}` 템플릿을 저장한다.
    pub async fn use_id_template(&self) {
        self.engine
            .update_settings(Settings {
                download_root: self.download_root(),
                metadata_sidecars: true,
                output_template: "{id}".to_string(),
                output_mode: Default::default(),
                max_concurrent_jobs: 2,
                max_concurrent_slides_per_job: 4,
                max_concurrent_requests: 8,
                listing_batch_pages: 10,
                proxy: Default::default(),
            })
            .await
            .expect("save the test-only {id} output template");
    }
}

/// A test harness that can close an engine and reopen one on the same data root,
/// which is how persistence tests simulate an application restart.
pub struct DurableHarness {
    pub site: TestSite,
    pub data_root: PathBuf,
    pub default_download_root: PathBuf,
    clearance: Arc<TestClearanceProvider>,
    engine: Option<DownloaderEngine>,
    pending_output_template: Option<String>,
    trash: Option<Arc<dyn TrashBin>>,
    _temp: TempDir,
}

impl Drop for DurableHarness {
    fn drop(&mut self) {
        // Stop the engine before the temporary directory is removed: SQLite
        // files cannot be deleted on Windows while the connection is still open.
        self.engine = None;
    }
}

impl DurableHarness {
    pub async fn start() -> Self {
        Self::start_with_output_template(Some("{id}")).await
    }

    /// 엔진 기본 Settings(`[{artist}] {title} ({id})`)를 그대로 쓰는 시험.
    /// 기본값 시험, 마이그레이션 시험, 저장 폴더를 만들지 않는지 보는 시험에 쓴다.
    pub async fn start_pristine() -> Self {
        Self::start_with_output_template(None).await
    }

    async fn start_with_output_template(pending_output_template: Option<&str>) -> Self {
        let temp = tempfile::tempdir().expect("create durable test root");
        let data_root = temp.path().join("data");
        let default_download_root = temp.path().join("downloads");
        Self {
            site: TestSite::start().await,
            data_root,
            default_download_root,
            clearance: TestClearanceProvider::new(),
            pending_output_template: pending_output_template.map(str::to_string),
            trash: None,
            _temp: temp,
            engine: None,
        }
    }

    /// 이 하네스로 여는 엔진의 휴지통 경계를 바꾼다. 다음 `open`부터 적용된다.
    pub fn use_trash(&mut self, trash: Arc<dyn TrashBin>) {
        self.trash = Some(trash);
    }

    pub async fn open(&mut self) {
        self.open_with_default_download_root(self.default_download_root.clone())
            .await;
    }

    pub async fn open_with_default_download_root(&mut self, default_download_root: PathBuf) {
        assert!(self.engine.is_none(), "close the current engine first");
        let engine = self
            .open_engine(default_download_root)
            .await
            .expect("open durable engine");
        if let Some(template) = self.pending_output_template.take() {
            engine
                .update_settings(Settings {
                    download_root: self.default_download_root.clone(),
                    metadata_sidecars: true,
                    output_template: template,
                    output_mode: Default::default(),
                    max_concurrent_jobs: 2,
                    max_concurrent_slides_per_job: 4,
                    max_concurrent_requests: 8,
                    listing_batch_pages: 10,
                    proxy: Default::default(),
                })
                .await
                .expect("save the test-only output template on first open");
        }
        self.engine = Some(engine);
    }

    async fn open_engine(
        &self,
        default_download_root: PathBuf,
    ) -> Result<DownloaderEngine, EngineError> {
        let transport = Arc::new(
            ReqwestSiteTransport::with_policy(
                SiteOrigin::from_url(self.site.base_url()).expect("TestSite URL is an http origin"),
                Duration::from_secs(30),
                fast_response_retry_policy(),
            )
            .expect("build reqwest transport"),
        );
        let config = EngineConfig::new(self.site.base_url().clone(), default_download_root)
            .expect("valid engine config");
        let trash = self
            .trash
            .clone()
            .unwrap_or_else(|| Arc::new(WindowsTrashBin::new(self.data_root.clone())));
        DownloaderEngine::open_with_trash_and_proxy_reader(
            config,
            self.data_root.clone(),
            transport,
            self.clearance.clone(),
            trash,
            Arc::new(|| Ok(SystemProxySettings::default())),
        )
        .await
    }

    /// Try opening an engine on the same data root without replacing any
    /// currently open harness engine; used to assert a refused startup.
    pub async fn try_open(&self) -> Result<DownloaderEngine, EngineError> {
        self.open_engine(self.default_download_root.clone()).await
    }

    pub fn engine(&self) -> &DownloaderEngine {
        self.engine.as_ref().expect("engine is open")
    }

    pub async fn close(&mut self) {
        if let Some(engine) = self.engine.take() {
            engine.shutdown().await;
            drop(engine);
        }
    }

    pub async fn reopen(&mut self) {
        self.close().await;
        self.open().await;
    }

    pub fn database_path(&self) -> PathBuf {
        hentaipaw_engine::database_path(&self.data_root)
    }
}

pub async fn wait_for_terminal(engine: &DownloaderEngine, job_id: &str) -> DownloadJob {
    collect_states_until_terminal(engine, job_id).await.0
}

/// 시험 엔진을 연다. 시스템 프록시 리더는 비어 있어 개발자 PC의 Windows
/// 프록시 설정에 시험 결과가 좌우되지 않는다.
pub async fn open_test_engine(
    config: EngineConfig,
    data_root: impl Into<PathBuf>,
    transport: Arc<dyn SiteTransport>,
    clearance: Arc<dyn ClearanceProvider>,
) -> Result<DownloaderEngine, EngineError> {
    let data_root = data_root.into();
    let trash = Arc::new(WindowsTrashBin::new(data_root.clone()));
    DownloaderEngine::open_with_trash_and_proxy_reader(
        config,
        data_root,
        transport,
        clearance,
        trash,
        Arc::new(|| Ok(SystemProxySettings::default())),
    )
    .await
}

/// Submits text through the public intake and returns the one added Download
/// Job from the resulting snapshot.
///
/// Walking-skeleton tests use this to stay focused on the job lifecycle; intake
/// behavior itself is covered in `url_intake.rs`.
pub async fn submit_one_article(engine: &DownloaderEngine, input: &str) -> DownloadJob {
    let result = engine
        .submit_text(input)
        .await
        .unwrap_or_else(|error| panic!("submit_text({input:?}) failed: {error:?}"));
    assert_eq!(
        result.added.len(),
        1,
        "expected submit_text({input:?}) to add exactly one Article, got {:?}",
        result.added
    );
    let added = &result.added[0];
    result
        .snapshot
        .jobs
        .iter()
        .find(|job| job.id == added.job_id)
        .cloned()
        .unwrap_or_else(|| panic!("added job {} missing from its snapshot", added.job_id))
}

/// 현재 설정의 다른 값을 유지한 채 한 작업이 동시에 받을 **Slide** 수를 저장한다.
pub async fn save_slide_limit(engine: &DownloaderEngine, slides: u32) {
    let current = engine.settings();
    engine
        .update_settings(Settings {
            max_concurrent_slides_per_job: slides,
            ..current
        })
        .await
        .expect("save the per-job Slide limit");
}

/// 언젠가 일어나야 할 일을 기다리다 멈춘 경우를 잡는 제한이다.
/// 응답 시간이나 "기다리지 않음"을 확인하는 제한으로 쓰지 않는다.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(60);

/// `job_id`가 종료 상태에 이를 때까지 관찰한 모든 상태를 모은다.
///
/// 진행률만 바뀐 갱신도 `subscribe_updates()`로 받아 화면처럼 절댓값을 적용하므로,
/// Slide 수백 장을 받는 동안에도 마지막 갱신 뒤 60초 안에 다음 갱신이 와야 한다.
/// 진행이 멎으면 마지막 갱신 뒤 60초가 지나 실패한다.
pub async fn collect_states_until_terminal(
    engine: &DownloaderEngine,
    job_id: &str,
) -> (DownloadJob, Vec<(u64, DownloadJob)>) {
    collect_states_until_terminal_with(engine, job_id, |_| {}).await
}

/// Shared snapshot loop: every observed state for `job_id` is collected and passed
/// to `on_job`, then the loop returns once the job is terminal. Every wait for the
/// next engine update is bounded so a stalled Download Job still fails promptly.
pub async fn collect_states_until_terminal_with<F>(
    engine: &DownloaderEngine,
    job_id: &str,
    mut on_job: F,
) -> (DownloadJob, Vec<(u64, DownloadJob)>)
where
    F: FnMut(&DownloadJob),
{
    let (mut tracker, mut updates) = track_snapshots(engine);
    let mut seen = Vec::new();
    let mut recorded_revision = None;
    loop {
        if recorded_revision != Some(tracker.snapshot.revision) {
            recorded_revision = Some(tracker.snapshot.revision);
            if let Some(job) = tracker.snapshot.jobs.iter().find(|job| job.id == job_id) {
                seen.push((tracker.snapshot.revision, job.clone()));
                on_job(job);
                if job.status.is_terminal() {
                    // terminal 스냅샷은 worker의 마지막 데이터베이스 쓰기 안에서
                    // 발행된다. 호출자가 worker가 엔진 참조를 놓칠 때까지 기다릴 수
                    // 있도록 여기서는 바로 반환하고, 대기 메서드가 그 동기화를 맡는다.
                    return (job.clone(), seen);
                }
            }
        }
        let advanced = tokio::time::timeout(STALL_TIMEOUT, tracker.next(engine, &mut updates))
            .await
            .expect(
                "timed out waiting for engine progress or a state change while waiting for the Download Job",
            );
        assert!(
            advanced,
            "engine update channel closed before the Download Job finished"
        );
    }
}

pub fn list_dir_sorted(path: &std::path::Path) -> Vec<String> {
    let mut names = std::fs::read_dir(path)
        .expect("read download folder")
        .map(|entry| {
            entry
                .expect("directory entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect::<Vec<_>>();
    names.sort();
    names
}

/// 기본 이름 폴더에 같은 위치·이름으로 붙는 `.cbz` 경로.
pub fn naming_archive_path(base: &Path) -> PathBuf {
    let mut name = base.as_os_str().to_os_string();
    name.push(".cbz");
    PathBuf::from(name)
}

/// `.cbz`를 zip 크레이트로 읽어 (이름, 바이트) 목록을 순서대로 돌려준다.
pub fn read_archive(path: &Path) -> Vec<(String, Vec<u8>)> {
    let file =
        File::open(path).unwrap_or_else(|error| panic!("open archive {}: {error}", path.display()));
    let mut archive = zip::ZipArchive::new(file).expect("parse .cbz archive");
    let mut entries = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).expect("archive entry");
        let name = entry.name().expect("archive entry name").into_owned();
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).expect("read archive entry");
        entries.push((name, bytes));
    }
    entries
}

/// 모든 **Slide** 바이트와 Sidecar가 든 폴더인지 확인한다.
pub fn assert_folder_contents(folder: &Path, slides: &[&[u8]]) {
    let mut expected = (1..=slides.len())
        .map(|number| format!("{number:03}.webp"))
        .collect::<Vec<_>>();
    expected.extend(["ComicInfo.xml".to_string(), "info.json".to_string()]);
    assert_eq!(
        list_dir_sorted(folder),
        expected,
        "folder {} is not complete",
        folder.display()
    );
    for (offset, bytes) in slides.iter().enumerate() {
        assert_eq!(
            std::fs::read(folder.join(format!("{:03}.webp", offset + 1)))
                .expect("read folder Slide"),
            *bytes,
            "Slide {} bytes",
            offset + 1
        );
    }
}

/// 모든 **Slide** 바이트와 Sidecar가 순서대로 든 `.cbz`인지 확인한다.
pub fn assert_archive_contents(archive: &Path, slides: &[&[u8]]) {
    let entries = read_archive(archive);
    let mut expected_names = (1..=slides.len())
        .map(|number| format!("{number:03}.webp"))
        .collect::<Vec<_>>();
    expected_names.extend(["ComicInfo.xml".to_string(), "info.json".to_string()]);
    assert_eq!(
        entries
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        expected_names,
        "archive {} entries",
        archive.display()
    );
    for (offset, bytes) in slides.iter().enumerate() {
        assert_eq!(
            entries[offset].1,
            *bytes,
            "archive Slide {} bytes",
            offset + 1
        );
    }
}

/// DB나 작업 행이 아직 없을 수도 있는 관찰용 staging 경로 읽기.
pub fn try_staging_folder(database_path: &Path, job_id: &str) -> Option<PathBuf> {
    let connection = rusqlite::Connection::open_with_flags(
        database_path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    connection
        .query_row(
            "SELECT staging_folder FROM jobs WHERE id = ?1",
            [job_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten()
        .map(PathBuf::from)
}

/// SQLite에서 작업의 기록된 staging 폴더와 최종 경로를 읽는다.
///
/// 공개 인터페이스가 노출하지 않는 영속 사실(소유한 staging 경로, 이름
/// 바꾸기 직전에 기록한 최종 경로)을 계약 시험에서 확인할 때 쓴다.
pub fn stored_paths(database_path: &Path, job_id: &str) -> (Option<PathBuf>, Option<PathBuf>) {
    let connection = rusqlite::Connection::open(database_path).expect("open observation database");
    let (staging, final_folder) = connection
        .query_row(
            "SELECT staging_folder, final_folder FROM jobs WHERE id = ?1",
            [job_id],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                ))
            },
        )
        .unwrap_or_else(|error| panic!("read stored paths for {job_id}: {error}"));
    (staging.map(PathBuf::from), final_folder.map(PathBuf::from))
}

/// SQLite에 저장된 **Slide** 검증 사실 한 행.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSlideFact {
    pub index: u32,
    pub filename: String,
    pub url: String,
    pub byte_count: Option<u64>,
    pub crc32: Option<u32>,
}

/// 작업의 저장된 **Slide Sequence**와 검증 기록을 순서대로 읽는다.
pub fn slide_facts(database_path: &Path, job_id: &str) -> Vec<StoredSlideFact> {
    let connection = rusqlite::Connection::open(database_path).expect("open observation database");
    let mut statement = connection
        .prepare(
            "SELECT slide_index, filename, url, byte_count, crc32
             FROM job_slides WHERE job_id = ?1 ORDER BY slide_index",
        )
        .expect("prepare observation query");
    let rows = statement
        .query_map([job_id], |row| {
            Ok(StoredSlideFact {
                index: row.get::<_, i64>(0)? as u32,
                filename: row.get(1)?,
                url: row.get(2)?,
                byte_count: row.get::<_, Option<i64>>(3)?.map(|value| value as u64),
                crc32: row.get::<_, Option<i64>>(4)?.map(|value| value as u32),
            })
        })
        .expect("query stored Slides");
    rows.map(|row| row.expect("stored Slide row"))
        .collect::<Vec<_>>()
}

/// 기록된 staging 폴더 경로를 읽는다. 기록이 없으면 시험 실패다.
pub fn staging_folder(database_path: &Path, job_id: &str) -> PathBuf {
    stored_paths(database_path, job_id)
        .0
        .unwrap_or_else(|| panic!("Download Job {job_id} has no recorded staging folder"))
}

/// SQLite에 저장된 작업의 진행률을 `(completed, total)`로 읽는다.
pub fn stored_progress(database_path: &Path, job_id: &str) -> (u32, Option<u32>) {
    let connection = rusqlite::Connection::open(database_path).expect("open observation database");
    connection
        .query_row(
            "SELECT progress_completed, progress_total FROM jobs WHERE id = ?1",
            [job_id],
            |row| {
                Ok((
                    row.get::<_, i64>(0)? as u32,
                    row.get::<_, Option<i64>>(1)?.map(|value| value as u32),
                ))
            },
        )
        .unwrap_or_else(|error| panic!("read stored progress for {job_id}: {error}"))
}

/// 조건이 참이 될 때까지 5ms 간격으로 기다린다. 60초 안에 참이 되지 않으면 시험 실패다.
pub async fn wait_for_condition(label: &str, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    loop {
        if condition() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {label}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// 스냅샷을 받아 조건을 만족하는 첫 Download Job 상태를 60초까지 기다린다.
pub async fn wait_for_job<F>(
    engine: &DownloaderEngine,
    job_id: &str,
    mut predicate: F,
) -> DownloadJob
where
    F: FnMut(&DownloadJob) -> bool,
{
    let (mut tracker, mut updates) = track_snapshots(engine);
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    loop {
        if let Some(job) = tracker.snapshot.jobs.iter().find(|job| job.id == job_id) {
            if predicate(job) {
                return job.clone();
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for Download Job {job_id} to match"
        );
        let advanced = tokio::time::timeout(remaining, tracker.next(engine, &mut updates))
            .await
            .expect("timed out waiting for an engine update");
        assert!(
            advanced,
            "engine update channel closed before Download Job {job_id} matched"
        );
    }
}

/// 스냅샷의 대기열 보류가 조건을 만족할 때까지 60초까지 기다린다.
pub async fn wait_for_hold<F>(engine: &DownloaderEngine, mut predicate: F) -> EngineSnapshot
where
    F: FnMut(Option<QueueHold>) -> bool,
{
    let (mut tracker, mut updates) = track_snapshots(engine);
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    loop {
        if predicate(tracker.snapshot.hold) {
            return tracker.snapshot.clone();
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for hold; last hold was {:?}",
            tracker.snapshot.hold
        );
        let advanced = tokio::time::timeout(remaining, tracker.next(engine, &mut updates))
            .await
            .expect("timed out waiting for an engine update with the expected hold");
        assert!(
            advanced,
            "engine update channel closed before the expected hold arrived"
        );
    }
}

/// 엔진 갱신을 화면과 같은 규칙으로 적용해 최신 완전한 스냅샷을 유지한다.
///
/// 구독을 먼저 만들고 현재 스냅샷을 읽으므로, 그 사이에 발행된 갱신은
/// 수신 버퍼에 남아 있다가 오래된 것은 버려지고 새 것은 반영된다.
pub struct SnapshotTracker {
    pub snapshot: EngineSnapshot,
    /// `baseRevision`이 현재 revision보다 커서 `engine.snapshot()`으로 다시 맞춘 횟수.
    pub missed: usize,
}

/// [`SnapshotTracker`]와 갱신 구독을 함께 만든다.
pub fn track_snapshots(
    engine: &DownloaderEngine,
) -> (SnapshotTracker, broadcast::Receiver<EngineUpdate>) {
    let updates = engine.subscribe_updates();
    let snapshot = engine.snapshot();
    (
        SnapshotTracker {
            snapshot,
            missed: 0,
        },
        updates,
    )
}

impl SnapshotTracker {
    /// 갱신 하나를 화면 규칙으로 적용한다.
    ///
    /// - 전체 스냅샷은 더 새 revision일 때만 받는다.
    /// - 진행률 갱신은 `base_revision`이 현재 revision과 같을 때만 절댓값으로
    ///   적용한다. 이미 반영한 revision 이하면 버리고, `base_revision`이 더
    ///   크거나 맞지 않으면 놓친 것으로 보고 `reload`로 완전한 상태를 다시 읽는다.
    pub fn apply(&mut self, update: EngineUpdate, reload: impl FnOnce() -> EngineSnapshot) -> bool {
        match update {
            EngineUpdate::Snapshot(snapshot) => {
                if snapshot.revision > self.snapshot.revision {
                    self.snapshot = snapshot;
                    true
                } else {
                    false
                }
            }
            EngineUpdate::Progress(update) => {
                if update.revision <= self.snapshot.revision {
                    return false;
                }
                if update.base_revision != self.snapshot.revision {
                    self.missed += 1;
                    let snapshot = reload();
                    if snapshot.revision > self.snapshot.revision {
                        self.snapshot = snapshot;
                        true
                    } else {
                        false
                    }
                } else {
                    for entry in update.jobs {
                        if let Some(job) =
                            self.snapshot.jobs.iter_mut().find(|job| job.id == entry.id)
                        {
                            job.progress = entry.progress;
                        }
                    }
                    self.snapshot.revision = update.revision;
                    true
                }
            }
        }
    }

    /// 다음 갱신을 기다려 적용한다. 수신 버퍼가 밀렸으면 현재 스냅샷으로 다시
    /// 맞춘다. 채널이 닫혔으면 `false`다.
    pub async fn next(
        &mut self,
        engine: &DownloaderEngine,
        updates: &mut broadcast::Receiver<EngineUpdate>,
    ) -> bool {
        match updates.recv().await {
            Ok(update) => {
                self.apply(update, || engine.snapshot());
                true
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                self.missed += 1;
                let snapshot = engine.snapshot();
                if snapshot.revision > self.snapshot.revision {
                    self.snapshot = snapshot;
                }
                true
            }
            Err(broadcast::error::RecvError::Closed) => false,
        }
    }
}

/// 시험용 **Clearance Session**을 `verify_url`로 실제 확인한 뒤 전송에 설치한다.
///
/// 세션 세대가 올라가므로 엔진의 `Clearance required` 보류가 풀린다. 확인 요청
/// 자체가 시험 서버에 한 번 더 도착한다.
pub async fn install_verified_session(
    transport: &ReqwestSiteTransport,
    verify_url: &str,
    cookie_value: &str,
) -> Url {
    let verify_url = Url::parse(verify_url).expect("valid verify URL");
    let verified = verified_test_session(transport, verify_url.as_str(), cookie_value).await;
    transport
        .install_session(verified)
        .expect("the verified session installs on its transport");
    verify_url
}

/// 시험용 **Clearance Session**을 `verify_url`로 실제 확인해 설치할 수 있는 값으로
/// 돌려준다. 설치는 호출자가 [`ReqwestSiteTransport::install_session`]으로 한다.
pub async fn verified_test_session(
    transport: &ReqwestSiteTransport,
    verify_url: &str,
    cookie_value: &str,
) -> VerifiedSession {
    let verify_url = Url::parse(verify_url).expect("valid verify URL");
    let session = ClearanceSession::new(
        [("cf_clearance", cookie_value)],
        "Mozilla/5.0 (Windows NT 10.0) WebView2 Test UA",
    );
    transport
        .verify_session(session, &verify_url)
        .await
        .expect("the test session verifies against the test server")
}

/// 로컬 시험 서버가 그 경로에 대해 받은 요청 수.
pub fn request_count(site: &TestSite, path: &str) -> usize {
    site.request_paths()
        .iter()
        .filter(|requested| requested.as_str() == path)
        .count()
}

/// 로컬 시험 서버가 그 경로에 대해 받은 요청의 도착 시각.
pub fn request_arrivals(site: &TestSite, path: &str) -> Vec<OffsetDateTime> {
    site.requests()
        .into_iter()
        .filter(|request| request.path == path)
        .map(|request| request.arrived_at)
        .collect()
}

/// 스냅샷에서 지정한 **Download Job**을 찾는다.
pub fn snapshot_job<'a>(snapshot: &'a EngineSnapshot, job_id: &str) -> &'a DownloadJob {
    snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .unwrap_or_else(|| panic!("Download Job {job_id} is missing from the snapshot"))
}

/// 이 파일 핸들이 열려 있는 동안 폴더 이름 바꾸기를 막는다.
///
/// `FILE_SHARE_READ | FILE_SHARE_WRITE`만 허용하고 `FILE_SHARE_DELETE`를
/// 빼므로 읽기는 계속 되지만 삭제·이름 바꾸기는 Windows 공유 위반(오류 5)으로
/// 실패한다. 핸들을 떨어뜨리면 막힘이 풀린다.
pub fn open_handle_blocking_rename(path: &Path) -> File {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0x1 | 0x2)
            .open(path)
            .unwrap_or_else(|error| panic!("open blocking handle for {}: {error}", path.display()))
    }
    #[cfg(not(windows))]
    {
        File::open(path).unwrap_or_else(|error| panic!("open {}: {error}", path.display()))
    }
}

/// 이 파일 핸들이 열려 있는 동안 다른 열기와 읽기를 막는다.
///
/// 공유 모드를 0으로 두어 `File::open`과 `fs::read`가 Windows 공유 위반
/// (오류 32)으로 실패한다. 파일 속성 조회는 여전히 된다.
pub fn open_handle_denying_read(path: &Path) -> File {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path)
            .unwrap_or_else(|error| panic!("open exclusive handle for {}: {error}", path.display()))
    }
    #[cfg(not(windows))]
    {
        File::open(path).unwrap_or_else(|error| panic!("open {}: {error}", path.display()))
    }
}

/// 핸들을 닫을 때까지 Windows가 이 폴더를 삭제 대기 상태로 둔다.
///
/// 폴더를 `DELETE` 권한과 모든 공유 모드, `FILE_FLAG_BACKUP_SEMANTICS`로 열고
/// `FileDispositionInfo`로 삭제 표시한다. 핸들을 닫으면 삭제가 끝난다.
#[cfg(windows)]
pub fn open_delete_pending_folder(path: &Path) -> File {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;

    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FileDispositionInfo, SetFileInformationByHandle, DELETE,
        FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE, OPEN_EXISTING,
    };

    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: 경로 버퍼는 NUL로 끝나는 UTF-16이고 호출 동안 살아 있다.
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            DELETE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    assert!(
        handle != INVALID_HANDLE_VALUE,
        "open {} for delete: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: 핸들은 이 폴더를 열고 있고, 구조체는 호출 동안 살아 있다.
    let result = unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfo,
            &info as *const FILE_DISPOSITION_INFO as *const _,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if result == 0 {
        let error = std::io::Error::last_os_error();
        // SAFETY: 열린 핸들을 오류 경로에서 닫는다.
        drop(unsafe { File::from_raw_handle(handle as _) });
        panic!("mark {} for deletion: {error}", path.display());
    }
    // SAFETY: CreateFileW가 돌려준 유효한 핸들의 소유권을 File로 넘긴다.
    unsafe { File::from_raw_handle(handle as _) }
}

/// 관리자 권한 없이 디렉터리 junction을 만든다.
///
/// `mklink /J`는 Windows에서 관리자 권한 없이 동작한다. 만든 경로가 Rust의
/// `symlink_metadata().file_type().is_symlink()`로 연결 폴더로 보이는지도
/// 확인한다.
#[cfg(windows)]
pub fn create_directory_junction(link: &Path, target: &Path) {
    let status = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .expect("run mklink /J");
    assert!(
        status.success(),
        "mklink /J {} -> {} failed: {status}",
        link.display(),
        target.display()
    );
    assert!(
        std::fs::symlink_metadata(link)
            .unwrap_or_else(|error| panic!("inspect junction {}: {error}", link.display()))
            .file_type()
            .is_symlink(),
        "{} must be reported as a symlink or junction",
        link.display()
    );
}

#[cfg(not(windows))]
pub fn create_directory_junction(link: &Path, target: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap_or_else(|error| {
        panic!(
            "symlink {} -> {}: {error}",
            link.display(),
            target.display()
        )
    });
}

#[derive(Clone)]
enum RawBodyMode {
    StallHeaders,
    Stall,
    Truncate,
    Trickle {
        body: Vec<u8>,
        chunks: usize,
        gap: Duration,
    },
}

/// Minimal loopback HTTP server for body timing tests: either sends headers and
/// then stalls forever, or trickles a body in chunks slower than the read
/// timeout in total (but with each gap below it).
pub struct RawBodyServer {
    base: Url,
    accept_task: tokio::task::JoinHandle<()>,
    requests: Arc<AtomicUsize>,
}

impl RawBodyServer {
    /// 요청을 받은 뒤 응답 헤더를 보내지 않고 멈춘다.
    pub async fn stall_headers() -> Self {
        Self::start(RawBodyMode::StallHeaders).await
    }

    pub async fn stall() -> Self {
        Self::start(RawBodyMode::Stall).await
    }

    /// 응답 헤더의 길이보다 짧은 본문을 보내고 연결을 끊는다.
    pub async fn truncate() -> Self {
        Self::start(RawBodyMode::Truncate).await
    }

    pub async fn trickle(body: Vec<u8>, chunks: usize, gap: Duration) -> Self {
        Self::start(RawBodyMode::Trickle { body, chunks, gap }).await
    }

    async fn start(mode: RawBodyMode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind raw body test server");
        let addr: SocketAddr = listener.local_addr().expect("raw body server address");
        let requests = Arc::new(AtomicUsize::new(0));
        let accepted = Arc::clone(&requests);
        let accept_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let mode = mode.clone();
                let requests = Arc::clone(&accepted);
                tokio::spawn(async move {
                    serve_raw_connection(stream, mode, requests).await;
                });
            }
        });
        let base =
            Url::parse(&format!("http://127.0.0.1:{}/", addr.port())).expect("valid raw base URL");
        Self {
            base,
            accept_task,
            requests,
        }
    }

    pub fn url(&self, path: &str) -> String {
        self.base.join(path).expect("valid raw path").to_string()
    }

    /// 이 서버에 도착한 요청 수.
    pub fn requests(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

impl Drop for RawBodyServer {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

async fn serve_raw_connection(
    mut stream: tokio::net::TcpStream,
    mode: RawBodyMode,
    requests: Arc<AtomicUsize>,
) {
    let mut request = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(read) => {
                request.extend_from_slice(&buffer[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    requests.fetch_add(1, Ordering::SeqCst);

    match mode {
        RawBodyMode::StallHeaders => {
            let mut discarded = [0u8; 1];
            loop {
                match stream.read(&mut discarded).await {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                }
            }
        }
        RawBodyMode::Stall => {
            let headers =
                b"HTTP/1.1 200 OK\r\nContent-Type: image/webp\r\nContent-Length: 100\r\n\r\n";
            if stream.write_all(headers).await.is_err() {
                return;
            }
            let _ = stream.flush().await;
            let mut discarded = [0u8; 1];
            loop {
                match stream.read(&mut discarded).await {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                }
            }
        }
        RawBodyMode::Truncate => {
            let response = b"HTTP/1.1 200 OK\r\nContent-Type: image/webp\r\nContent-Length: 100\r\nConnection: close\r\n\r\nshort";
            let _ = stream.write_all(response).await;
            let _ = stream.flush().await;
            let _ = stream.shutdown().await;
        }
        RawBodyMode::Trickle { body, chunks, gap } => {
            let headers = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: image/webp\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            if stream.write_all(headers.as_bytes()).await.is_err() {
                return;
            }
            let chunk_size = body.len().div_ceil(chunks.max(1)).max(1);
            for chunk in body.chunks(chunk_size) {
                tokio::time::sleep(gap).await;
                if stream.write_all(chunk).await.is_err() {
                    return;
                }
                let _ = stream.flush().await;
            }
        }
    }
}

/// A local forwarding HTTP proxy that records each absolute request target and
/// forwards the request to its origin. Used to prove proxy policy without
/// mutating the process environment.
pub struct ProxyRecorder {
    url: Url,
    targets: Arc<Mutex<Vec<String>>>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl ProxyRecorder {
    pub async fn start() -> Self {
        let targets = Arc::new(Mutex::new(Vec::new()));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local proxy recorder");
        let addr: SocketAddr = listener.local_addr().expect("proxy recorder address");
        let recorded = Arc::clone(&targets);
        let accept_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let recorded = Arc::clone(&recorded);
                tokio::spawn(async move {
                    serve_proxy_connection(stream, recorded).await;
                });
            }
        });
        let url =
            Url::parse(&format!("http://127.0.0.1:{}/", addr.port())).expect("valid proxy URL");
        Self {
            url,
            targets,
            accept_task,
        }
    }

    pub fn url(&self) -> Url {
        self.url.clone()
    }

    pub fn request_targets(&self) -> Vec<String> {
        self.targets.lock().expect("proxy targets lock").clone()
    }
}

impl Drop for ProxyRecorder {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

async fn serve_proxy_connection(
    mut client: tokio::net::TcpStream,
    recorded: Arc<Mutex<Vec<String>>>,
) {
    let mut request = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        match client.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(read) => {
                request.extend_from_slice(&buffer[..read]);
                if request.windows(4).any(|window| window == b"\r\n\r\n") {
                    break;
                }
            }
        }
    }
    let head = String::from_utf8_lossy(&request);
    let mut request_line = head.lines().next().unwrap_or_default().split_whitespace();
    let method = request_line.next().unwrap_or_default().to_string();
    let target = request_line.next().unwrap_or_default().to_string();
    recorded
        .lock()
        .expect("proxy targets lock")
        .push(target.clone());

    let Ok(url) = Url::parse(&target) else {
        let _ = client
            .write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        return;
    };
    let Some(host) = url.host_str() else {
        return;
    };
    let port = url.port_or_known_default().unwrap_or(80);
    let Ok(mut upstream) = tokio::net::TcpStream::connect((host, port)).await else {
        let _ = client
            .write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        return;
    };
    let path = match url.query() {
        Some(query) => format!("{}?{query}", url.path()),
        None => url.path().to_string(),
    };
    let host_header = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let forwarded =
        format!("{method} {path} HTTP/1.1\r\nHost: {host_header}\r\nConnection: close\r\n\r\n");
    if upstream.write_all(forwarded.as_bytes()).await.is_err() {
        return;
    }
    let mut response = Vec::new();
    if upstream.read_to_end(&mut response).await.is_err() {
        return;
    }
    let _ = client.write_all(&response).await;
}

/// 시험용 HTTP 프록시의 동작. 프록시 주소는 실제로 열린 로컬 TCP 주소다.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TestHttpProxyConfig {
    /// `Some`이면 연결된 요청에 이 HTTP 상태를 응답하고 연결을 닫는다.
    pub reject_status: Option<u16>,
    /// 이 문자열이 요청 대상에 있으면 응답 헤더를 보내지 않고 연결을 붙잡는다.
    pub stall_headers_contains: Option<String>,
    /// 이 문자열이 요청 대상에 있으면 느린 본문을 보낸다.
    pub slow_body_contains: Option<String>,
}

/// 실제 로컬 HTTP 프록시. 일반 요청과 `CONNECT` 터널을 스트리밍으로 중계하고,
/// 시험이 요청을 붙잡거나 거절 상태를 돌려주도록 바꿀 수 있다.
pub struct TestHttpProxy {
    url: Url,
    targets: Arc<Mutex<Vec<String>>>,
    config: Arc<Mutex<TestHttpProxyConfig>>,
    relayed_bytes: Arc<AtomicUsize>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl TestHttpProxy {
    pub async fn start() -> Self {
        let targets = Arc::new(Mutex::new(Vec::new()));
        let config = Arc::new(Mutex::new(TestHttpProxyConfig::default()));
        let relayed_bytes = Arc::new(AtomicUsize::new(0));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local HTTP proxy");
        let addr: SocketAddr = listener.local_addr().expect("HTTP proxy address");
        let accept_targets = Arc::clone(&targets);
        let accept_config = Arc::clone(&config);
        let accept_relayed = Arc::clone(&relayed_bytes);
        let accept_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let targets = Arc::clone(&accept_targets);
                let config = Arc::clone(&accept_config);
                let relayed = Arc::clone(&accept_relayed);
                tokio::spawn(async move {
                    serve_test_http_proxy(stream, targets, config, relayed).await;
                });
            }
        });
        let url =
            Url::parse(&format!("http://127.0.0.1:{}/", addr.port())).expect("valid proxy URL");
        Self {
            url,
            targets,
            config,
            relayed_bytes,
            accept_task,
        }
    }

    pub fn address(&self) -> String {
        format!("127.0.0.1:{}", self.url.port().expect("proxy port"))
    }

    pub fn set_reject(&self, status: Option<u16>) {
        self.config.lock().expect("proxy config lock").reject_status = status;
    }

    pub fn set_stall_headers_contains(&self, needle: Option<&str>) {
        self.config
            .lock()
            .expect("proxy config lock")
            .stall_headers_contains = needle.map(str::to_string);
    }

    pub fn set_slow_body_contains(&self, needle: Option<&str>) {
        self.config
            .lock()
            .expect("proxy config lock")
            .slow_body_contains = needle.map(str::to_string);
    }

    pub fn request_targets(&self) -> Vec<String> {
        self.targets.lock().expect("proxy targets lock").clone()
    }

    pub fn relayed_bytes(&self) -> usize {
        self.relayed_bytes.load(Ordering::SeqCst)
    }
}

impl Drop for TestHttpProxy {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

/// 아무도 듣지 않는 로컬 주소. 연결 거부 프록시를 시험할 때 쓴다.
pub async fn closed_local_address() -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind temporary address");
    let addr = listener.local_addr().expect("temporary address");
    drop(listener);
    format!("127.0.0.1:{}", addr.port())
}

async fn read_http_head(stream: &mut tokio::net::TcpStream) -> Option<String> {
    let mut request = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        let read = stream.read(&mut buffer).await.ok()?;
        if read == 0 {
            return None;
        }
        request.extend_from_slice(&buffer[..read]);
        if request.windows(4).any(|window| window == b"\r\n\r\n") {
            return Some(String::from_utf8_lossy(&request).into_owned());
        }
        if request.len() > 64 * 1024 {
            return None;
        }
    }
}

async fn serve_test_http_proxy(
    mut client: tokio::net::TcpStream,
    targets: Arc<Mutex<Vec<String>>>,
    config: Arc<Mutex<TestHttpProxyConfig>>,
    relayed: Arc<AtomicUsize>,
) {
    let Some(head) = read_http_head(&mut client).await else {
        return;
    };
    let mut request_line = head.lines().next().unwrap_or_default().split_whitespace();
    let method = request_line.next().unwrap_or_default().to_string();
    let target = request_line.next().unwrap_or_default().to_string();
    targets
        .lock()
        .expect("proxy targets lock")
        .push(target.clone());
    let current = config.lock().expect("proxy config lock").clone();
    if let Some(status) = current.reject_status {
        let reason = match status {
            407 => "Proxy Authentication Required",
            403 => "Forbidden",
            _ => "Proxy Error",
        };
        let response =
            format!("HTTP/1.1 {status} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let _ = client.write_all(response.as_bytes()).await;
        return;
    }
    if method == "CONNECT" {
        let Ok(mut upstream) = tokio::net::TcpStream::connect(&target).await else {
            let _ = client
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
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
        return;
    }
    if current
        .stall_headers_contains
        .as_ref()
        .is_some_and(|needle| target.contains(needle))
    {
        let mut buffer = [0u8; 64];
        while matches!(client.read(&mut buffer).await, Ok(read) if read > 0) {}
        return;
    }
    if current
        .slow_body_contains
        .as_ref()
        .is_some_and(|needle| target.contains(needle))
    {
        let header = b"HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 1048576\r\nConnection: close\r\n\r\n";
        if client.write_all(header).await.is_err() {
            return;
        }
        relayed.fetch_add(header.len(), Ordering::SeqCst);
        let chunk = [0x5a_u8; 1024];
        for _ in 0..1024 {
            if client.write_all(&chunk).await.is_err() {
                return;
            }
            relayed.fetch_add(chunk.len(), Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        return;
    }
    let Ok(url) = Url::parse(&target) else {
        let _ = client
            .write_all(
                b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        return;
    };
    let Some(host) = url.host_str() else {
        return;
    };
    let port = url.port_or_known_default().unwrap_or(80);
    let Ok(mut upstream) = tokio::net::TcpStream::connect((host, port)).await else {
        let _ = client
            .write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
        return;
    };
    let mut path = url.path().to_string();
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    let version = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(2))
        .unwrap_or("HTTP/1.1");
    let mut forwarded = format!("{method} {path} {version}\r\n");
    for line in head.lines().skip(1) {
        if line.is_empty() {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("proxy-connection:") || lower.starts_with("connection:") {
            continue;
        }
        forwarded.push_str(line);
        forwarded.push_str("\r\n");
    }
    forwarded.push_str("Connection: close\r\n\r\n");
    if upstream.write_all(forwarded.as_bytes()).await.is_err() {
        return;
    }
    let mut buffer = [0u8; 8192];
    loop {
        match upstream.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(read) => {
                if client.write_all(&buffer[..read]).await.is_err() {
                    return;
                }
                relayed.fetch_add(read, Ordering::SeqCst);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SocksVersion {
    V4,
    V5,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SocksTarget {
    pub version: SocksVersion,
    pub domain: Option<String>,
    pub ip: Option<String>,
    pub port: u16,
}

/// 실제 로컬 SOCKS4/SOCKS5 프록시. SOCKS5에서 도메인으로 온 요청은 프록시가
/// 직접 풀고, SOCKS4 요청은 클라이언트가 이미 푼 IP로 온다.
pub struct TestSocksProxy {
    url: Url,
    targets: Arc<Mutex<Vec<SocksTarget>>>,
    reject: Arc<AtomicBool>,
    redirect: Arc<Mutex<Option<SocketAddr>>>,
    accept_task: tokio::task::JoinHandle<()>,
}

impl TestSocksProxy {
    pub async fn start(version: SocksVersion) -> Self {
        let targets = Arc::new(Mutex::new(Vec::new()));
        let reject = Arc::new(AtomicBool::new(false));
        let redirect = Arc::new(Mutex::new(None));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local SOCKS proxy");
        let addr: SocketAddr = listener.local_addr().expect("SOCKS proxy address");
        let accept_targets = Arc::clone(&targets);
        let accept_reject = Arc::clone(&reject);
        let accept_redirect = Arc::clone(&redirect);
        let accept_task = tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let targets = Arc::clone(&accept_targets);
                let reject = Arc::clone(&accept_reject);
                let redirect = Arc::clone(&accept_redirect);
                tokio::spawn(async move {
                    serve_test_socks_proxy(stream, version, targets, reject, redirect).await;
                });
            }
        });
        let scheme = match version {
            SocksVersion::V4 => "socks4",
            SocksVersion::V5 => "socks5h",
        };
        let url =
            Url::parse(&format!("{scheme}://127.0.0.1:{}/", addr.port())).expect("valid SOCKS URL");
        Self {
            url,
            targets,
            reject,
            redirect,
            accept_task,
        }
    }

    pub fn address(&self) -> String {
        format!("127.0.0.1:{}", self.url.port().expect("SOCKS proxy port"))
    }

    pub fn set_reject(&self, reject: bool) {
        self.reject.store(reject, Ordering::SeqCst);
    }

    pub fn redirect_to(&self, address: SocketAddr) {
        *self.redirect.lock().expect("SOCKS redirect lock") = Some(address);
    }

    pub fn targets(&self) -> Vec<SocksTarget> {
        self.targets.lock().expect("SOCKS targets lock").clone()
    }
}

impl Drop for TestSocksProxy {
    fn drop(&mut self) {
        self.accept_task.abort();
    }
}

async fn serve_test_socks_proxy(
    mut client: tokio::net::TcpStream,
    version: SocksVersion,
    targets: Arc<Mutex<Vec<SocksTarget>>>,
    reject: Arc<AtomicBool>,
    redirect: Arc<Mutex<Option<SocketAddr>>>,
) {
    match version {
        SocksVersion::V5 => {
            let mut greeting = [0u8; 2];
            if client.read_exact(&mut greeting).await.is_err() || greeting[0] != 5 {
                return;
            }
            let mut methods = vec![0u8; greeting[1] as usize];
            if client.read_exact(&mut methods).await.is_err() {
                return;
            }
            if client.write_all(&[5, 0]).await.is_err() {
                return;
            }
            let mut request = [0u8; 4];
            if client.read_exact(&mut request).await.is_err() || request[0] != 5 {
                return;
            }
            let (domain, ip, port) = match request[3] {
                1 => {
                    let mut octets = [0u8; 4];
                    let mut port = [0u8; 2];
                    if client.read_exact(&mut octets).await.is_err()
                        || client.read_exact(&mut port).await.is_err()
                    {
                        return;
                    }
                    (
                        None,
                        Some(std::net::Ipv4Addr::from(octets).to_string()),
                        u16::from_be_bytes(port),
                    )
                }
                3 => {
                    let mut length = [0u8; 1];
                    if client.read_exact(&mut length).await.is_err() {
                        return;
                    }
                    let mut name = vec![0u8; length[0] as usize];
                    let mut port = [0u8; 2];
                    if client.read_exact(&mut name).await.is_err()
                        || client.read_exact(&mut port).await.is_err()
                    {
                        return;
                    }
                    (
                        Some(String::from_utf8_lossy(&name).into_owned()),
                        None,
                        u16::from_be_bytes(port),
                    )
                }
                4 => {
                    let mut octets = [0u8; 16];
                    let mut port = [0u8; 2];
                    if client.read_exact(&mut octets).await.is_err()
                        || client.read_exact(&mut port).await.is_err()
                    {
                        return;
                    }
                    (
                        None,
                        Some(std::net::Ipv6Addr::from(octets).to_string()),
                        u16::from_be_bytes(port),
                    )
                }
                _ => return,
            };
            targets
                .lock()
                .expect("SOCKS targets lock")
                .push(SocksTarget {
                    version,
                    domain: domain.clone(),
                    ip: ip.clone(),
                    port,
                });
            if reject.load(Ordering::SeqCst) || request[1] != 1 {
                let _ = client.write_all(&[5, 2, 0, 1, 0, 0, 0, 0, 0, 0]).await;
                return;
            }
            let redirected = *redirect.lock().expect("SOCKS redirect lock");
            let resolved: Vec<SocketAddr> = if let Some(redirected) = redirected {
                vec![redirected]
            } else if let Some(ref domain) = domain {
                match tokio::net::lookup_host((domain.as_str(), port)).await {
                    Ok(addrs) => addrs.collect(),
                    Err(_) => Vec::new(),
                }
            } else if let Some(ip) = ip {
                ip.parse::<std::net::IpAddr>()
                    .ok()
                    .map(|ip| vec![SocketAddr::new(ip, port)])
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let mut upstream = None;
            for addr in resolved {
                if let Ok(stream) = tokio::net::TcpStream::connect(addr).await {
                    upstream = Some(stream);
                    break;
                }
            }
            let Some(mut upstream) = upstream else {
                let _ = client.write_all(&[5, 4, 0, 1, 0, 0, 0, 0, 0, 0]).await;
                return;
            };
            if client
                .write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0])
                .await
                .is_err()
            {
                return;
            }
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        }
        SocksVersion::V4 => {
            let mut header = [0u8; 8];
            if client.read_exact(&mut header).await.is_err() || header[0] != 4 {
                return;
            }
            let port = u16::from_be_bytes([header[2], header[3]]);
            let ip = std::net::Ipv4Addr::new(header[4], header[5], header[6], header[7]);
            let mut userid = Vec::new();
            loop {
                let mut byte = [0u8; 1];
                if client.read_exact(&mut byte).await.is_err() {
                    return;
                }
                if byte[0] == 0 {
                    break;
                }
                userid.push(byte[0]);
            }
            targets
                .lock()
                .expect("SOCKS targets lock")
                .push(SocksTarget {
                    version,
                    domain: None,
                    ip: Some(ip.to_string()),
                    port,
                });
            if reject.load(Ordering::SeqCst) || header[1] != 1 {
                let _ = client.write_all(&[0, 0x5b, 0, 0, 0, 0, 0, 0]).await;
                return;
            }
            let target = redirect
                .lock()
                .expect("SOCKS redirect lock")
                .unwrap_or_else(|| SocketAddr::new(std::net::IpAddr::V4(ip), port));
            let Ok(mut upstream) = tokio::net::TcpStream::connect(target).await else {
                let _ = client.write_all(&[0, 0x5b, 0, 0, 0, 0, 0, 0]).await;
                return;
            };
            if client
                .write_all(&[0, 0x5a, 0, 0, 0, 0, 0, 0])
                .await
                .is_err()
            {
                return;
            }
            let _ = tokio::io::copy_bidirectional(&mut client, &mut upstream).await;
        }
    }
}
