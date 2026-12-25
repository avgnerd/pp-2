//! Tauri-independent download engine for HentaiPaw Downloader.
//!
//! [`DownloaderEngine`] owns **Download Job** state, **Article** metadata
//! normalization, the simple viewer Flight **Slide Sequence** lookup, and
//! saving raw **Slides** into a folder. It has exactly two injected ports:
//! [`SiteTransport`] and [`ClearanceProvider`]. It does not depend on Tauri.
//!
//! Observations leave the engine as [`EngineSnapshot`] values through
//! [`DownloaderEngine::snapshot`] and [`DownloaderEngine::subscribe`].

mod article;
mod clearance;
mod engine;
mod error;
mod language;
mod model;
mod text;
mod transport;
mod viewer;

pub use clearance::{ClearanceOutcome, ClearanceProvider};
pub use engine::{DownloaderEngine, EngineConfig};
pub use error::{ConfigError, SubmitError, TransportError, TransportInitError};
pub use model::{
    ArticleMetadata, DownloadJob, EngineSnapshot, JobError, JobProgress, JobStatus, Language,
    TagRef,
};
pub use transport::{ReqwestSiteTransport, ResourceKind, SiteRequest, SiteResponse, SiteTransport};
pub use url::Url;
