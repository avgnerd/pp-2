//! 실제 빌드 시 생성되는 Tauri ACL로 인증 창의 앱 명령 차단을 검증한다.
//!
//! `tauri::test::get_ipc_response`는 `Webview::on_message`를 그대로 타서
//! `runtime_authority.resolve_access`를 호출한다. `tauri::generate_context!()`는
//! `build.rs`의 `AppManifest`와 `capabilities/default.json`으로 빌드 시 해석된
//! ACL을 `runtime_authority!(acl, resolved)`에 넣으므로, 이 테스트는 실제 앱과
//! 같은 ACL을 사용한다. 테스트용 가짜 헬퍼가 아니라 Tauri의 실제 거부 경로다.

use std::sync::Arc;

use async_trait::async_trait;
use hentaipaw_engine::{
    ClearanceProvider, DownloaderEngine, EngineConfig, EngineError, EngineSnapshot, ErrorCode,
    ReqwestSiteTransport, SiteOrigin, SubmissionResult,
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
    assert_eq!(
        error.get("code").and_then(serde_json::Value::as_str),
        Some("output_missing"),
        "{error}"
    );
    let engine_error: EngineError = serde_json::from_value(error.clone())
        .expect("open_job_output rejects with the serialized EngineError");
    assert_eq!(engine_error.code, ErrorCode::OutputMissing, "{error}");
    assert_eq!(engine_error.path, None, "{error}");
    let message = error.to_string();
    assert!(
        !message.contains("not allowed") && !message.contains("ACL"),
        "the main window must reach the open_job_output handler, not an ACL rejection: {message}"
    );

    let error = get_ipc_response(&clearance_window, request())
        .expect_err("the clearance window must not call open_job_output");
    let message = error.to_string();
    assert!(
        message.contains("not allowed") || message.contains("ACL"),
        "expected an ACL rejection for open_job_output, got: {message}"
    );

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
                commands::open_job_output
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
