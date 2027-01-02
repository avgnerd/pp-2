//! 시스템 트레이 아이콘과 메뉴.
//!
//! 왼쪽 클릭은 메인 창을 앞에 내고, 오른쪽 클릭 메뉴는 `열기`, `모두 일시정지`,
//! `모두 재개`, `종료`를 제공한다. 엔진의 상태 스냅샷 구독(`subscribe`)만 받아
//! 두 일시정지 항목의 활성 상태를 갱신하므로 진행률만 바뀌는 잦은 갱신으로는
//! 메뉴를 건드리지 않는다.

use std::sync::Arc;

use hentaipaw_engine::DownloaderEngine;
use tauri::menu::{MenuBuilder, MenuEvent, MenuItem, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{App, AppHandle, Manager};

use crate::commands::AppState;
use crate::lifecycle::{menu_availability, AppLifecycle, MenuSync};
use crate::window::{request_exit, show_main_window, MAIN_WINDOW_TITLE};

const TRAY_ID: &str = "main-tray";

pub(crate) const MENU_OPEN_LABEL: &str = "열기";
pub(crate) const MENU_PAUSE_ALL_LABEL: &str = "모두 일시정지";
pub(crate) const MENU_RESUME_ALL_LABEL: &str = "모두 재개";
pub(crate) const MENU_QUIT_LABEL: &str = "종료";

const MENU_OPEN_ID: &str = "tray.open";
const MENU_PAUSE_ALL_ID: &str = "tray.pause-all";
const MENU_RESUME_ALL_ID: &str = "tray.resume-all";
const MENU_QUIT_ID: &str = "tray.quit";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayCommand {
    Open,
    PauseAll,
    ResumeAll,
    Quit,
}

fn tray_command(id: &str) -> Option<TrayCommand> {
    match id {
        MENU_OPEN_ID => Some(TrayCommand::Open),
        MENU_PAUSE_ALL_ID => Some(TrayCommand::PauseAll),
        MENU_RESUME_ALL_ID => Some(TrayCommand::ResumeAll),
        MENU_QUIT_ID => Some(TrayCommand::Quit),
        _ => None,
    }
}

/// 트레이 아이콘과 메뉴를 만든다. 만들지 못하면 로그만 남기고 거짓을 돌려줘
/// `[X]`가 창을 숨기지 않고 최소화하게 한다.
pub(crate) fn build_tray(app: &App, lifecycle: Arc<AppLifecycle>) -> bool {
    let Some(icon) = app.default_window_icon().cloned() else {
        eprintln!("HentaiPaw Downloader: could not create the tray icon: no window icon");
        return false;
    };
    match create_tray(app, lifecycle, icon) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("HentaiPaw Downloader: could not create the tray icon: {error}");
            false
        }
    }
}

fn create_tray(
    app: &App,
    lifecycle: Arc<AppLifecycle>,
    icon: tauri::image::Image<'_>,
) -> tauri::Result<()> {
    let engine = app.state::<AppState>().engine.clone();
    // 초기 활성 상태를 읽기 전에 구독을 만들어 그 사이의 상태 변경을 놓치지 않는다.
    let mut snapshots = engine.subscribe();
    let initial = menu_availability(engine.can_pause_all(), engine.can_resume_all());

    let open = MenuItemBuilder::with_id(MENU_OPEN_ID, MENU_OPEN_LABEL).build(app)?;
    let pause_all = MenuItemBuilder::with_id(MENU_PAUSE_ALL_ID, MENU_PAUSE_ALL_LABEL)
        .enabled(initial.pause_all)
        .build(app)?;
    let resume_all = MenuItemBuilder::with_id(MENU_RESUME_ALL_ID, MENU_RESUME_ALL_LABEL)
        .enabled(initial.resume_all)
        .build(app)?;
    let quit = MenuItemBuilder::with_id(MENU_QUIT_ID, MENU_QUIT_LABEL).build(app)?;
    let menu = MenuBuilder::new(app)
        .items(&[&open, &pause_all, &resume_all, &quit])
        .build()?;

    let menu_lifecycle = Arc::clone(&lifecycle);
    let tray_lifecycle = Arc::clone(&lifecycle);
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip(MAIN_WINDOW_TITLE)
        .menu(&menu)
        // 왼쪽 클릭은 창 복귀, 오른쪽 클릭은 메뉴로 나눈다.
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| {
            handle_menu_event(app, &event, &menu_lifecycle);
        })
        .on_tray_icon_event(move |tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                show_main_window(tray.app_handle(), &tray_lifecycle);
            }
        })
        .build(app)?;

    let mut sync = MenuSync::default();
    let _ = sync.update(initial);
    let update_lifecycle = Arc::clone(&lifecycle);
    tauri::async_runtime::spawn(async move {
        loop {
            if snapshots.changed().await.is_err() {
                break;
            }
            if !update_lifecycle.allows_show() {
                break;
            }
            apply_menu_availability(&engine, &pause_all, &resume_all, &mut sync);
        }
    });
    Ok(())
}

fn apply_menu_availability<R: tauri::Runtime>(
    engine: &DownloaderEngine,
    pause_all: &MenuItem<R>,
    resume_all: &MenuItem<R>,
    sync: &mut MenuSync,
) {
    let desired = menu_availability(engine.can_pause_all(), engine.can_resume_all());
    let Some(desired) = sync.update(desired) else {
        return;
    };
    set_menu_enabled(pause_all, desired.pause_all, MENU_PAUSE_ALL_LABEL);
    set_menu_enabled(resume_all, desired.resume_all, MENU_RESUME_ALL_LABEL);
}

fn set_menu_enabled<R: tauri::Runtime>(item: &MenuItem<R>, enabled: bool, label: &str) {
    if let Err(error) = item.set_enabled(enabled) {
        eprintln!("HentaiPaw Downloader: could not update tray menu item {label}: {error}");
    }
}

fn handle_menu_event(app: &AppHandle, event: &MenuEvent, lifecycle: &Arc<AppLifecycle>) {
    match tray_command(event.id().as_ref()) {
        Some(TrayCommand::Open) => show_main_window(app, lifecycle),
        Some(TrayCommand::PauseAll) => {
            let engine = app.state::<AppState>().engine.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = engine.pause_all_jobs().await {
                    eprintln!("HentaiPaw Downloader: could not pause all jobs: {error}");
                }
            });
        }
        Some(TrayCommand::ResumeAll) => {
            let engine = app.state::<AppState>().engine.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(error) = engine.resume_all_jobs().await {
                    eprintln!("HentaiPaw Downloader: could not resume all jobs: {error}");
                }
            });
        }
        Some(TrayCommand::Quit) => request_exit(app, lifecycle, true),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_menu_uses_the_contract_labels_and_ids() {
        assert_eq!(MENU_OPEN_LABEL, "열기");
        assert_eq!(MENU_PAUSE_ALL_LABEL, "모두 일시정지");
        assert_eq!(MENU_RESUME_ALL_LABEL, "모두 재개");
        assert_eq!(MENU_QUIT_LABEL, "종료");
        assert_eq!(MAIN_WINDOW_TITLE, "HentaiPaw Downloader");
        assert_eq!(tray_command(MENU_OPEN_ID), Some(TrayCommand::Open));
        assert_eq!(tray_command(MENU_PAUSE_ALL_ID), Some(TrayCommand::PauseAll));
        assert_eq!(
            tray_command(MENU_RESUME_ALL_ID),
            Some(TrayCommand::ResumeAll)
        );
        assert_eq!(tray_command(MENU_QUIT_ID), Some(TrayCommand::Quit));
        assert_eq!(tray_command("other-menu-item"), None);
    }
}
