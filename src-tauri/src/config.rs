use std::env;
use std::path::{Path, PathBuf};

use hentaipaw_engine::Url;
use thiserror::Error;

/// Folder under `%LOCALAPPDATA%` that holds all application state.
pub const APP_DATA_DIR_NAME: &str = "hentaipaw-downloader";
/// WebView2 user-data directory inside the data root.
pub const WEBVIEW_DATA_DIR_NAME: &str = "ui";
/// Default folder under the user's Downloads folder for raw Slides.
pub const DEFAULT_DOWNLOAD_DIR_NAME: &str = "HentaiPaw Downloader";
pub const DEFAULT_SITE_BASE_URL: &str = "https://hentaipaw.com/";

/// Smoke/development-only override for the site origin.
///
/// Production uses `https://hentaipaw.com/`. The override lets the built
/// executable run against the local fixture server without ever contacting the
/// live site. It accepts loopback origins only (`127.0.0.1`, `::1`, `localhost`),
/// so the released app cannot be redirected to a remote host through its
/// environment.
pub const SITE_BASE_URL_ENV: &str = "HENTAIPAW_SITE_BASE_URL";

/// Smoke/development-only override for the download root.
///
/// The user cannot choose a folder yet; production defaults to
/// `<Downloads>\HentaiPaw Downloader`. The override exists for smoke tests and
/// local fixture runs and accepts only absolute paths inside the OS temp
/// directory, so the released app cannot be pointed at arbitrary directories
/// through its environment.
pub const DOWNLOAD_ROOT_ENV: &str = "HENTAIPAW_DOWNLOAD_ROOT";

/// Standard Windows per-user app data location. The app always resolves
/// `<LOCALAPPDATA>\hentaipaw-downloader`. Smoke tests set `LOCALAPPDATA` for the
/// child process so the real user profile and real WebView2 profile are never
/// touched.
pub const LOCAL_APP_DATA_ENV: &str = "LOCALAPPDATA";

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ConfigError {
    #[error("{LOCAL_APP_DATA_ENV} is not set and the local app data folder could not be found")]
    MissingLocalAppData,
    #[error("{LOCAL_APP_DATA_ENV} must be an absolute path, got {0}")]
    LocalAppDataNotAbsolute(PathBuf),
    #[error("the Downloads folder could not be found; set {DOWNLOAD_ROOT_ENV} to an absolute folder inside the OS temp directory")]
    MissingDownloadsFolder,
    #[error("{DOWNLOAD_ROOT_ENV} must be an absolute path, got {0}")]
    RelativeDownloadRoot(PathBuf),
    #[error("{DOWNLOAD_ROOT_ENV} must point inside the OS temp directory for smoke runs, got {0}")]
    DownloadRootOutsideTemp(PathBuf),
    #[error("{SITE_BASE_URL_ENV} is not a valid URL: {0}")]
    InvalidSiteBaseUrl(String),
    #[error("{SITE_BASE_URL_ENV} must be an http(s) origin without a path, query, or fragment")]
    UnusableSiteBaseUrl,
    #[error("{SITE_BASE_URL_ENV} may only override the site origin with a loopback URL (127.0.0.1, ::1, or localhost)")]
    SiteBaseOverrideNotLoopback,
}

/// Resolved application paths and the configured site origin.
#[derive(Debug, Clone)]
pub struct AppConfig {
    /// `%LOCALAPPDATA%\hentaipaw-downloader` unless `LOCALAPPDATA` is overridden
    /// for the process (smoke tests do this to isolate the profile).
    pub data_root: PathBuf,
    /// `<data_root>\ui`, passed to the Rust-built main window as WebView2's data directory.
    pub webview_data_dir: PathBuf,
    /// Injected download root; defaults to `<Downloads>\HentaiPaw Downloader`.
    pub download_root: PathBuf,
    /// Site origin serving Article and viewer documents. Defaults to
    /// `https://hentaipaw.com/`; the smoke override may only point at loopback.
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
    let local_app_data = match env::var_os(LOCAL_APP_DATA_ENV).filter(|value| !value.is_empty()) {
        Some(raw) => {
            let path = PathBuf::from(raw);
            if !path.is_absolute() {
                return Err(ConfigError::LocalAppDataNotAbsolute(path));
            }
            path
        }
        None => dirs::data_local_dir().ok_or(ConfigError::MissingLocalAppData)?,
    };
    Ok(local_app_data.join(APP_DATA_DIR_NAME))
}

pub fn resolve_download_root() -> Result<PathBuf, ConfigError> {
    if let Some(raw) = env::var_os(DOWNLOAD_ROOT_ENV).filter(|value| !value.is_empty()) {
        let path = PathBuf::from(raw);
        if !path.is_absolute() {
            return Err(ConfigError::RelativeDownloadRoot(path));
        }
        if !is_inside_os_temp_dir(&path) {
            return Err(ConfigError::DownloadRootOutsideTemp(path));
        }
        return Ok(path);
    }
    let downloads = dirs::download_dir().ok_or(ConfigError::MissingDownloadsFolder)?;
    Ok(downloads.join(DEFAULT_DOWNLOAD_DIR_NAME))
}

pub fn resolve_site_base_url() -> Result<Url, ConfigError> {
    if let Some(raw) = env::var(SITE_BASE_URL_ENV)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
    {
        return parse_site_override(&raw);
    }
    let url = Url::parse(DEFAULT_SITE_BASE_URL)
        .map_err(|error| ConfigError::InvalidSiteBaseUrl(error.to_string()))?;
    validate_site_origin(&url)?;
    Ok(url)
}

/// Site origin accepted from a smoke override: must be an http(s) origin and
/// must point at the local machine.
fn parse_site_override(raw: &str) -> Result<Url, ConfigError> {
    let url =
        Url::parse(raw).map_err(|error| ConfigError::InvalidSiteBaseUrl(error.to_string()))?;
    validate_site_origin(&url)?;
    if !is_loopback_site(&url) {
        return Err(ConfigError::SiteBaseOverrideNotLoopback);
    }
    Ok(url)
}

fn validate_site_origin(url: &Url) -> Result<(), ConfigError> {
    let is_origin = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some()
        && matches!(url.path(), "" | "/")
        && url.query().is_none()
        && url.fragment().is_none();
    if !is_origin {
        return Err(ConfigError::UnusableSiteBaseUrl);
    }
    Ok(())
}

fn is_loopback_site(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

/// True when `path` resolves inside the OS temp directory. Non-existent tail
/// components are appended to the canonicalized closest existing ancestor, so
/// `..` segments and junctions in the existing prefix are resolved before the
/// containment check.
fn is_inside_os_temp_dir(path: &Path) -> bool {
    let Ok(temp_root) = env::temp_dir().canonicalize() else {
        return false;
    };
    let mut existing = path.to_path_buf();
    let mut missing = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return false;
        };
        missing.push(name.to_os_string());
        if !existing.pop() {
            return false;
        }
    }
    let Ok(mut resolved) = existing.canonicalize() else {
        return false;
    };
    for part in missing.into_iter().rev() {
        resolved.push(part);
    }
    resolved.starts_with(&temp_root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn site_override_accepts_only_loopback_origins() {
        assert!(parse_site_override("http://127.0.0.1:48777/").is_ok());
        assert!(parse_site_override("http://localhost:1420/").is_ok());
        assert!(parse_site_override("http://[::1]:1420/").is_ok());

        for remote in [
            "https://hentaipaw.com/",
            "https://example.com/",
            "http://192.168.1.20/",
            "http://127.0.0.1.evil.example/",
            "http://localhost.evil.example/",
        ] {
            assert_eq!(
                parse_site_override(remote),
                Err(ConfigError::SiteBaseOverrideNotLoopback),
                "{remote} must be refused as a smoke override"
            );
        }

        assert_eq!(
            parse_site_override("http://127.0.0.1:1234/some/path"),
            Err(ConfigError::UnusableSiteBaseUrl)
        );
        assert!(matches!(
            parse_site_override("not a url"),
            Err(ConfigError::InvalidSiteBaseUrl(_))
        ));
    }

    #[test]
    fn download_root_override_must_be_inside_the_os_temp_dir() {
        let temp = env::temp_dir();
        let inside = temp.join(format!(
            "hentaipaw-config-test-{}-inside",
            std::process::id()
        ));
        assert!(
            is_inside_os_temp_dir(&inside),
            "a not-yet-created child of temp must be allowed"
        );
        std::fs::create_dir_all(&inside).expect("create temp test dir");
        assert!(is_inside_os_temp_dir(&inside));
        std::fs::remove_dir_all(&inside).expect("remove temp test dir");

        let outside = temp.parent().expect("temp dir has a parent").join(format!(
            "hentaipaw-config-test-{}-outside",
            std::process::id()
        ));
        assert!(!is_inside_os_temp_dir(&outside));
        assert!(!is_inside_os_temp_dir(Path::new("relative\\path")));
        assert!(!is_inside_os_temp_dir(
            &temp.join("..").join("hentaipaw-config-test-escape")
        ));
    }
}
