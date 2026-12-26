//! 메인 창·인증 창의 공통 창 기하, 로컬 E2E용 CDP 훅, 메인 창 종료 처리.
//!
//! 인증 창 자체의 빌더와 이벤트 처리는 `clearance` 모듈에 둔다. 이 모듈은 두 창이
//! 같이 쓰는 순수 계산(배치·E2E 인자)과 메인 창의 생성·종료만 맡는다.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{
    App, AppHandle, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};

pub const MAIN_WINDOW_LABEL: &str = "main";
pub const MAIN_WINDOW_TITLE: &str = "HentaiPaw Downloader";

/// 인증 창의 Tauri 레이블. capability는 `main`만 대상으로 하므로 이 레이블에는
/// Tauri 권한이 하나도 없다.
pub const CLEARANCE_WINDOW_LABEL: &str = "clearance";
pub const CLEARANCE_WINDOW_TITLE: &str = "보안 인증 · HentaiPaw Downloader";
/// 인증 창의 기본 크기(DIP, 논리 px).
pub const CLEARANCE_WINDOW_WIDTH: f64 = 560.0;
pub const CLEARANCE_WINDOW_HEIGHT: f64 = 600.0;
/// 인증 창의 최소 크기(DIP, 논리 px).
pub const CLEARANCE_WINDOW_MIN_WIDTH: f64 = 420.0;
pub const CLEARANCE_WINDOW_MIN_HEIGHT: f64 = 480.0;

/// 로컬 창 E2E 드라이버가 붙을 CDP 포트 환경변수. `HENTAIPAW_SITE_BASE_URL`
/// loopback 설정이 활성일 때만 읽는다.
pub const E2E_CDP_PORT_MAIN_ENV: &str = "HENTAIPAW_E2E_CDP_PORT_MAIN";
pub const E2E_CDP_PORT_CLEARANCE_ENV: &str = "HENTAIPAW_E2E_CDP_PORT_CLEARANCE";

/// wry 0.58.2가 `additional_browser_args`를 지정하지 않았을 때 넘기는 기본 인자.
///
/// `additional_browser_args`를 한 번이라도 지정하면 wry는 이 기본값을 대체하므로,
/// CDP 인자를 붙일 때도 이 값을 그대로 앞에 둬야 한다.
const WRY_DEFAULT_BROWSER_ARGS: &str =
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

/// 메인 창을 Rust로 만든다. WebView2 user-data 디렉터리는 `<data_root>\ui`다.
///
/// `browser_args`는 loopback 로컬 E2E에서만 채워진다(아래 E2E 훅 참고).
pub fn build_main_window(
    app: &App,
    webview_data_dir: &Path,
    browser_args: Option<&str>,
) -> tauri::Result<()> {
    let mut builder =
        WebviewWindowBuilder::new(app, MAIN_WINDOW_LABEL, WebviewUrl::App("index.html".into()))
            .title(MAIN_WINDOW_TITLE)
            .inner_size(860.0, 620.0)
            .min_inner_size(560.0, 440.0)
            .center()
            .data_directory(webview_data_dir.to_path_buf())
            // The Rust equivalent of `dragDropEnabled: false`: Tauri's window
            // config maps that flag to this same builder method. On Windows wry
            // otherwise registers an OLE drop target for the HWND and consumes
            // external browser drags, so HTML5 drop events never reach the page.
            // With Tauri's handler disabled, Chrome/Edge link and text drops arrive
            // as normal HTML5 drop events for the frontend to handle. (The separate
            // `WindowBuilder::drag_and_drop` setting is not this flag.)
            .disable_drag_drop_handler();
    if let Some(browser_args) = browser_args {
        builder = builder.additional_browser_args(browser_args);
    }
    let window = builder.build()?;

    // 메인 창이 닫히거나 파괴되면 인증 창이 남아 있어도 앱 전체를 끝낸다.
    let app_handle = window.app_handle().clone();
    let exiting = AtomicBool::new(false);
    window.on_window_event(move |event| {
        if main_window_event_exits(event) {
            exit_application(&app_handle, &exiting);
        }
    });
    Ok(())
}

/// 메인 창의 CloseRequested와 Destroyed만 앱 종료를 요청한다. 크기·위치·초점
/// 변화 같은 다른 이벤트는 무시한다.
fn main_window_event_exits(event: &WindowEvent) -> bool {
    matches!(
        event,
        WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed
    )
}

/// 인증 창이 열려 있어도 프로세스를 끝낸다.
///
/// `destroy()`와 `app.exit()`는 모두 이벤트 루프 프록시에 메시지를 보내므로 메인
/// 스레드의 창 이벤트 핸들러 안에서 호출해도 안전하다. 메인 창의 종료 요청과
/// 뒤이은 Destroyed가 겹쳐도 `exiting`으로 한 번만 처리한다.
fn exit_application(app: &AppHandle, exiting: &AtomicBool) {
    if exiting.swap(true, Ordering::SeqCst) {
        return;
    }
    if let Some(clearance_window) = app.get_webview_window(CLEARANCE_WINDOW_LABEL) {
        if let Err(error) = clearance_window.destroy() {
            eprintln!("HentaiPaw Downloader: could not destroy the clearance window: {error}");
        }
    }
    // `AppHandle::exit`은 RunEvent::ExitRequested/Exit를 거쳐 이벤트 루프를 끝낸다.
    // 다른 창이 남아 있어도 프로세스가 종료된다.
    app.exit(0);
}

/// 로컬 창 E2E용 CDP 인자를 만든다.
///
/// `HENTAIPAW_SITE_BASE_URL`이 loopback일 때(`loopback_only`)만 동작한다. 프로덕션
/// 실행에서는 호출자가 `None`을 넘기고 환경변수도 읽지 않으므로 DevTools 포트가
/// 열리지 않는다. wry는 `additional_browser_args`가 있으면 기본 인자를 대체하므로,
/// 기본 인자 세 개를 그대로 포함한 뒤 CDP 인자를 덧붙인다. 메인 창과 인증 창은
/// WebView2 데이터 폴더가 달라 별도 브라우저 프로세스이므로 포트가 각각 필요하다.
pub fn e2e_browser_args(loopback_only: bool, raw_port: Option<&str>) -> Option<String> {
    if !loopback_only {
        return None;
    }
    let port = parse_cdp_port(raw_port?)?;
    Some(format!(
        "{WRY_DEFAULT_BROWSER_ARGS} --remote-debugging-port={port} --remote-allow-origins=*"
    ))
}

/// 환경변수에서 CDP 인자를 읽는다. loopback이 아니면 환경변수를 아예 읽지 않는다.
pub fn e2e_browser_args_from_env(loopback_only: bool, env_name: &str) -> Option<String> {
    if !loopback_only {
        return None;
    }
    let raw = std::env::var(env_name).ok();
    let args = e2e_browser_args(loopback_only, raw.as_deref());
    if args.is_none() && raw.is_some_and(|value| !value.trim().is_empty()) {
        eprintln!(
            "HentaiPaw Downloader: ignoring {env_name}; expected an integer port in 1..=65535"
        );
    }
    args
}

fn parse_cdp_port(raw: &str) -> Option<u16> {
    let port: u16 = raw.trim().parse().ok()?;
    (port != 0).then_some(port)
}

/// 논리 픽셀(DIP) 사각형. 모니터 작업 영역과 메인 창 외곽을 비교할 때 쓴다.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl LogicalRect {
    fn is_finite(self) -> bool {
        self.x.is_finite()
            && self.y.is_finite()
            && self.width.is_finite()
            && self.height.is_finite()
            && self.width > 0.0
            && self.height > 0.0
    }
}

/// 인증 창의 첫 논리 좌표를 계산한다.
///
/// - `main_outer`: 메인 창 외곽(논리 px). `None`이면 메인 창이 최소화된 것으로 보고
///   작업 영역 중앙에 둔다.
/// - `work_area`: 메인 창이 놓인 모니터의 작업 영역(논리 px, 작업 표시줄 제외).
///
/// 새 창은 메인 창 중앙에 맞추고(`x = main.x + (main.width - 560)/2`,
/// `y = main.y + (main.height - 600)/2`), 작업 영역 밖으로 나가는 부분은 안쪽으로
/// 밀어 넣는다. 작업 영역이 창보다 작으면 작업 영역의 왼쪽 위에 맞춘다.
pub fn clearance_position(main_outer: Option<LogicalRect>, work_area: LogicalRect) -> (f64, f64) {
    let main_outer = main_outer.filter(|rect| rect.is_finite());
    let (desired_x, desired_y) = match main_outer {
        Some(main) => (
            main.x + (main.width - CLEARANCE_WINDOW_WIDTH) / 2.0,
            main.y + (main.height - CLEARANCE_WINDOW_HEIGHT) / 2.0,
        ),
        None => (
            work_area.x + (work_area.width - CLEARANCE_WINDOW_WIDTH) / 2.0,
            work_area.y + (work_area.height - CLEARANCE_WINDOW_HEIGHT) / 2.0,
        ),
    };
    (
        clamp_axis(
            desired_x,
            work_area.x,
            work_area.width,
            CLEARANCE_WINDOW_WIDTH,
        ),
        clamp_axis(
            desired_y,
            work_area.y,
            work_area.height,
            CLEARANCE_WINDOW_HEIGHT,
        ),
    )
}

fn clamp_axis(desired: f64, area_start: f64, area_size: f64, window_size: f64) -> f64 {
    if window_size >= area_size {
        return area_start;
    }
    desired.clamp(area_start, area_start + area_size - window_size)
}

/// 메인 창이 놓인 모니터의 작업 영역을 기준으로 인증 창의 새 물리 좌표를 계산한다.
///
/// 모니터의 배율(`scale_factor`)로 물리 좌표를 논리 px로 바꿔 [`clearance_position`]에
/// 넘기고, 결과를 다시 물리 px로 되돌린다. 메인 창이 최소화되어 있으면 위치·크기를
/// 쓰지 않고(최소화된 창 좌표는 화면 밖을 가리킬 수 있다) 그 모니터의 중앙에 둔다.
/// 모니터 정보를 얻지 못하면 `None`을 돌려주고, 호출자는 Tauri 기본 배치를 쓴다.
pub fn clearance_window_placement(main: &WebviewWindow) -> Option<PhysicalPosition<i32>> {
    let monitor = main
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| main.primary_monitor().ok().flatten())?;
    let scale = monitor.scale_factor();
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let work = monitor.work_area();
    let work_area = LogicalRect {
        x: f64::from(work.position.x) / scale,
        y: f64::from(work.position.y) / scale,
        width: f64::from(work.size.width) / scale,
        height: f64::from(work.size.height) / scale,
    };
    if !work_area.is_finite() {
        return None;
    }

    let minimized = main.is_minimized().unwrap_or(false);
    let main_outer = if minimized {
        None
    } else {
        match (main.outer_position(), main.outer_size()) {
            (Ok(position), Ok(size)) => Some(LogicalRect {
                x: f64::from(position.x) / scale,
                y: f64::from(position.y) / scale,
                width: f64::from(size.width) / scale,
                height: f64::from(size.height) / scale,
            }),
            _ => None,
        }
    };

    let (x, y) = clearance_position(main_outer, work_area);
    Some(PhysicalPosition::new(
        (x * scale).round() as i32,
        (y * scale).round() as i32,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> LogicalRect {
        LogicalRect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_new_clearance_window_is_centered_on_the_main_window() {
        let main = rect(100.0, 50.0, 860.0, 620.0);
        let work = rect(0.0, 0.0, 1920.0, 1040.0);
        // x = 100 + (860 - 560)/2 = 250, y = 50 + (620 - 600)/2 = 60
        assert_eq!(clearance_position(Some(main), work), (250.0, 60.0));
    }

    #[test]
    fn a_window_that_would_overflow_is_clamped_into_the_work_area() {
        let main = rect(1500.0, 800.0, 860.0, 620.0);
        let work = rect(0.0, 0.0, 1920.0, 1040.0);
        // desired = (1650, 810); max = (1360, 440).
        assert_eq!(clearance_position(Some(main), work), (1360.0, 440.0));
    }

    #[test]
    fn a_window_near_the_top_left_is_clamped_to_the_work_area_origin() {
        let main = rect(-400.0, -300.0, 860.0, 620.0);
        let work = rect(0.0, 0.0, 1920.0, 1040.0);
        assert_eq!(clearance_position(Some(main), work), (0.0, 0.0));
    }

    #[test]
    fn an_offset_work_area_on_a_secondary_monitor_is_respected() {
        // 두 번째 모니터가 주 모니터 오른쪽에 있고 작업 표시줄이 왼쪽에 있는 경우.
        let work = rect(1920.0, 0.0, 1920.0, 1040.0);
        let main = rect(1930.0, 10.0, 860.0, 620.0);
        // desired = (2080, 20) — already inside the second monitor's work area.
        assert_eq!(clearance_position(Some(main), work), (2080.0, 20.0));

        // desired x = 3400 + 150 = 3550 > 3280; desired y = 900 + 10 = 910 > 440.
        let near_right_edge = rect(3400.0, 900.0, 860.0, 620.0);
        assert_eq!(
            clearance_position(Some(near_right_edge), work),
            (3280.0, 440.0)
        );
    }

    #[test]
    fn a_minimized_or_missing_main_window_centers_on_the_work_area() {
        let work = rect(0.0, 0.0, 1920.0, 1040.0);
        // (1920 - 560)/2 = 680, (1040 - 600)/2 = 220.
        assert_eq!(clearance_position(None, work), (680.0, 220.0));

        let negative_work = rect(-1920.0, 0.0, 1920.0, 1040.0);
        assert_eq!(clearance_position(None, negative_work), (-1240.0, 220.0));
    }

    #[test]
    fn a_work_area_smaller_than_the_window_aligns_to_its_top_left() {
        let work = rect(10.0, 20.0, 500.0, 550.0);
        assert_eq!(clearance_position(None, work), (10.0, 20.0));
    }

    #[test]
    fn non_finite_main_geometry_falls_back_to_the_work_area_center() {
        let work = rect(0.0, 0.0, 1280.0, 680.0);
        let nan_main = rect(f64::NAN, 0.0, 860.0, 620.0);
        assert_eq!(clearance_position(Some(nan_main), work), (360.0, 40.0));
    }

    #[test]
    fn e2e_cdp_args_keep_wry_defaults_and_add_a_loopback_debugging_port() {
        let args = e2e_browser_args(true, Some("9222")).expect("valid loopback port");
        assert_eq!(
            args,
            "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port=9222 --remote-allow-origins=*"
        );
    }

    #[test]
    fn e2e_cdp_args_are_disabled_outside_loopback_mode() {
        assert_eq!(e2e_browser_args(false, Some("9222")), None);
        // loopback이라도 값이 없으면 인자를 붙이지 않는다.
        assert_eq!(e2e_browser_args(true, None), None);
        assert_eq!(e2e_browser_args(true, Some("  ")), None);
    }

    #[test]
    fn e2e_cdp_args_reject_invalid_ports() {
        for raw in ["0", "65536", "-1", "abc", "9222x", "1.5"] {
            assert_eq!(e2e_browser_args(true, Some(raw)), None, "{raw:?}");
        }
        assert_eq!(
            e2e_browser_args(true, Some(" 65535 ")),
            Some(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port=65535 --remote-allow-origins=*".to_string()
            )
        );
        assert_eq!(
            e2e_browser_args(true, Some("1")),
            Some(
                "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection --remote-debugging-port=1 --remote-allow-origins=*".to_string()
            )
        );
    }

    #[test]
    fn main_window_close_events_request_an_app_exit() {
        assert!(main_window_event_exits(&WindowEvent::Destroyed));
        assert!(!main_window_event_exits(&WindowEvent::Focused(true)));
        assert!(!main_window_event_exits(&WindowEvent::Focused(false)));
    }
}
