use hentaipaw_engine::{DownloaderEngine, EngineError, EngineSnapshot, SubmissionResult};
use tauri::State;

use crate::instance_lock::InstanceLock;

pub struct AppState {
    pub engine: DownloaderEngine,
    /// Held for the lifetime of the app so no second instance can open the
    /// same data root. Dropped when the process exits.
    pub _instance_lock: InstanceLock,
}

#[tauri::command]
pub async fn submit_text(
    state: State<'_, AppState>,
    input: String,
) -> Result<SubmissionResult, EngineError> {
    let engine = state.engine.clone();
    engine.submit_text(&input).await
}

#[tauri::command]
pub fn list_jobs(state: State<'_, AppState>) -> EngineSnapshot {
    state.engine.snapshot()
}
