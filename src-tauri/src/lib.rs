//! Thin Tauri v2 shell for HentaiPaw Downloader.
//!
//! Startup order matters: resolve one data root, create it, acquire the
//! per-data-root instance lock, then prepare the WebView2 data directory and
//! the injected download root before any window or job exists.

mod clearance;
mod commands;
mod config;
mod instance_lock;
mod window;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use hentaipaw_engine::{DownloaderEngine, EngineConfig, ReqwestSiteTransport};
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
    #[error(transparent)]
    EngineConfig(#[from] hentaipaw_engine::ConfigError),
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

    // Only the lock holder prepares WebView2 data and the download root.
    ensure_dir(&config.webview_data_dir)?;
    ensure_dir(&config.download_root)?;

    let transport = if config.loopback_only {
        ReqwestSiteTransport::loopback_only()?
    } else {
        ReqwestSiteTransport::new()?
    };
    let engine_config =
        EngineConfig::new(config.site_base_url.clone(), config.download_root.clone())?;
    let engine = DownloaderEngine::new(
        engine_config,
        Arc::new(transport),
        Arc::new(UnavailableClearanceProvider),
    );
    let webview_data_dir = config.webview_data_dir.clone();
    let state = AppState {
        engine,
        _instance_lock: instance_lock,
    };

    tauri::Builder::default()
        .manage(state)
        .setup(move |app| {
            let app_handle = app.handle().clone();
            let engine = app.state::<AppState>().engine.clone();
            // Bridge engine snapshots to the frontend as a single Tauri event.
            tauri::async_runtime::spawn(async move {
                let mut receiver = engine.subscribe();
                loop {
                    if receiver.changed().await.is_err() {
                        break;
                    }
                    let snapshot = receiver.borrow_and_update().clone();
                    if let Err(error) = app_handle.emit("jobs-changed", &snapshot) {
                        eprintln!("Failed to emit jobs-changed: {error}");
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
            commands::list_jobs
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
