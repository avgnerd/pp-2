//! Tauri-independent download engine for HentaiPaw Downloader.
//!
//! [`DownloaderEngine`] owns **Download Job** state, **Article** metadata
//! normalization, the simple viewer Flight **Slide Sequence** lookup, and
//! saving raw **Slides** into a folder. It has exactly two injected ports:
//! [`SiteTransport`] and [`ClearanceProvider`]. It does not depend on Tauri.
//!
//! Observations leave the engine as [`EngineSnapshot`] values through
//! [`DownloaderEngine::snapshot`] and [`DownloaderEngine::subscribe`].

mod archive;
mod article;
mod clearance;
mod engine;
mod error;
mod intake;
mod language;
mod model;
mod naming;
mod replacement;
mod session;
mod settings;
mod sidecar;
mod staging;
mod storage;
mod text;
mod transport;
mod viewer;

pub use clearance::ClearanceProvider;
pub use engine::{DownloaderEngine, EngineConfig};
pub use error::{ConfigError, EngineError, ErrorCode, TransportError, TransportInitError};
pub use intake::{Listing, ListingKind};
pub use model::{
    AddedJob, AlreadyDownloadedArticle, ArticleMetadata, CompletedHistoryRecord, DownloadJob,
    DuplicateArticle, DuplicateReason, EngineSnapshot, JobProgress, JobStatus, Language,
    OutputMode, QueueHold, Settings, SubmissionResult, TagRef,
};
pub use session::{ClearanceSession, SiteOrigin};
pub use storage::{
    database_path, CURRENT_SCHEMA_VERSION, DATABASE_FILE_NAME, MINIMUM_SQLITE_VERSION,
};
pub use transport::{
    is_loopback_host, FetchOutcome, ReqwestSiteTransport, ResourceKind, RetryPolicy, SiteRequest,
    SiteResponse, SiteTransport, VerifiedSession,
};
pub use url::Url;
