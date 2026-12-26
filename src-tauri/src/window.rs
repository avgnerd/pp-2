use std::path::Path;

use tauri::{App, WebviewUrl, WebviewWindowBuilder};

pub const MAIN_WINDOW_LABEL: &str = "main";
pub const MAIN_WINDOW_TITLE: &str = "HentaiPaw Downloader";

/// Constructs the one main window in Rust so its WebView2 user-data directory
/// follows the resolved data root (`<data_root>\ui`).
pub fn build_main_window(app: &App, webview_data_dir: &Path) -> tauri::Result<()> {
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
    Ok(())
}
