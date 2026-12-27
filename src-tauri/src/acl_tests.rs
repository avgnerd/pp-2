//! 실제 빌드 시 생성되는 Tauri ACL로 인증 창의 앱 명령 차단을 검증한다.
//!
//! `tauri::test::get_ipc_response`는 `Webview::on_message`를 그대로 타서
//! `runtime_authority.resolve_access`를 호출한다. `tauri::generate_context!()`는
//! `build.rs`의 `AppManifest`와 `capabilities/default.json`으로 빌드 시 해석된
//! ACL을 `runtime_authority!(acl, resolved)`에 넣으므로, 이 테스트는 실제 앱과
//! 같은 ACL을 사용한다. 테스트용 가짜 헬퍼가 아니라 Tauri의 실제 거부 경로다.

use std::sync::Arc;

use hentaipaw_engine::{ReqwestSiteTransport, SiteOrigin};
use tauri::ipc::{CallbackFn, InvokeBody};
use tauri::test::{get_ipc_response, mock_builder, MockRuntime, INVOKE_KEY};
use tauri::webview::InvokeRequest;
use tauri::{App, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::clearance::ClearanceCoordinator;
use crate::clearance_state::{ClearanceState, ClearanceStatus};
use crate::commands;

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
    let app = mock_builder()
        .manage(test_coordinator())
        .invoke_handler(tauri::generate_handler![
            commands::get_clearance_status,
            commands::open_clearance_window,
            commands::preview_output_path
        ])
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
