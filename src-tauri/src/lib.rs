//! Thin Tauri v2 shell for HentaiPaw Downloader.
//!
//! Startup order matters: resolve and validate the whole configuration and
//! build the transport, then create the data root, acquire the per-data-root
//! instance lock, prepare the WebView2 data directory, and open the SQLite
//! database before any window or job exists. The download root is never
//! created or validated at startup: a saved setting may point at a drive that
//! is currently unavailable, and the app must still start.

#[cfg(test)]
mod acl_tests;
mod clearance;
mod clearance_state;
mod commands;
mod config;
mod instance_lock;
mod window;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hentaipaw_engine::{
    database_path, ClearanceProvider, DownloaderEngine, EngineError, ReqwestSiteTransport,
    SiteOrigin, SiteTransport,
};
use tauri::{Emitter, EventTarget, Manager};

use clearance::ClearanceCoordinator;
use commands::AppState;
use config::{AppConfig, ConfigInputs};
use instance_lock::{InstanceLock, InstanceLockError};
use window::{
    build_main_window, e2e_browser_args_from_env, E2E_CDP_PORT_CLEARANCE_ENV,
    E2E_CDP_PORT_MAIN_ENV, MAIN_WINDOW_LABEL,
};

/// Exit code used when a second instance targets a data root that is already locked.
pub const EXIT_ALREADY_RUNNING: i32 = 2;
/// Download Job 스냅샷 이벤트. 메인 창에만 보낸다.
pub(crate) const JOBS_CHANGED_EVENT: &str = "jobs-changed";

#[derive(Debug, thiserror::Error)]
enum StartupError {
    #[error("HentaiPaw Downloader is already running for data root {data_root}")]
    AlreadyRunning { data_root: PathBuf },
    #[error(transparent)]
    Config(#[from] config::ConfigError),
    #[error("could not create or access {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Transport(#[from] hentaipaw_engine::TransportInitError),
    #[error("could not open application storage: {error}")]
    Storage {
        error: EngineError,
        database_path: PathBuf,
    },
    #[error("the main window could not be created: {0}")]
    Window(String),
    #[error("application error: {0}")]
    Tauri(String),
}

pub fn run() {
    neutralize_webview2_user_data_folder();
    if let Err(error) = start() {
        eprintln!("HentaiPaw Downloader: {error}");
        show_startup_error_dialog(&error);
        let exit_code = if matches!(error, StartupError::AlreadyRunning { .. }) {
            EXIT_ALREADY_RUNNING
        } else {
            1
        };
        std::process::exit(exit_code);
    }
}

const STARTUP_DIALOG_TITLE: &str = "HentaiPaw Downloader";

/// 시작 실패를 사용자에게 보여 줄 제목과 본문으로 바꾼다. 두 번째 인스턴스와
/// 거부된 설정은 smoke 스크립트가 즉시 코드 2/1로 끝나기를 기대하므로 대화상자를
/// 띄우지 않는다.
fn startup_dialog(error: &StartupError) -> Option<(&'static str, String)> {
    if matches!(
        error,
        StartupError::AlreadyRunning { .. } | StartupError::Config(_)
    ) {
        return None;
    }
    let body = match error {
        StartupError::Storage {
            error,
            database_path,
        } => format!(
            "앱을 시작하지 못했습니다.\n저장된 데이터를 열 수 없습니다.\n\n파일: {}\n원인: {}\n\n다른 프로그램이 이 파일을 사용 중이면 닫고 다시 시도하세요.",
            database_path.display(),
            error.message
        ),
        other => format!("앱을 시작하지 못했습니다.\n\n원인: {other}"),
    };
    Some((STARTUP_DIALOG_TITLE, body))
}

/// Tauri가 초기화되기 전에도 쓸 수 있는 네이티브 오류 메시지 상자를 보여 준다.
#[cfg(windows)]
fn show_startup_error_dialog(error: &StartupError) {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
    };

    if let Some((title, body)) = startup_dialog(error) {
        let title: Vec<u16> = std::ffi::OsStr::new(title)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let body: Vec<u16> = std::ffi::OsStr::new(body.as_str())
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: 두 문자열은 NUL로 끝나며 호출 동안 살아 있다. 부모 창 없이
        // 호출하므로 Tauri나 메시지 루프가 초기화되기 전에도 동작한다.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                body.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONERROR | MB_SETFOREGROUND,
            );
        }
    }
}

#[cfg(not(windows))]
fn show_startup_error_dialog(error: &StartupError) {
    if let Some((title, body)) = startup_dialog(error) {
        eprintln!("{title}: {body}");
    }
}

/// WebView2 gives an inherited `WEBVIEW2_USER_DATA_FOLDER` precedence over the
/// `data_directory` passed to the window builder, which could move the profile
/// outside the locked data root. Remove it as the first action of the process,
/// before any thread exists and before Tauri or WebView2 is initialized.
fn neutralize_webview2_user_data_folder() {
    if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_some() {
        std::env::remove_var("WEBVIEW2_USER_DATA_FOLDER");
    }
}

fn start() -> Result<(), StartupError> {
    let config = AppConfig::resolve(&ConfigInputs::from_process())?;
    let site_origin = SiteOrigin::from_url(config.engine_config.site_base_url())?;
    let transport = if config.loopback_only {
        ReqwestSiteTransport::loopback_only(site_origin.clone())?
    } else {
        ReqwestSiteTransport::new(site_origin.clone())?
    };
    let transport = Arc::new(transport);

    // One data root, created before the lock file can live in it.
    ensure_dir(&config.data_root)?;
    let instance_lock = match InstanceLock::acquire(&config.data_root) {
        Ok(lock) => lock,
        Err(InstanceLockError::AlreadyRunning) => {
            return Err(StartupError::AlreadyRunning {
                data_root: config.data_root.clone(),
            });
        }
        Err(InstanceLockError::Open { path, source }) => {
            return Err(StartupError::Io { path, source });
        }
    };

    // Only the lock holder prepares WebView2 data and opens the database. The
    // download root is deliberately not touched: a saved root may be on an
    // unavailable drive, and that must not stop the app from starting.
    ensure_dir(&config.webview_data_dir)?;

    // 로컬 창 E2E용 CDP 인자는 loopback smoke 설정에서만 읽는다. 프로덕션에서는
    // 환경변수가 있어도 무시되어 DevTools 포트가 열리지 않는다.
    let main_browser_args = e2e_browser_args_from_env(config.loopback_only, E2E_CDP_PORT_MAIN_ENV);
    let clearance_browser_args =
        e2e_browser_args_from_env(config.loopback_only, E2E_CDP_PORT_CLEARANCE_ENV);

    // 다운로드용 전송은 엔진과 인증 확인이 같은 인스턴스를 공유한다. 확인을
    // 통과한 세션만 이 전송의 메모리 세션으로 교체된다.
    let clearance = Arc::new(ClearanceCoordinator::new(
        config.engine_config.site_base_url().clone(),
        site_origin,
        config.clearance_data_dir.clone(),
        clearance_browser_args,
        Arc::clone(&transport),
    ));
    let transport_dyn: Arc<dyn SiteTransport> = transport.clone();
    let clearance_provider: Arc<dyn ClearanceProvider> = clearance.clone();
    let engine = tauri::async_runtime::block_on(DownloaderEngine::open(
        config.engine_config.clone(),
        config.data_root.clone(),
        transport_dyn,
        clearance_provider,
    ))
    .map_err(|error| StartupError::Storage {
        error,
        database_path: database_path(&config.data_root),
    })?;
    let webview_data_dir = config.webview_data_dir.clone();
    let state = AppState {
        engine,
        _instance_lock: instance_lock,
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .manage(Arc::clone(&clearance))
        .setup(move |app| {
            // 이벤트 발행과 창 관리가 실행 중인 앱을 가리키도록 먼저 붙인다.
            clearance.attach_app(app.handle().clone());
            let app_handle = app.handle().clone();
            // Subscribe synchronously: recovered jobs are already running, and
            // subscribing only when the bridge task is first polled could miss
            // a snapshot published after `list_jobs` read an older revision.
            let mut receiver = app.state::<AppState>().engine.subscribe();
            tauri::async_runtime::spawn(async move {
                loop {
                    let snapshot = receiver.borrow_and_update().clone();
                    // jobs-changed와 clearance-changed는 모두 메인 창에만 보낸다.
                    // 인증 창에는 이벤트를 들을 capability가 없다.
                    if let Err(error) = app_handle.emit_to(
                        EventTarget::labeled(MAIN_WINDOW_LABEL),
                        JOBS_CHANGED_EVENT,
                        &snapshot,
                    ) {
                        eprintln!("Failed to emit jobs-changed: {error}");
                    }
                    if receiver.changed().await.is_err() {
                        break;
                    }
                }
            });
            if let Err(error) =
                build_main_window(app, &webview_data_dir, main_browser_args.as_deref())
            {
                return Err(
                    Box::new(StartupError::Window(error.to_string())) as Box<dyn std::error::Error>
                );
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::submit_text,
            commands::list_jobs,
            commands::get_settings,
            commands::update_settings,
            commands::pick_download_root,
            commands::get_clearance_status,
            commands::open_clearance_window
        ])
        .run(tauri::generate_context!())
        .map_err(|error| StartupError::Tauri(error.to_string()))
}

fn ensure_dir(path: &Path) -> Result<(), StartupError> {
    std::fs::create_dir_all(path).map_err(|source| StartupError::Io {
        path: path.to_path_buf(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use hentaipaw_engine::{EngineError, ErrorCode, TransportInitError};
    use std::io::ErrorKind;

    fn storage_failure(detail: &str, path: &str) -> StartupError {
        StartupError::Storage {
            error: EngineError {
                code: ErrorCode::StorageError,
                message: detail.to_string(),
                status: None,
                path: Some(path.to_string()),
                retry_after_seconds: None,
                slide_index: None,
            },
            database_path: PathBuf::from(path),
        }
    }

    #[test]
    fn storage_failure_body_names_the_database_file_and_recovery_hint() {
        let database_path = r"C:\데이터\hentaipaw.db";
        let error = storage_failure("database is locked", database_path);
        let (title, body) = startup_dialog(&error).expect("storage errors show a dialog");
        assert_eq!(title, "HentaiPaw Downloader");
        assert_eq!(
            body,
            format!(
                "앱을 시작하지 못했습니다.\n저장된 데이터를 열 수 없습니다.\n\n파일: {database_path}\n원인: database is locked\n\n다른 프로그램이 이 파일을 사용 중이면 닫고 다시 시도하세요."
            )
        );
    }

    #[test]
    fn other_startup_errors_use_the_short_body() {
        let cases = vec![
            (
                StartupError::Io {
                    path: PathBuf::from(r"C:\data"),
                    source: std::io::Error::new(ErrorKind::PermissionDenied, "access denied"),
                },
                r"could not create or access C:\data: access denied".to_string(),
            ),
            (
                StartupError::Transport(TransportInitError("bad client".to_string())),
                "could not build the HTTP client: bad client".to_string(),
            ),
            (
                StartupError::Window("no window".to_string()),
                "the main window could not be created: no window".to_string(),
            ),
            (
                StartupError::Tauri("event loop failed".to_string()),
                "application error: event loop failed".to_string(),
            ),
        ];
        for (error, detail) in cases {
            let (title, body) = startup_dialog(&error).expect("non-config startup errors show");
            assert_eq!(title, "HentaiPaw Downloader");
            assert_eq!(
                body,
                format!("앱을 시작하지 못했습니다.\n\n원인: {detail}"),
                "unexpected body for {error:?}"
            );
        }
    }

    #[test]
    fn already_running_and_rejected_configuration_do_not_show_a_dialog() {
        let already_running = StartupError::AlreadyRunning {
            data_root: PathBuf::from(r"C:\data"),
        };
        assert!(startup_dialog(&already_running).is_none());
        let config = StartupError::Config(config::ConfigError::MissingLocalAppData);
        assert!(startup_dialog(&config).is_none());
    }
}
