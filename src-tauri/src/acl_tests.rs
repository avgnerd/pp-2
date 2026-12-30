//! 실제 빌드 시 생성되는 Tauri ACL로 인증 창의 앱 명령 차단을 검증한다.
//!
//! `tauri::test::get_ipc_response`는 `Webview::on_message`를 그대로 타서
//! `runtime_authority.resolve_access`를 호출한다. `tauri::generate_context!()`는
//! `build.rs`의 `AppManifest`와 `capabilities/default.json`으로 빌드 시 해석된
//! ACL을 `runtime_authority!(acl, resolved)`에 넣으므로, 이 테스트는 실제 앱과
//! 같은 ACL을 사용한다. 테스트용 가짜 헬퍼가 아니라 Tauri의 실제 거부 경로다.

use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use hentaipaw_engine::{
    ClearanceProvider, DownloaderEngine, EngineConfig, EngineError, EngineSnapshot, ErrorCode,
    FetchOutcome, JobStatus, Language, ListingCandidate, ListingKind, ListingPage,
    ReqwestSiteTransport, ResourceKind, SiteOrigin, SiteRequest, SiteResponse, SiteTransport,
    SubmissionResult, TransportError,
};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{get_ipc_response, mock_builder, MockRuntime, INVOKE_KEY};
use tauri::webview::InvokeRequest;
use tauri::{App, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::clearance::ClearanceCoordinator;
use crate::clearance_state::{ClearanceState, ClearanceStatus};
use crate::commands;
use crate::instance_lock::InstanceLock;

fn test_coordinator() -> Arc<ClearanceCoordinator> {
    let site_home: tauri::Url = "http://127.0.0.1:48777/".parse().expect("loopback URL");
    let site_origin = SiteOrigin::from_url(&site_home).expect("loopback origin");
    let transport = Arc::new(
        ReqwestSiteTransport::loopback_only(site_origin.clone()).expect("loopback transport"),
    );
    Arc::new(ClearanceCoordinator::new(
        site_home,
        site_origin,
        std::env::temp_dir().join("hentaipaw-acl-test-clearance"),
        transport,
    ))
}

/// 메인 창과 인증 창에 똑같이 보낼 앱 로컬 IPC 요청.
///
/// 요청 URL이 같으므로 두 창의 차이는 Tauri capability의 대상 창 레이블뿐이다.
/// 인증 창이 거부되는 이유가 "원격 출처라서"가 아니라 "capability가 없어서"임을
/// 드러낸다. (인증 창은 실제로는 외부 사이트로 이동한다.)
fn invoke_request(cmd: &str) -> InvokeRequest {
    InvokeRequest {
        cmd: cmd.into(),
        callback: CallbackFn(0),
        error: CallbackFn(1),
        url: "http://tauri.localhost".parse().expect("local app URL"),
        body: InvokeBody::default(),
        headers: Default::default(),
        invoke_key: INVOKE_KEY.to_string(),
    }
}

fn preview_request() -> InvokeRequest {
    let mut request = invoke_request("preview_output_path");
    request.body = InvokeBody::Json(serde_json::json!({
        "settings": {
            "downloadRoot": r"C:\Downloads\HentaiPaw Downloader",
            "metadataSidecars": true,
            "outputMode": "folder",
            "outputTemplate": "[{artist}] {title} ({id})"
        }
    }));
    request
}

#[test]
fn preview_output_path_is_allowed_from_main_and_rejected_from_the_clearance_window() {
    let (_app, main_window, clearance_window) = build_test_app();

    let response = get_ipc_response(&main_window, preview_request())
        .expect("the main window's capability allows the preview command");
    let preview: String = response.deserialize().expect("preview path string");
    assert!(
        preview.starts_with(r"C:\Downloads\HentaiPaw Downloader\"),
        "unexpected preview response: {preview}"
    );

    let error = get_ipc_response(&clearance_window, preview_request())
        .expect_err("the clearance window must not call the preview command");
    let message = error.to_string();
    assert!(
        message.contains("not allowed") || message.contains("ACL"),
        "expected an ACL rejection for preview_output_path, got: {message}"
    );
}

#[test]
fn app_commands_are_allowed_from_main_and_rejected_from_the_clearance_window() {
    let (app, main_window, clearance_window) = build_test_app();

    // 같은 요청을 메인 창에 보내면 실제 앱 명령이 상태를 돌려준다.
    let response = get_ipc_response(&main_window, invoke_request("get_clearance_status"))
        .expect("the main window's capability allows the app command");
    let status: ClearanceStatus = response.deserialize().expect("ClearanceStatus payload");
    assert_eq!(status, ClearanceStatus::initial());
    assert_eq!(status.state, ClearanceState::Idle);

    // 인증 창에는 capability가 없다. 앱 명령은 핸들러에 닿기 전에 Tauri ACL이 거부한다.
    for cmd in ["get_clearance_status", "open_clearance_window"] {
        let error = get_ipc_response(&clearance_window, invoke_request(cmd))
            .expect_err("the clearance window must not call app commands");
        let message = error.to_string();
        assert!(
            message.contains("not allowed") || message.contains("ACL"),
            "expected an ACL rejection for {cmd}, got: {message}"
        );
    }
    // 인증 창은 capability가 없으므로 메인 창의 상태는 그대로다.
    assert_eq!(
        app.state::<Arc<ClearanceCoordinator>>().status(),
        ClearanceStatus::initial()
    );
}

struct NoClearance;

#[async_trait]
impl ClearanceProvider for NoClearance {
    async fn challenge_received(self: Arc<Self>, _challenged_url: url::Url, _rejected: bool) {}
}

/// `{ jobId }`로 부르는 제어 명령이 메인 창에서는 핸들러까지 닿고 인증 창에서는
/// ACL에 막히는지 실제 엔진 상태로 확인한다.
#[test]
fn job_control_commands_are_allowed_from_main_and_rejected_from_the_clearance_window() {
    let (app, main_window, clearance_window, engine, temp) = build_engine_mock_app();

    for command in [
        "pause_job",
        "resume_job",
        "cancel_job",
        "retry_job",
        "start_over_job",
        "remove_job",
        "delete_job_files",
    ] {
        let request = || {
            let mut request = invoke_request(command);
            request.body = InvokeBody::Json(serde_json::json!({ "jobId": "missing-job" }));
            request
        };
        let response = get_ipc_response(&main_window, request())
            .unwrap_or_else(|error| panic!("the main window must allow {command}: {error}"));
        let snapshot: EngineSnapshot = response
            .deserialize()
            .unwrap_or_else(|error| panic!("{command} must return a snapshot: {error}"));
        assert_eq!(snapshot.revision, 0);
        assert!(snapshot.jobs.is_empty());

        let error = get_ipc_response(&clearance_window, request())
            .expect_err("the clearance window must not call app job control commands");
        let message = error.to_string();
        assert!(
            message.contains("not allowed") || message.contains("ACL"),
            "expected an ACL rejection for {command}, got: {message}"
        );
    }
    let mut force_request = invoke_request("force_redownload");
    force_request.body = InvokeBody::Json(serde_json::json!({ "articleIds": [] }));
    let response = get_ipc_response(&main_window, force_request)
        .expect("the main window may call force_redownload");
    let result: SubmissionResult = response
        .deserialize()
        .expect("force_redownload returns a SubmissionResult");
    assert!(result.added.is_empty());
    assert!(result.already_downloaded.is_empty());
    let mut force_request = invoke_request("force_redownload");
    force_request.body = InvokeBody::Json(serde_json::json!({ "articleIds": [] }));
    let error = get_ipc_response(&clearance_window, force_request)
        .expect_err("the clearance window must not call force_redownload");
    let message = error.to_string();
    assert!(
        message.contains("not allowed") || message.contains("ACL"),
        "expected an ACL rejection for force_redownload, got: {message}"
    );
    for command in ["clear_completed_jobs", "reset_completed_history"] {
        let response = get_ipc_response(&main_window, invoke_request(command))
            .unwrap_or_else(|error| panic!("the main window must allow {command}: {error}"));
        if command == "clear_completed_jobs" {
            let snapshot: EngineSnapshot = response
                .deserialize()
                .expect("clear_completed_jobs returns a snapshot");
            assert_eq!(snapshot.revision, 0);
            assert!(snapshot.jobs.is_empty());
        }
    }
    for command in ["clear_completed_jobs", "reset_completed_history"] {
        let error = get_ipc_response(&clearance_window, invoke_request(command))
            .expect_err("the clearance window must not call cleanup commands");
        let message = error.to_string();
        assert!(
            message.contains("not allowed") || message.contains("ACL"),
            "expected an ACL rejection for {command}, got: {message}"
        );
    }
    assert!(
        app.get_webview_window("main").is_some(),
        "main window is registered"
    );
    shutdown_engine_mock_app(app, engine, temp);
}

/// 결과물 열기 명령이 메인 창에서는 핸들러까지 닿아 없는 작업을 구조화 오류
/// (`output_missing`)로 거절하고, 인증 창에서는 ACL에 막히는지 확인한다.
///
/// 없는 작업이므로 `WindowsOutputOpener`는 실행되지 않아 탐색기나 다른 프로그램을
/// 띄우지 않는다.
#[test]
fn open_job_output_is_allowed_from_main_and_rejected_from_the_clearance_window() {
    let (app, main_window, clearance_window, engine, temp) = build_engine_mock_app();
    let request = || {
        let mut request = invoke_request("open_job_output");
        request.body = InvokeBody::Json(serde_json::json!({ "jobId": "missing-job" }));
        request
    };

    let error = get_ipc_response(&main_window, request())
        .expect_err("a missing job has no recorded output to open");
    let engine_error: EngineError = serde_json::from_value(error)
        .expect("open_job_output rejects with the serialized EngineError");
    assert_eq!(engine_error.code, ErrorCode::OutputMissing);
    assert_eq!(engine_error.path, None);

    let error = get_ipc_response(&clearance_window, request())
        .expect_err("the clearance window must not call open_job_output");
    let message = error.to_string();
    assert!(
        message.contains("not allowed") || message.contains("ACL"),
        "expected an ACL rejection for open_job_output, got: {message}"
    );

    shutdown_engine_mock_app(app, engine, temp);
}

const SHELL_COVER_BYTES: &[u8] = b"RIFF\x10\x00\x00\x00WEBPVP8 shell-cover-bytes";
const SHELL_SLIDE_BYTES: &[u8] = b"RIFF\x10\x00\x00\x00WEBPVP8 shell-slide-bytes";
const SHELL_COVER_URL: &str = "https://cdn.example.invalid/9000001/thumbnails/cover.webp";
const SHELL_LISTING_URL: &str = "https://hentaipaw.com/artists/100001?page=2";
const SHELL_LISTING_ARTICLE_1: u64 = 9_100_001;
const SHELL_LISTING_ARTICLE_2: u64 = 9_100_002;
const SHELL_LISTING_COVER_1: &str = "https://cdn.example.invalid/9100001/thumbnails/cover.webp";
const SHELL_LISTING_COVER_2: &str = "https://cdn.example.invalid/9100002/thumbnails/cover.webp";

/// 계약 6번 셸 시험용 Listing 문서. 카드 두 개(표지 `img`, 국기, 제목)와 쪽 이동을
/// 갖춘 실제 목록 구조다.
fn shell_listing_html() -> String {
    format!(
        concat!(
            "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">",
            "<title>Listing Shell Fixture</title></head><body class=\"dark\"><main class=\"my-5\">",
            "<div class=\"container\"><h1>Sample Artist</h1>",
            "<div class=\"grid grid-cols-2 gap-2\">",
            "<a class=\"group\" href=\"/articles/{first_id}\">",
            "<div class=\"relative\"><img class=\"h-full w-full object-cover\" alt=\"첫 번째 작품\" ",
            "src=\"{first_cover}\" loading=\"lazy\"/></div>",
            "<div class=\"flex gap-2\"><div class=\"w-fit\"><span class=\"fi fi-us\"></span></div>",
            "<div><div class=\"line-clamp-2\" title=\"첫 번째 작품\">첫 번째 작품</div></div></div></a>",
            "<a class=\"group\" href=\"/articles/{second_id}\">",
            "<div class=\"relative\"><img class=\"h-full w-full object-cover\" alt=\"두 번째 작품\" ",
            "src=\"{second_cover}\" loading=\"lazy\"/></div>",
            "<div class=\"flex gap-2\"><div class=\"w-fit\"><span class=\"fi fi-jp\"></span></div>",
            "<div><div class=\"line-clamp-2\" title=\"두 번째 작품\">두 번째 작품</div></div></div></a>",
            "</div>",
            "<nav role=\"navigation\" aria-label=\"pagination\"><ul><li>",
            "<a aria-current=\"page\" href=\"/artists/100001?page=2\">2</a>",
            "</li></ul></nav>",
            "</div></main></body></html>"
        ),
        first_id = SHELL_LISTING_ARTICLE_1,
        second_id = SHELL_LISTING_ARTICLE_2,
        first_cover = SHELL_LISTING_COVER_1,
        second_cover = SHELL_LISTING_COVER_2,
    )
}

struct ShellCoverTransport {
    article_html: String,
    viewer_html: String,
    listing_html: String,
    document_requests: Mutex<Vec<String>>,
    cover_requests: Mutex<Vec<String>>,
}

impl ShellCoverTransport {
    fn new(article_id: u64, slide_url: &str) -> Self {
        let article_html = format!(
            concat!(
                "<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"utf-8\">",
                "<title>Cover Shell Fixture</title></head><body><main><div id=\"article-details\">",
                "<div class=\"cover\"><a href=\"/viewer?articleId={id}&amp;page=1\">",
                "<img src=\"{cover}\" alt=\"Cover Shell Fixture\"></a></div>",
                "<h1>Cover Shell Fixture</h1><div id=\"article-tag-information\">",
                "<div><h3>Artists:</h3><a href=\"/artists/1\"><div>Shell Artist</div></a></div>",
                "<div><h3>Groups:</h3><p>N/A</p></div>",
                "<div><h3>Parodies:</h3><p>N/A</p></div>",
                "<div><h3>Characters:</h3><p>N/A</p></div>",
                "<div><h3>Tags:</h3><p>N/A</p></div>",
                "<div><h3>Language:</h3><a href=\"/languages/3\"><div>한국어</div></a></div>",
                "<div><h3>Category:</h3><a href=\"/categories/1\"><div>Hentai CG</div></a></div>",
                "</div></div></main></body></html>"
            ),
            id = article_id,
            cover = SHELL_COVER_URL,
        );
        let text = format!(
            "{{\"articleId\":\"{article_id}\",\"slides\":[{{\"src\":{}}}],\"startingPage\":0}}",
            serde_json::to_string(slide_url).expect("slide URL JSON")
        );
        let payload = format!("15:{text}\n");
        let script_payload = serde_json::to_string(&payload).expect("viewer payload JSON");
        let viewer_html = format!(
            concat!(
                "<!DOCTYPE html><html><head><meta charset=\"utf-8\">",
                "<title>Viewer - HentaiPaw</title></head><body><div id=\"viewer\"></div>",
                "<script>(self.__next_f=self.__next_f||[]).push([0]);",
                "self.__next_f.push([2,null])</script>",
                "<script>self.__next_f.push([1,{script_payload}])</script>",
                "</body></html>"
            ),
            script_payload = script_payload,
        );
        Self {
            article_html,
            viewer_html,
            listing_html: shell_listing_html(),
            document_requests: Mutex::new(Vec::new()),
            cover_requests: Mutex::new(Vec::new()),
        }
    }

    fn document_requests(&self) -> Vec<String> {
        self.document_requests
            .lock()
            .expect("document requests lock")
            .clone()
    }

    fn cover_requests(&self) -> Vec<String> {
        self.cover_requests
            .lock()
            .expect("cover requests lock")
            .clone()
    }
}

#[async_trait]
impl SiteTransport for ShellCoverTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        self.document_requests
            .lock()
            .expect("document requests lock")
            .push(request.url.to_string());
        let result = match request.kind {
            ResourceKind::Document if request.url.path().starts_with("/articles/") => {
                Ok(SiteResponse {
                    bytes: self.article_html.clone().into_bytes(),
                    final_url: request.url,
                })
            }
            ResourceKind::Document if request.url.path() == "/viewer" => Ok(SiteResponse {
                bytes: self.viewer_html.clone().into_bytes(),
                final_url: request.url,
            }),
            ResourceKind::Document if request.url.path() == "/artists/100001" => Ok(SiteResponse {
                bytes: self.listing_html.clone().into_bytes(),
                final_url: request.url,
            }),
            ResourceKind::Document => Err(TransportError::NotFound),
            ResourceKind::Slide => Ok(SiteResponse {
                bytes: SHELL_SLIDE_BYTES.to_vec(),
                final_url: request.url,
            }),
        };
        FetchOutcome {
            generation: 0,
            result,
        }
    }

    async fn fetch_cover(&self, request: SiteRequest, max_body_bytes: usize) -> FetchOutcome {
        self.cover_requests
            .lock()
            .expect("cover requests lock")
            .push(request.url.to_string());
        let result = if SHELL_COVER_BYTES.len() > max_body_bytes {
            Err(TransportError::UnexpectedContent(
                "shell cover exceeds the limit".to_string(),
            ))
        } else {
            Ok(SiteResponse {
                bytes: SHELL_COVER_BYTES.to_vec(),
                final_url: request.url,
            })
        };
        FetchOutcome {
            generation: 0,
            result,
        }
    }

    fn response_retry_delay(
        &self,
        _retry_index: usize,
        _error: &TransportError,
    ) -> Option<Duration> {
        None
    }

    fn session_generation(&self) -> u64 {
        0
    }

    fn session_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        tokio::sync::watch::channel(0).1
    }

    fn connection_probe_interval(&self) -> Duration {
        Duration::from_secs(1)
    }

    async fn probe(&self, _request: SiteRequest) -> bool {
        true
    }
}

fn build_shell_cover_app() -> (
    App<MockRuntime>,
    WebviewWindow<MockRuntime>,
    WebviewWindow<MockRuntime>,
    DownloaderEngine,
    Arc<ShellCoverTransport>,
    tempfile::TempDir,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_root = temp.path().join("data");
    std::fs::create_dir_all(&data_root).expect("create data root");
    let article_id = 9_000_001u64;
    let slide_url = "https://hentaipaw.com/cdn/9000001/1.webp";
    let transport = Arc::new(ShellCoverTransport::new(article_id, slide_url));
    let config = EngineConfig::new(
        "https://hentaipaw.com/".parse().expect("site URL"),
        temp.path().join("downloads"),
    )
    .expect("engine config");
    let lock = InstanceLock::acquire(&data_root).expect("acquire test instance lock");
    let engine = tauri::async_runtime::block_on(DownloaderEngine::open(
        config,
        data_root,
        transport.clone(),
        Arc::new(NoClearance),
    ))
    .expect("open test engine");
    let engine_for_shutdown = engine.clone();
    let app_state = commands::AppState {
        engine,
        _instance_lock: lock,
    };
    let (app, main_window, clearance_window) = build_mock_app(Some(app_state));
    (
        app,
        main_window,
        clearance_window,
        engine_for_shutdown,
        transport,
        temp,
    )
}

/// `get_cover`와 `get_stored_cover`는 메인 창에서만 허용되고, 인증 창에서는
/// Tauri ACL이 거부한다. 화면이 준 `coverUrl`·`path`를 무시하고 저장된 작업
/// 메타데이터의 표지만 읽거나 받는다(4번, 12번).
#[test]
fn cover_commands_are_main_only_and_use_stored_job_metadata() {
    let (app, main_window, clearance_window, engine, transport, temp) = build_shell_cover_app();
    let article_id = 9_000_001u64;
    let cover_request = || {
        let mut request = invoke_request("get_cover");
        request.body = InvokeBody::Json(serde_json::json!({ "articleId": article_id }));
        request
    };
    let stored_request = || {
        let mut request = invoke_request("get_stored_cover");
        request.body = InvokeBody::Json(serde_json::json!({ "articleId": article_id }));
        request
    };
    let error = get_ipc_response(&main_window, cover_request())
        .expect_err("an Article without metadata has no cover");
    let engine_error: EngineError =
        serde_json::from_value(error).expect("get_cover rejects with EngineError");
    assert_eq!(engine_error.code, ErrorCode::NotFound);
    let response = get_ipc_response(&main_window, stored_request())
        .expect("the main window may call get_stored_cover");
    let stored: Option<String> = response
        .deserialize()
        .expect("get_stored_cover returns string or null");
    assert!(stored.is_none());
    assert!(
        transport.cover_requests().is_empty(),
        "cover commands must not use the network without metadata"
    );

    let submitted = tauri::async_runtime::block_on(
        engine.submit_text("https://hentaipaw.com/articles/9000001"),
    )
    .expect("submit fixture Article");
    assert_eq!(submitted.added.len(), 1);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let snapshot = engine.snapshot();
        if snapshot
            .jobs
            .iter()
            .any(|job| job.status == JobStatus::Completed)
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "fixture Download Job did not finish: {snapshot:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let response = get_ipc_response(&main_window, stored_request())
        .expect("get_stored_cover is allowed from main");
    let before: Option<String> = response
        .deserialize()
        .expect("get_stored_cover returns string or null");
    assert!(
        before.is_none(),
        "nothing is stored before the first cover request"
    );
    assert!(
        transport.cover_requests().is_empty(),
        "get_stored_cover must not use the network"
    );

    let mut extra_fields_request = invoke_request("get_cover");
    extra_fields_request.body = InvokeBody::Json(serde_json::json!({
        "articleId": article_id,
        "coverUrl": "https://attacker.invalid/evil.webp",
        "path": "C:\\attacker\\evil.webp",
        "url": "https://attacker.invalid/other.webp"
    }));
    let response = get_ipc_response(&main_window, extra_fields_request)
        .expect("get_cover uses stored metadata and ignores extra fields");
    let data_url: String = response.deserialize().expect("data URL string");
    assert!(
        data_url.starts_with("data:image/webp;base64,"),
        "unexpected cover payload: {data_url}"
    );
    assert_eq!(
        transport.cover_requests(),
        vec![SHELL_COVER_URL.to_string()],
        "client-supplied URL and path must be ignored"
    );

    let response = get_ipc_response(&main_window, stored_request())
        .expect("get_stored_cover is allowed from main");
    let after: Option<String> = response
        .deserialize()
        .expect("get_stored_cover returns string or null");
    assert_eq!(after.as_deref(), Some(data_url.as_str()));

    let mut second_cover_request = invoke_request("get_cover");
    second_cover_request.body = InvokeBody::Json(serde_json::json!({ "articleId": article_id }));
    let response = get_ipc_response(&main_window, second_cover_request)
        .expect("get_cover reads the saved cover");
    let second: String = response.deserialize().expect("data URL string");
    assert_eq!(second, data_url);
    assert_eq!(
        transport.cover_requests().len(),
        1,
        "saved covers must not be fetched again"
    );

    for (command, request) in [
        ("get_cover", cover_request()),
        ("get_stored_cover", stored_request()),
    ] {
        let error = get_ipc_response(&clearance_window, request)
            .expect_err("the clearance window must not read covers");
        let message = error.to_string();
        assert!(
            message.contains("not allowed") || message.contains("ACL"),
            "expected an ACL rejection for {command}, got: {message}"
        );
    }
    shutdown_engine_mock_app(app, engine, temp);
}

/// 계약 6번: `load_listing`으로 읽은 **Listing** 문서의 카드 표지는 작업이 없는
/// 작품도 작품 번호만으로 `get_cover`·`get_stored_cover`에서 동작한다. 화면이
/// 보낸 표지 주소·경로는 무시하고 카드의 표지 주소로 받아 저장소에 저장하며,
/// #13이 인식하지 않는 주소나 다른 출처의 주소는 Listing 요청으로 받지 않는다.
#[test]
fn listing_covers_use_card_urls_for_articles_without_jobs() {
    let (app, main_window, _clearance_window, engine, transport, temp) = build_shell_cover_app();
    let load_request = |url: &str, request_id: &str| {
        let mut request = invoke_request("load_listing");
        request.body = InvokeBody::Json(serde_json::json!({
            "url": url,
            "requestId": request_id,
        }));
        request
    };
    let cover_request = |article_id: u64| {
        let mut request = invoke_request("get_cover");
        request.body = InvokeBody::Json(serde_json::json!({ "articleId": article_id }));
        request
    };
    let stored_request = |article_id: u64| {
        let mut request = invoke_request("get_stored_cover");
        request.body = InvokeBody::Json(serde_json::json!({ "articleId": article_id }));
        request
    };

    // Listing을 읽기 전에는 작업도 메타데이터도 없으므로 표지를 찾지 못한다.
    let error = get_ipc_response(&main_window, cover_request(SHELL_LISTING_ARTICLE_1))
        .expect_err("Listing을 읽기 전에는 작업 없는 작품의 표지를 찾지 못한다");
    let engine_error: EngineError =
        serde_json::from_value(error).expect("get_cover rejects with EngineError");
    assert_eq!(engine_error.code, ErrorCode::NotFound);
    let response = get_ipc_response(&main_window, stored_request(SHELL_LISTING_ARTICLE_1))
        .expect("get_stored_cover is allowed before the Listing is read");
    let stored: Option<String> = response
        .deserialize()
        .expect("get_stored_cover returns string or null");
    assert!(stored.is_none());
    assert!(transport.cover_requests().is_empty());
    assert!(transport.document_requests().is_empty());

    let response = get_ipc_response(&main_window, load_request(SHELL_LISTING_URL, "contract-6"))
        .expect("the main window may call load_listing with a Listing URL");
    let page: ListingPage = response.deserialize().expect("ListingPage payload");
    assert_eq!(page.kind, ListingKind::Artist);
    assert_eq!(page.url, SHELL_LISTING_URL);
    assert_eq!(
        page.candidates,
        vec![
            ListingCandidate {
                article_id: SHELL_LISTING_ARTICLE_1,
                title: "첫 번째 작품".to_string(),
                language: Language::Mapped {
                    name: "English".to_string(),
                    code: "en".to_string(),
                },
                completed: false,
                active: false,
            },
            ListingCandidate {
                article_id: SHELL_LISTING_ARTICLE_2,
                title: "두 번째 작품".to_string(),
                language: Language::Mapped {
                    name: "日本語".to_string(),
                    code: "ja".to_string(),
                },
                completed: false,
                active: false,
            },
        ]
    );
    assert_eq!(
        transport.document_requests(),
        vec![SHELL_LISTING_URL.to_string()],
        "Listing 주소의 쿼리를 그대로 보내야 한다"
    );
    assert!(
        transport.cover_requests().is_empty(),
        "Listing 문서를 읽는 것만으로 표지를 받지 않는다"
    );
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.revision, 0);
    assert!(snapshot.jobs.is_empty());

    // 비-Listing URL과 다른 출처는 거부하고 요청을 보내지 않는다.
    for url in [
        "https://hentaipaw.com/articles/9000001",
        "https://hentaipaw.com/viewer?articleId=9000001",
        "https://other.example.invalid/artists/100001?page=2",
    ] {
        let error = get_ipc_response(&main_window, load_request(url, "invalid-listing"))
            .expect_err("Listing URL이 아니면 load_listing이 거부해야 한다");
        let engine_error: EngineError =
            serde_json::from_value(error).expect("load_listing rejects with EngineError");
        assert_eq!(
            engine_error.code,
            ErrorCode::InternalError,
            "{engine_error:?}"
        );
        assert!(
            engine_error.message.contains("Listing URL"),
            "unexpected rejection: {}",
            engine_error.message
        );
    }
    assert_eq!(
        transport.document_requests(),
        vec![SHELL_LISTING_URL.to_string()],
        "거부한 주소로 문서를 요청하지 않는다"
    );

    // 작업 없는 Listing 작품도 작품 번호만으로 표지를 받는다. 화면이 보낸 여분
    // 필드(coverUrl·path·url)는 무시하고 카드의 표지 주소만 요청한다.
    let response = get_ipc_response(&main_window, stored_request(SHELL_LISTING_ARTICLE_1))
        .expect("get_stored_cover is allowed after the Listing is read");
    let stored: Option<String> = response
        .deserialize()
        .expect("get_stored_cover returns string or null");
    assert!(
        stored.is_none(),
        "저장된 표지가 없으면 Listing을 읽었어도 null이다"
    );
    assert!(
        transport.cover_requests().is_empty(),
        "get_stored_cover는 네트워크를 쓰지 않는다"
    );

    let mut extra_fields_request = invoke_request("get_cover");
    extra_fields_request.body = InvokeBody::Json(serde_json::json!({
        "articleId": SHELL_LISTING_ARTICLE_1,
        "coverUrl": "https://attacker.invalid/evil.webp",
        "path": "C:\\attacker\\evil.webp",
        "url": "https://attacker.invalid/other.webp"
    }));
    let response = get_ipc_response(&main_window, extra_fields_request)
        .expect("Listing에서 본 작품도 작품 번호만으로 표지를 받는다");
    let first_data_url: String = response.deserialize().expect("data URL string");
    assert!(
        first_data_url.starts_with("data:image/webp;base64,"),
        "unexpected cover payload: {first_data_url}"
    );
    assert_eq!(
        transport.cover_requests(),
        vec![SHELL_LISTING_COVER_1.to_string()],
        "카드의 표지 주소만 요청해야 한다"
    );
    let first_cover_file = temp
        .path()
        .join("data")
        .join("covers")
        .join(SHELL_LISTING_ARTICLE_1.to_string());
    assert_eq!(
        std::fs::read(&first_cover_file).expect("저장된 Listing 카드 표지 파일"),
        SHELL_COVER_BYTES,
        "표지는 카드의 표지 주소에서 받은 바이트로 저장소에 저장된다"
    );
    let response = get_ipc_response(&main_window, stored_request(SHELL_LISTING_ARTICLE_1))
        .expect("get_stored_cover is allowed after the cover was fetched");
    let stored: Option<String> = response
        .deserialize()
        .expect("get_stored_cover returns string or null");
    assert_eq!(stored.as_deref(), Some(first_data_url.as_str()));
    assert_eq!(
        transport.cover_requests().len(),
        1,
        "저장된 표지는 저장소에서 읽고 다시 받지 않는다"
    );

    // 두 번째 카드도 자기 카드의 표지 주소로 따로 저장된다.
    let response = get_ipc_response(&main_window, cover_request(SHELL_LISTING_ARTICLE_2))
        .expect("두 번째 Listing 카드도 작품 번호만으로 표지를 받는다");
    let second_data_url: String = response.deserialize().expect("data URL string");
    assert!(
        second_data_url.starts_with("data:image/webp;base64,"),
        "unexpected cover payload: {second_data_url}"
    );
    assert_eq!(
        transport.cover_requests(),
        vec![
            SHELL_LISTING_COVER_1.to_string(),
            SHELL_LISTING_COVER_2.to_string()
        ]
    );
    let second_cover_file = temp
        .path()
        .join("data")
        .join("covers")
        .join(SHELL_LISTING_ARTICLE_2.to_string());
    assert_eq!(
        std::fs::read(&second_cover_file).expect("저장된 두 번째 Listing 카드 표지 파일"),
        SHELL_COVER_BYTES
    );
    let response = get_ipc_response(&main_window, stored_request(SHELL_LISTING_ARTICLE_2))
        .expect("get_stored_cover is allowed for the second Listing card");
    let stored_second: Option<String> = response
        .deserialize()
        .expect("get_stored_cover returns string or null");
    assert_eq!(stored_second.as_deref(), Some(second_data_url.as_str()));

    // 표지 요청도 Download Job 상태와 완료 기록을 바꾸지 않는다.
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.revision, 0);
    assert!(snapshot.jobs.is_empty());
    assert!(tauri::async_runtime::block_on(engine.completed_history())
        .expect("completed history")
        .is_empty());

    shutdown_engine_mock_app(app, engine, temp);
}

/// 계약 17번: 인증 창은 이 티켓의 새 명령 세 개를 모두 Tauri ACL이 거부하고,
/// 핸들러에 닿지 않아 엔진 상태가 바뀌지 않는다. 메인 창에서는 세 명령이
/// 핸들러까지 닿는다.
#[test]
fn listing_commands_are_allowed_from_main_and_rejected_from_the_clearance_window() {
    let (app, main_window, clearance_window, engine, transport, temp) = build_shell_cover_app();
    let load_request = |url: &str, request_id: &str| {
        let mut request = invoke_request("load_listing");
        request.body = InvokeBody::Json(serde_json::json!({
            "url": url,
            "requestId": request_id,
        }));
        request
    };
    let cancel_request = |request_id: &str| {
        let mut request = invoke_request("cancel_listing");
        request.body = InvokeBody::Json(serde_json::json!({ "requestId": request_id }));
        request
    };
    let selection_request = |articles: serde_json::Value| {
        let mut request = invoke_request("add_listing_selection");
        request.body = InvokeBody::Json(serde_json::json!({ "articles": articles }));
        request
    };

    // 인증 창은 세 명령 모두 capability가 없어 핸들러에 닿기 전에 거부된다.
    for (command, request) in [
        (
            "load_listing",
            load_request(SHELL_LISTING_URL, "clearance-load"),
        ),
        ("cancel_listing", cancel_request("clearance-cancel")),
        (
            "add_listing_selection",
            selection_request(serde_json::json!([
                {"articleId": SHELL_LISTING_ARTICLE_1, "redownload": false}
            ])),
        ),
    ] {
        let error = get_ipc_response(&clearance_window, request)
            .expect_err("the clearance window must not call Listing commands");
        let message = error.to_string();
        assert!(
            message.contains("not allowed") || message.contains("ACL"),
            "expected an ACL rejection for {command}, got: {message}"
        );
    }
    assert!(
        transport.document_requests().is_empty(),
        "ACL에 막힌 Listing 요청은 문서를 가져오지 않는다"
    );
    assert!(transport.cover_requests().is_empty());
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.revision, 0);
    assert!(snapshot.jobs.is_empty());
    assert!(tauri::async_runtime::block_on(engine.completed_history())
        .expect("completed history")
        .is_empty());

    // 메인 창에서는 `load_listing`이 핸들러까지 닿아 ListingPage를 돌려준다.
    let response = get_ipc_response(&main_window, load_request(SHELL_LISTING_URL, "main-load"))
        .expect("the main window may call load_listing");
    let page: ListingPage = response.deserialize().expect("ListingPage payload");
    assert_eq!(page.kind, ListingKind::Artist);
    assert_eq!(page.url, SHELL_LISTING_URL);
    assert_eq!(page.candidates.len(), 2);
    assert_eq!(page.candidates[0].article_id, SHELL_LISTING_ARTICLE_1);
    assert_eq!(page.candidates[1].article_id, SHELL_LISTING_ARTICLE_2);
    assert_eq!(
        transport.document_requests(),
        vec![SHELL_LISTING_URL.to_string()]
    );

    // 없는 요청 취소는 no-op이며 성공 시 `null`을 돌려준다.
    let response = get_ipc_response(&main_window, cancel_request("missing-listing-request"))
        .expect("the main window may call cancel_listing for an unknown request");
    let cancelled: serde_json::Value = response
        .deserialize()
        .expect("cancel_listing returns JSON null on success");
    assert_eq!(
        cancelled,
        serde_json::json!(null),
        "cancel_listing 성공 결과는 null이어야 한다"
    );

    // 빈 선택은 핸들러까지 닿아 기존 SubmissionResult 계약을 돌려준다.
    let response = get_ipc_response(&main_window, selection_request(serde_json::json!([])))
        .expect("the main window may call add_listing_selection with an empty selection");
    let result: SubmissionResult = response
        .deserialize()
        .expect("add_listing_selection returns a SubmissionResult");
    assert!(result.added.is_empty());
    assert!(result.already_downloaded.is_empty());
    assert!(result.duplicates.is_empty());
    assert!(result.listings.is_empty());
    assert_eq!(result.snapshot.revision, 0);
    assert!(result.snapshot.jobs.is_empty());

    // 메인 창에서 Listing을 읽은 뒤에도 인증 창의 세 명령은 계속 ACL에 막히고,
    // 작업과 전송 기록은 그대로다.
    let snapshot_before = engine.snapshot();
    for (command, request) in [
        (
            "load_listing",
            load_request(SHELL_LISTING_URL, "clearance-after-main"),
        ),
        ("cancel_listing", cancel_request("main-load")),
        (
            "add_listing_selection",
            selection_request(serde_json::json!([
                {"articleId": SHELL_LISTING_ARTICLE_1, "redownload": false}
            ])),
        ),
    ] {
        let error = get_ipc_response(&clearance_window, request)
            .expect_err("the clearance window must not call Listing commands");
        let message = error.to_string();
        assert!(
            message.contains("not allowed") || message.contains("ACL"),
            "expected an ACL rejection for {command}, got: {message}"
        );
    }
    assert_eq!(
        transport.document_requests(),
        vec![SHELL_LISTING_URL.to_string()],
        "인증 창의 거부된 요청은 문서를 가져오지 않는다"
    );
    assert!(transport.cover_requests().is_empty());
    let snapshot_after = engine.snapshot();
    assert_eq!(snapshot_after.revision, snapshot_before.revision);
    assert!(snapshot_after.jobs.is_empty());
    assert!(tauri::async_runtime::block_on(engine.completed_history())
        .expect("completed history")
        .is_empty());

    shutdown_engine_mock_app(app, engine, temp);
}

#[test]
fn the_clearance_window_cannot_subscribe_to_events() {
    let (_app, main_window, clearance_window) = build_test_app();

    // JS의 `listen()`이 보내는 것과 같은 plugin:event|listen 요청.
    let listen_request = || {
        let mut request = invoke_request("plugin:event|listen");
        request.body = InvokeBody::Json(serde_json::json!({
            "event": "clearance-changed",
            "target": { "kind": "Any" },
            "handler": 0
        }));
        request
    };

    // main에는 core:event:allow-listen 권한이 있다.
    let allowed = get_ipc_response(&main_window, listen_request())
        .expect("the main window may subscribe to events");
    let _event_id: u32 = allowed.deserialize().expect("event id");

    // clearance는 이벤트 listen 권한이 없다. Tauri ACL이 plugin 명령을 거부한다.
    let error = get_ipc_response(&clearance_window, listen_request())
        .expect_err("the clearance window must not listen to Tauri events");
    let message = error.to_string();
    assert!(
        message.contains("not allowed") || message.contains("ACL"),
        "expected an ACL rejection for plugin:event|listen, got: {message}"
    );
}

fn build_test_app() -> (
    App<MockRuntime>,
    WebviewWindow<MockRuntime>,
    WebviewWindow<MockRuntime>,
) {
    build_mock_app(None)
}

/// 실제 엔진을 가진 mock 앱을 만든다. 돌려준 엔진 handle은 앱을 내린 뒤
/// [`shutdown_engine_mock_app`]에서 종료하는 데 쓴다.
fn build_engine_mock_app() -> (
    App<MockRuntime>,
    WebviewWindow<MockRuntime>,
    WebviewWindow<MockRuntime>,
    DownloaderEngine,
    tempfile::TempDir,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let data_root = temp.path().join("data");
    std::fs::create_dir_all(&data_root).expect("create data root");
    let site_home: tauri::Url = "http://127.0.0.1:48777/".parse().expect("loopback URL");
    let site_origin = SiteOrigin::from_url(&site_home).expect("loopback origin");
    let transport =
        Arc::new(ReqwestSiteTransport::loopback_only(site_origin).expect("loopback transport"));
    let config = EngineConfig::new(site_home, temp.path().join("downloads"))
        .expect("valid test engine config");
    let lock = InstanceLock::acquire(&data_root).expect("acquire test instance lock");
    let engine = tauri::async_runtime::block_on(DownloaderEngine::open(
        config,
        data_root,
        transport,
        Arc::new(NoClearance),
    ))
    .expect("open test engine");
    let engine_for_shutdown = engine.clone();
    let app_state = commands::AppState {
        engine,
        _instance_lock: lock,
    };
    let (app, main_window, clearance_window) = build_mock_app(Some(app_state));
    (
        app,
        main_window,
        clearance_window,
        engine_for_shutdown,
        temp,
    )
}

fn shutdown_engine_mock_app(
    app: App<MockRuntime>,
    engine: DownloaderEngine,
    temp: tempfile::TempDir,
) {
    drop(app);
    tauri::async_runtime::block_on(engine.shutdown());
    drop(engine);
    drop(temp);
}

fn build_mock_app(
    app_state: Option<commands::AppState>,
) -> (
    App<MockRuntime>,
    WebviewWindow<MockRuntime>,
    WebviewWindow<MockRuntime>,
) {
    let builder =
        mock_builder()
            .manage(test_coordinator())
            .invoke_handler(tauri::generate_handler![
                commands::get_clearance_status,
                commands::open_clearance_window,
                commands::preview_output_path,
                commands::pause_job,
                commands::resume_job,
                commands::cancel_job,
                commands::retry_job,
                commands::start_over_job,
                commands::force_redownload,
                commands::remove_job,
                commands::clear_completed_jobs,
                commands::reset_completed_history,
                commands::delete_job_files,
                commands::open_job_output,
                commands::get_cover,
                commands::get_stored_cover,
                commands::load_listing,
                commands::cancel_listing,
                commands::add_listing_selection
            ]);
    let builder = match app_state {
        Some(state) => builder.manage(state),
        None => builder,
    };
    let app = builder
        .build(tauri::generate_context!())
        .expect("mock app builds with the generated context and ACL");

    let main_window = WebviewWindowBuilder::new(&app, "main", WebviewUrl::App("index.html".into()))
        .build()
        .expect("main mock window");
    let clearance_window = WebviewWindowBuilder::new(
        &app,
        "clearance",
        WebviewUrl::External("http://127.0.0.1:48777/".parse().expect("site URL")),
    )
    .build()
    .expect("clearance mock window");
    assert!(
        app.get_webview_window("main").is_some(),
        "main window is registered"
    );
    assert!(
        app.get_webview_window("clearance").is_some(),
        "clearance window is registered"
    );
    (app, main_window, clearance_window)
}
