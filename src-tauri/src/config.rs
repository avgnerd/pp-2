use std::env;
use std::path::PathBuf;

use hentaipaw_engine::Url;
use thiserror::Error;

/// Folder under `%LOCALAPPDATA%` that holds all application state.
pub const APP_DATA_DIR_NAME: &str = "hentaipaw-downloader";
/// WebView2 user-data directory inside the data root.
pub const WEBVIEW_DATA_DIR_NAME: &str = "ui";
/// Default folder under the user's Downloads folder for raw Slides.
pub const DEFAULT_DOWNLOAD_DIR_NAME: &str = "HentaiPaw Downloader";
pub const DEFAULT_SITE_BASE_URL: &str = "https://hentaipaw.com/";

/// Development/testing override for the site origin. Production defaults to
/// `https://hentaipaw.com/`; the walking skeleton can point at a local fixture
/// server with this variable.
pub const SITE_BASE_URL_ENV: &str = "HENTAIPAW_SITE_BASE_URL";
/// Development/testing override for the download root. The user cannot choose
/// a folder yet; production defaults to `<Downloads>/HentaiPaw Downloader`.
pub const DOWNLOAD_ROOT_ENV: &str = "HENTAIPAW_DOWNLOAD_ROOT";

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("LOCALAPPDATA is not set and the local app data folder could not be found")]
    MissingLocalAppData,
    #[error(
        "the Downloads folder could not be found; set {DOWNLOAD_ROOT_ENV} to an absolute folder"
    )]
    MissingDownloadsFolder,
    #[error("{DOWNLOAD_ROOT_ENV} must be an absolute path, got {0}")]
    RelativeDownloadRoot(PathBuf),
    #[error("{SITE_BASE_URL_ENV} is not a valid URL: {0}")]
    InvalidSiteBaseUrl(String),
    #[error("{SITE_BASE_URL_ENV} must be an http(s) origin without a path, query, or fragment")]
    UnusableSiteBaseUrl,
}

/// Resolved application paths and the configured site origin.
#[derive(Debug, Clone)]
pub struct AppConfig {
    /// `%LOCALAPPDATA%\hentaipaw-downloader` unless `LOCALAPPDATA` is overridden
    /// for the process.
    pub data_root: PathBuf,
    /// `<data_root>\ui`, passed to the Rust-built main window as WebView2's data directory.
    pub webview_data_dir: PathBuf,
    /// Injected download root; defaults to `<Downloads>\HentaiPaw Downloader`.
    pub download_root: PathBuf,
    /// Site origin serving Article and viewer documents.
    pub site_base_url: Url,
}

impl AppConfig {
    pub fn from_env() -> Result<Self, ConfigError> {
        let data_root = resolve_data_root()?;
        Ok(Self {
            webview_data_dir: data_root.join(WEBVIEW_DATA_DIR_NAME),
            data_root,
            download_root: resolve_download_root()?,
            site_base_url: resolve_site_base_url()?,
        })
    }
}

pub fn resolve_data_root() -> Result<PathBuf, ConfigError> {
    let local_app_data = env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::data_local_dir)
        .ok_or(ConfigError::MissingLocalAppData)?;
    Ok(local_app_data.join(APP_DATA_DIR_NAME))
}

pub fn resolve_download_root() -> Result<PathBuf, ConfigError> {
    if let Some(raw) = env::var_os(DOWNLOAD_ROOT_ENV).filter(|value| !value.is_empty()) {
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err(ConfigError::RelativeDownloadRoot(path));
        }
        return Ok(path);
    }
    let downloads = dirs::download_dir().ok_or(ConfigError::MissingDownloadsFolder)?;
    Ok(downloads.join(DEFAULT_DOWNLOAD_DIR_NAME))
}

pub fn resolve_site_base_url() -> Result<Url, ConfigError> {
    let raw = env::var(SITE_BASE_URL_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_SITE_BASE_URL.to_string());
    let url = Url::parse(raw.trim())
        .map_err(|error| ConfigError::InvalidSiteBaseUrl(error.to_string()))?;
    let is_origin = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && matches!(url.path(), "" | "/")
        && url.query().is_none()
        && url.fragment().is_none();
    if !is_origin {
        return Err(ConfigError::UnusableSiteBaseUrl);
    }
    Ok(url)
}
