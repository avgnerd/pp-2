use hentaipaw_engine::{DownloaderEngine, EngineError, EngineSnapshot, Settings};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::DialogExt;

use crate::instance_lock::InstanceLock;

pub struct AppState {
    pub engine: DownloaderEngine,
    /// Held for the lifetime of the app so no second instance can open the
    /// same data root. Dropped when the process exits.
    pub _instance_lock: InstanceLock,
}

#[tauri::command]
pub async fn submit_article_url(
    state: State<'_, AppState>,
    input: String,
) -> Result<EngineSnapshot, EngineError> {
    let engine = state.engine.clone();
    engine.submit_article_url(&input).await?;
    Ok(engine.snapshot())
}

#[tauri::command]
pub fn list_jobs(state: State<'_, AppState>) -> EngineSnapshot {
    state.engine.snapshot()
}

#[tauri::command]
pub fn get_settings(state: State<'_, AppState>) -> Settings {
    state.engine.settings()
}

#[tauri::command]
pub async fn update_settings(
    state: State<'_, AppState>,
    settings: Settings,
) -> Result<Settings, EngineError> {
    let engine = state.engine.clone();
    engine.update_settings(settings).await
}

/// Opens the native folder picker and returns the chosen path, or `null` when
/// the user cancels. It never saves Settings. The dialog is opened from Rust,
/// so the web view is granted no dialog capability.
#[tauri::command]
pub async fn pick_download_root(app: AppHandle) -> Option<String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Choose download folder")
        .pick_folder(move |folder| {
            let selected = folder.and_then(|path| path.into_path().ok());
            let _ = sender.send(selected);
        });
    match receiver.await {
        Ok(Some(path)) => Some(path.to_string_lossy().into_owned()),
        _ => None,
    }
}
