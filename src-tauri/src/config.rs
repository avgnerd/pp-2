use std::env;
use std::path::{Path, PathBuf};

use hentaipaw_engine::{is_loopback_host, EngineConfig, Url};
use thiserror::Error;

/// Folder under `%LOCALAPPDATA%` that holds all application state.
pub const APP_DATA_DIR_NAME: &str = "hentaipaw-downloader";
/// WebView2 user-data directory inside the data root.
pub const WEBVIEW_DATA_DIR_NAME: &str = "ui";
/// 인증 창 전용 WebView2 user-data 디렉터리 이름. 메인 창의 `ui`와 분리한다.
pub const CLEARANCE_DATA_DIR_NAME: &str = "clearance";
/// Default folder under the user's Downloads folder for raw Slides.
pub const DEFAULT_DOWNLOAD_DIR_NAME: &str = "HentaiPaw Downloader";
pub const DEFAULT_SITE_BASE_URL: &str = "https://hentaipaw.com/";

/// Smoke/development-only override for the site origin.
///
/// Production uses `https://hentaipaw.com/`. The override lets the built
/// executable run against the local fixture server without ever contacting the
/// live site. It accepts loopback origins only (`127.0.0.1`, `::1`, `localhost`),
/// so the released app cannot be redirected to a remote host through its
/// environment. While it is active the engine also refuses non-loopback
/// requests and redirect hops.
pub const SITE_BASE_URL_ENV: &str = "HENTAIPAW_SITE_BASE_URL";

/// Smoke/development-only override for the default download root.
///
/// Production defaults to `<Downloads>\HentaiPaw Downloader`. The user can
/// choose a download root in Settings, and a saved setting wins over this
/// default. The override only replaces the default; it exists for smoke tests
/// and local fixture runs and accepts only absolute paths inside the OS temp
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
    #[error("{SITE_BASE_URL_ENV} may only override the site origin with a loopback URL (127.0.0.1, ::1, or localhost)")]
    SiteBaseOverrideNotLoopback,
    #[error(transparent)]
    EngineConfig(#[from] hentaipaw_engine::ConfigError),
}

/// The process inputs that configuration resolution depends on.
///
/// Production fills this from the process environment in
/// [`ConfigInputs::from_process`] and passes it to [`AppConfig::resolve`].
/// Tests build it from controlled values and call the same `resolve` function
/// without mutating the process environment.
#[derive(Debug, Clone)]
pub struct ConfigInputs {
    /// `LOCALAPPDATA` if set, otherwise the OS local app data folder.
    pub local_app_data: Option<PathBuf>,
    /// The user's Downloads folder, used when no download-root override is set.
    pub downloads_dir: Option<PathBuf>,
    /// OS temp directory that bounds `HENTAIPAW_DOWNLOAD_ROOT`.
    pub temp_dir: PathBuf,
    /// `HENTAIPAW_SITE_BASE_URL`; blank values mean "no override".
    pub site_base_url: Option<String>,
    /// `HENTAIPAW_DOWNLOAD_ROOT`; blank values mean "no override".
    pub download_root: Option<PathBuf>,
}

impl ConfigInputs {
    pub fn from_process() -> Self {
        Self {
            local_app_data: env::var_os(LOCAL_APP_DATA_ENV)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(dirs::data_local_dir),
            downloads_dir: dirs::download_dir(),
            temp_dir: env::temp_dir(),
            site_base_url: env::var(SITE_BASE_URL_ENV)
                .ok()
                .filter(|value| !value.trim().is_empty()),
            download_root: env::var_os(DOWNLOAD_ROOT_ENV)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from),
        }
    }
}

/// Resolved application paths and the configured site origin.
#[derive(Debug, Clone)]
pub struct AppConfig {
    /// `%LOCALAPPDATA%\hentaipaw-downloader` unless `LOCALAPPDATA` is overridden
    /// for the process (smoke tests do this to isolate the profile).
    pub data_root: PathBuf,
    /// `<data_root>\ui`, passed to the Rust-built main window as WebView2's data directory.
    pub webview_data_dir: PathBuf,
    /// `<data_root>\clearance`, passed to the clearance window as WebView2's data
    /// directory. 메인 창의 `ui` 프로필과 분리되어 인증 창의 WebView2 저장소가
    /// 메인 화면 프로필과 섞이지 않는다.
    pub clearance_data_dir: PathBuf,
    /// Validated engine configuration (origin shape and download root). A
    /// resolved `AppConfig` is always usable by `DownloaderEngine`.
    pub engine_config: EngineConfig,
    /// True only when `HENTAIPAW_SITE_BASE_URL` is active. Selects the
    /// loopback-only `ReqwestSiteTransport`, which ignores every proxy and
    /// refuses non-loopback requests and redirect hops itself.
    pub loopback_only: bool,
}

impl AppConfig {
    /// Single configuration resolver called directly by startup and by its tests.
    pub(crate) fn resolve(inputs: &ConfigInputs) -> Result<Self, ConfigError> {
        let local_app_data = inputs
            .local_app_data
            .clone()
            .ok_or(ConfigError::MissingLocalAppData)?;
        if !local_app_data.is_absolute() {
            return Err(ConfigError::LocalAppDataNotAbsolute(local_app_data));
        }
        let data_root = local_app_data.join(APP_DATA_DIR_NAME);
        let webview_data_dir = data_root.join(WEBVIEW_DATA_DIR_NAME);
        let clearance_data_dir = data_root.join(CLEARANCE_DATA_DIR_NAME);

        let download_root = match &inputs.download_root {
            Some(path) => {
                if !path.is_absolute() {
                    return Err(ConfigError::RelativeDownloadRoot(path.clone()));
                }
                if !is_inside_temp_dir(path, &inputs.temp_dir) {
                    return Err(ConfigError::DownloadRootOutsideTemp(path.clone()));
                }
                path.clone()
            }
            None => inputs
                .downloads_dir
                .as_ref()
                .ok_or(ConfigError::MissingDownloadsFolder)?
                .join(DEFAULT_DOWNLOAD_DIR_NAME),
        };

        let (site_base_url, loopback_only) = match inputs
            .site_base_url
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            Some(raw) => {
                let url = Url::parse(raw)
                    .map_err(|error| ConfigError::InvalidSiteBaseUrl(error.to_string()))?;
                if !is_loopback_host(&url) {
                    return Err(ConfigError::SiteBaseOverrideNotLoopback);
                }
                (url, true)
            }
            None => {
                let url = Url::parse(DEFAULT_SITE_BASE_URL)
                    .map_err(|error| ConfigError::InvalidSiteBaseUrl(error.to_string()))?;
                (url, false)
            }
        };
        let engine_config =
            EngineConfig::new(site_base_url, download_root).map_err(ConfigError::EngineConfig)?;

        Ok(Self {
            data_root,
            webview_data_dir,
            clearance_data_dir,
            engine_config,
            loopback_only,
        })
    }
}

/// True when `path` resolves inside the configured temp directory. Non-existent
/// tail components are appended to the canonicalized closest existing ancestor,
/// so `..` segments and junctions in the existing prefix are resolved before
/// the containment check.
fn is_inside_temp_dir(path: &Path, temp_dir: &Path) -> bool {
    let Ok(temp_root) = temp_dir.canonicalize() else {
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

    fn base_inputs(temp_dir: &Path) -> ConfigInputs {
        ConfigInputs {
            local_app_data: Some(temp_dir.join("localappdata")),
            downloads_dir: Some(temp_dir.join("user-downloads")),
            temp_dir: temp_dir.to_path_buf(),
            site_base_url: None,
            download_root: None,
        }
    }

    #[test]
    fn defaults_resolve_production_paths_and_origin() {
        let local_app_data = PathBuf::from(r"C:\Users\smoke\AppData\Local");
        let downloads_dir = PathBuf::from(r"C:\Users\smoke\Downloads");
        let config = AppConfig::resolve(&ConfigInputs {
            local_app_data: Some(local_app_data.clone()),
            downloads_dir: Some(downloads_dir.clone()),
            temp_dir: env::temp_dir(),
            site_base_url: None,
            download_root: None,
        })
        .expect("production defaults resolve");

        assert_eq!(
            config.data_root,
            local_app_data.join("hentaipaw-downloader")
        );
        assert_eq!(config.webview_data_dir, config.data_root.join("ui"));
        assert_eq!(
            config.clearance_data_dir,
            config.data_root.join("clearance")
        );
        assert_ne!(config.clearance_data_dir, config.webview_data_dir);
        assert_eq!(
            config.engine_config.download_root(),
            downloads_dir.join("HentaiPaw Downloader")
        );
        assert_eq!(
            config.engine_config.site_base_url().as_str(),
            "https://hentaipaw.com/"
        );
        assert!(!config.loopback_only);
    }

    #[test]
    fn loopback_site_overrides_are_accepted_and_enable_loopback_only() {
        let temp = tempfile::tempdir().expect("tempdir");
        for url in [
            "http://127.0.0.1:48777/",
            "http://localhost:1420/",
            "http://[::1]:18888/",
        ] {
            let mut inputs = base_inputs(temp.path());
            inputs.site_base_url = Some(url.to_string());
            let override_downloads = temp.path().join("smoke-downloads");
            inputs.download_root = Some(override_downloads.clone());

            let config = AppConfig::resolve(&inputs).expect("loopback override accepted");
            assert_eq!(config.engine_config.site_base_url().as_str(), url);
            assert!(config.loopback_only, "{url} is the active smoke override");
            assert_eq!(config.engine_config.download_root(), override_downloads);
            assert_eq!(
                config.data_root,
                temp.path()
                    .join("localappdata")
                    .join("hentaipaw-downloader")
            );
            assert_eq!(config.webview_data_dir, config.data_root.join("ui"));
            assert_eq!(
                config.clearance_data_dir,
                config.data_root.join("clearance")
            );
        }
    }

    #[test]
    fn non_loopback_site_overrides_are_rejected() {
        let temp = tempfile::tempdir().expect("tempdir");
        for url in [
            "https://hentaipaw.com/",
            "https://example.com/",
            "http://192.168.1.20/",
            "http://127.0.0.1.evil.example/",
            "http://localhost.evil.example/",
        ] {
            let mut inputs = base_inputs(temp.path());
            inputs.site_base_url = Some(url.to_string());
            assert_eq!(
                AppConfig::resolve(&inputs).expect_err(url),
                ConfigError::SiteBaseOverrideNotLoopback,
                "{url} must be refused as a smoke override"
            );
        }

        let mut inputs = base_inputs(temp.path());
        inputs.site_base_url = Some("not a url".to_string());
        assert!(matches!(
            AppConfig::resolve(&inputs),
            Err(ConfigError::InvalidSiteBaseUrl(_))
        ));
    }

    #[test]
    fn validated_engine_config_is_built_while_resolving_configuration() {
        let temp = tempfile::tempdir().expect("tempdir");
        for invalid in [
            "http://127.0.0.1:48777/articles/not-an-origin",
            "http://127.0.0.1:48777/?query=1",
            "http://127.0.0.1:48777/#fragment",
            "ftp://127.0.0.1:48777/",
        ] {
            let mut inputs = base_inputs(temp.path());
            inputs.site_base_url = Some(invalid.to_string());
            let error = AppConfig::resolve(&inputs).expect_err(invalid);
            assert!(
                matches!(error, ConfigError::EngineConfig(_)),
                "{invalid}: origin validation must come from EngineConfig::new, got {error:?}"
            );
        }

        let mut inputs = base_inputs(temp.path());
        inputs.site_base_url = Some("http://127.0.0.1:48777/".to_string());
        let config = AppConfig::resolve(&inputs).expect("valid loopback origin resolves");
        assert_eq!(
            config.engine_config.site_base_url().as_str(),
            "http://127.0.0.1:48777/"
        );
        assert_eq!(
            config.engine_config.download_root(),
            temp.path()
                .join("user-downloads")
                .join("HentaiPaw Downloader")
        );
        assert!(config.loopback_only);
    }

    #[test]
    fn download_root_override_must_be_absolute_and_inside_the_configured_temp_dir() {
        let temp = tempfile::tempdir().expect("tempdir");
        let other = tempfile::tempdir().expect("outside tempdir");
        let local_app_data = temp.path().join("localappdata");
        let downloads_dir = temp.path().join("user-downloads");
        let base = ConfigInputs {
            local_app_data: Some(local_app_data.clone()),
            downloads_dir: Some(downloads_dir.clone()),
            temp_dir: temp.path().to_path_buf(),
            site_base_url: None,
            download_root: None,
        };

        let mut inside = base.clone();
        inside.download_root = Some(temp.path().join("smoke-downloads").join("nested"));
        let config =
            AppConfig::resolve(&inside).expect("a not-yet-created child of temp is allowed");
        assert_eq!(
            config.engine_config.download_root(),
            temp.path().join("smoke-downloads").join("nested")
        );

        let mut outside = base.clone();
        outside.download_root = Some(other.path().join("downloads"));
        assert_eq!(
            AppConfig::resolve(&outside).expect_err("outside temp"),
            ConfigError::DownloadRootOutsideTemp(other.path().join("downloads"))
        );

        let mut escaping = base.clone();
        escaping.download_root = Some(temp.path().join("..").join("hentaipaw-escape"));
        assert!(matches!(
            AppConfig::resolve(&escaping),
            Err(ConfigError::DownloadRootOutsideTemp(_))
        ));

        let mut relative = base.clone();
        relative.download_root = Some(PathBuf::from(r"relative\downloads"));
        assert_eq!(
            AppConfig::resolve(&relative).expect_err("relative download root"),
            ConfigError::RelativeDownloadRoot(PathBuf::from(r"relative\downloads"))
        );

        // Without an override the configured Downloads folder is used.
        assert_eq!(
            AppConfig::resolve(&base)
                .unwrap()
                .engine_config
                .download_root(),
            downloads_dir.join("HentaiPaw Downloader")
        );
    }

    #[test]
    fn missing_or_relative_inputs_fail_resolution() {
        let temp = tempfile::tempdir().expect("tempdir");

        let mut missing_local = base_inputs(temp.path());
        missing_local.local_app_data = None;
        assert_eq!(
            AppConfig::resolve(&missing_local).expect_err("missing LOCALAPPDATA"),
            ConfigError::MissingLocalAppData
        );

        let mut relative_local = base_inputs(temp.path());
        relative_local.local_app_data = Some(PathBuf::from(r"relative\localappdata"));
        assert_eq!(
            AppConfig::resolve(&relative_local).expect_err("relative LOCALAPPDATA"),
            ConfigError::LocalAppDataNotAbsolute(PathBuf::from(r"relative\localappdata"))
        );

        let mut missing_downloads = base_inputs(temp.path());
        missing_downloads.downloads_dir = None;
        assert_eq!(
            AppConfig::resolve(&missing_downloads).expect_err("missing Downloads folder"),
            ConfigError::MissingDownloadsFolder
        );
    }
}
