//! 메인 창·인증 창의 공통 창 기하와 메인 창 닫기·트레이 복귀·종료 처리.
//!
//! 인증 창 자체의 빌더와 이벤트 처리는 `clearance` 모듈에 둔다. 이 모듈은 두 창이
//! 같이 쓰는 순수 계산(배치)과 메인 창의 생성·표시·종료만 맡는다.

use std::path::Path;
use std::sync::Arc;

use tauri::{
    App, AppHandle, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
    WindowEvent,
};

use crate::commands::AppState;
use crate::lifecycle::{begin_shutdown, close_action, has_active_jobs, AppLifecycle, CloseAction};
use crate::notifications::Notifications;
use crate::tray::tray_icon_is_registered;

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

/// 메인 창을 Rust로 만든다. WebView2 user-data 디렉터리는 `<data_root>\ui`다.
///
/// 닫기 버튼은 그 순간의 엔진 스냅샷과 알림 영역에 등록된 트레이 아이콘 여부로
/// 숨기기·최소화·종료를 고른다. 아이콘이 없으면 숨기지 않고 최소화한다.
/// Destroyed는 예상 밖의 파괴를 포함해 항상 앱 종료로 이어진다.
pub fn build_main_window(
    app: &App,
    webview_data_dir: &Path,
    lifecycle: Arc<AppLifecycle>,
    notifications: Arc<Notifications>,
) -> tauri::Result<()> {
    let window =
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
            .disable_drag_drop_handler()
            .build()?;
    #[cfg(windows)]
    match window.hwnd() {
        Ok(hwnd) => notifications.set_main_window(hwnd.0 as isize),
        Err(error) => {
            eprintln!("HentaiPaw Downloader: could not read the main window handle: {error}")
        }
    }
    #[cfg(not(windows))]
    let _ = &notifications;

    let app_handle = window.app_handle().clone();
    let event_window = window.clone();
    let event_lifecycle = Arc::clone(&lifecycle);
    let event_notifications = Arc::clone(&notifications);
    window.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            let snapshot = event_window
                .app_handle()
                .state::<AppState>()
                .engine
                .snapshot();
            let active_jobs = has_active_jobs(&snapshot);
            let tray_registered = active_jobs && tray_icon_is_registered(event_window.app_handle());
            match close_action(active_jobs, tray_registered) {
                CloseAction::Exit => {
                    // 창은 평소처럼 바로 닫히고, 엔진 마무리가 끝난 뒤에만
                    // 프로세스가 끝난다.
                    request_exit(&app_handle, &event_lifecycle, false);
                }
                CloseAction::Hide => {
                    api.prevent_close();
                    match event_window.hide() {
                        Ok(()) => event_notifications.on_main_window_hidden(),
                        Err(error) => {
                            eprintln!(
                                "HentaiPaw Downloader: could not hide the main window: {error}"
                            );
                        }
                    }
                }
                CloseAction::Minimize => {
                    api.prevent_close();
                    if let Err(error) = event_window.minimize() {
                        eprintln!(
                            "HentaiPaw Downloader: could not minimize the main window: {error}"
                        );
                    }
                }
            }
        }
        WindowEvent::Destroyed => {
            // 메인 창이 예상 밖으로 파괴돼도 트레이만 남기지 않고 앱을 끝낸다.
            request_exit(&app_handle, &event_lifecycle, false);
        }
        _ => {}
    });
    Ok(())
}

/// 트레이 클릭·메뉴의 `열기`·다른 인스턴스의 재실행으로 메인 창을 앞에 낸다.
/// 최소화돼 있으면 되돌리고, 숨어 있으면 보여 준 뒤 초점을 준다.
pub fn show_main_window(app: &AppHandle, lifecycle: &AppLifecycle) {
    if !lifecycle.allows_show() {
        return;
    }
    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        return;
    };
    if window.is_minimized().unwrap_or(false) {
        if let Err(error) = window.unminimize() {
            eprintln!("HentaiPaw Downloader: could not restore the main window: {error}");
        }
    }
    if let Err(error) = window.show() {
        eprintln!("HentaiPaw Downloader: could not show the main window: {error}");
        return;
    }
    if let Err(error) = window.set_focus() {
        eprintln!("HentaiPaw Downloader: could not focus the main window: {error}");
    }
}

/// 앱 종료를 한 번만 시작한다.
///
/// 메인 스레드는 여기서 엔진 마무리를 기다리지 않는다. `engine.shutdown()`은
/// 비동기 작업이 맡고, 그 future가 끝난 뒤에만 `app.exit(0)`으로 프로세스를
/// 끝낸다. 인증 창이 열려 있어도 먼저 없애고, 숨어 있던 메인 창은 `hide_main`일
/// 때 메뉴의 `종료` 경로에서 바로 숨긴다.
pub fn request_exit(app: &AppHandle, lifecycle: &Arc<AppLifecycle>, hide_main: bool) {
    let engine = app.state::<AppState>().engine.clone();
    let prepare_app = app.clone();
    let finish_app = app.clone();
    begin_shutdown(
        lifecycle,
        move || prepare_exit_windows(&prepare_app, hide_main),
        async move {
            engine.shutdown().await;
        },
        move || {
            finish_app.exit(0);
        },
        |task| {
            tauri::async_runtime::spawn(task);
        },
    );
}

fn prepare_exit_windows(app: &AppHandle, hide_main: bool) {
    if hide_main {
        if let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) {
            if let Err(error) = window.hide() {
                eprintln!("HentaiPaw Downloader: could not hide the main window: {error}");
            }
        }
    }
    if let Some(clearance_window) = app.get_webview_window(CLEARANCE_WINDOW_LABEL) {
        if let Err(error) = clearance_window.destroy() {
            eprintln!("HentaiPaw Downloader: could not destroy the clearance window: {error}");
        }
    }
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
pub fn clearance_window_placement<R: tauri::Runtime>(
    main: &WebviewWindow<R>,
) -> Option<PhysicalPosition<i32>> {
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
}
