//! Thin Tauri v2 shell for HentaiPaw Downloader.
//!
//! Startup order matters: resolve and validate the whole configuration and
//! build the transport, then create the data root, acquire the per-data-root
//! instance lock, prepare the WebView2 data directory, and open the SQLite
//! database before any window or job exists. The download root is never
//! created or validated at startup: a saved setting may point at a drive that
//! is currently unavailable, and the app must still start.

mod clearance;
mod commands;
mod config;
mod instance_lock;
mod window;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hentaipaw_engine::{DownloaderEngine, EngineError, ReqwestSiteTransport};
use tauri::{Emitter, Manager};

use clearance::UnavailableClearanceProvider;
use commands::AppState;
use config::{AppConfig, ConfigInputs};
use instance_lock::{InstanceLock, InstanceLockError};
use window::build_main_window;

/// Exit code used when a second instance targets a data root that is already locked.
pub const EXIT_ALREADY_RUNNING: i32 = 2;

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
    #[error("could not open application storage: {0}")]
    Storage(#[from] EngineError),
    #[error("the main window could not be created: {0}")]
    Window(String),
    #[error("application error: {0}")]
    Tauri(String),
}

pub fn run() {
    neutralize_webview2_user_data_folder();
    if let Err(error) = start() {
        eprintln!("HentaiPaw Downloader: {error}");
        let exit_code = if matches!(error, StartupError::AlreadyRunning { .. }) {
            EXIT_ALREADY_RUNNING
        } else {
            1
        };
        std::process::exit(exit_code);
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
    let transport = if config.loopback_only {
        ReqwestSiteTransport::loopback_only()?
    } else {
        ReqwestSiteTransport::new()?
    };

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
    let engine = tauri::async_runtime::block_on(DownloaderEngine::open(
        config.engine_config.clone(),
        config.data_root.clone(),
        Arc::new(transport),
        Arc::new(UnavailableClearanceProvider),
    ))?;
    let webview_data_dir = config.webview_data_dir.clone();
    let state = AppState {
        engine,
        _instance_lock: instance_lock,
    };

    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .manage(state)
        .setup(move |app| {
            let app_handle = app.handle().clone();
            // Subscribe synchronously: recovered jobs are already running, and
            // subscribing only when the bridge task is first polled could miss
            // a snapshot published after `list_jobs` read an older revision.
            let mut receiver = app.state::<AppState>().engine.subscribe();
            tauri::async_runtime::spawn(async move {
                loop {
                    let snapshot = receiver.borrow_and_update().clone();
                    if let Err(error) = app_handle.emit("jobs-changed", &snapshot) {
                        eprintln!("Failed to emit jobs-changed: {error}");
                    }
                    if receiver.changed().await.is_err() {
                        break;
                    }
                }
            });
            if let Err(error) = build_main_window(app, &webview_data_dir) {
                return Err(
                    Box::new(StartupError::Window(error.to_string())) as Box<dyn std::error::Error>
                );
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::submit_article_url,
            commands::list_jobs,
            commands::get_settings,
            commands::update_settings,
            commands::pick_download_root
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
