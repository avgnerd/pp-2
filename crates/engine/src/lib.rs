//! Tauri-independent download engine for HentaiPaw Downloader.
//!
//! [`DownloaderEngine`]는 **Download Job** 상태, **Article** 메타데이터 정규화,
//! 간단한 viewer Flight **Slide Sequence** 조회, **Slide** 저장과 목록·기록·파일
//! 정리를 맡는다. 제품 경로는 [`SiteTransport`]와 [`ClearanceProvider`] 두 포트를
//! 주입받고, 시험은 [`DownloaderEngine::open_with_trash`]로 휴지통 경계
//! [`TrashBin`]을 바꿔 끼운다. Tauri에는 의존하지 않는다.
//!
//! Observations leave the engine as [`EngineSnapshot`] values through
//! [`DownloaderEngine::snapshot`] and [`DownloaderEngine::subscribe`].

mod archive;
mod article;
mod clearance;
mod cover;
mod engine;
mod error;
mod intake;
mod language;
mod listing;
mod model;
mod naming;
mod output;
mod proxy;
mod replacement;
mod request_slots;
mod session;
mod settings;
mod sidecar;
mod staging;
mod storage;
mod text;
mod transport;
mod trash;
mod trash_journal;
mod viewer;

pub use clearance::ClearanceProvider;
pub use cover::{CoverFormat, CoverImage};
pub use engine::{DownloaderEngine, EngineConfig};
pub use error::{ConfigError, EngineError, ErrorCode, TransportError, TransportInitError};
pub use intake::{Listing, ListingKind};
pub use model::{
    AddedJob, AlreadyDownloadedArticle, ArticleMetadata, CompletedHistoryRecord, DownloadJob,
    DuplicateArticle, DuplicateReason, EngineSnapshot, EngineUpdate, JobProgress, JobProgressEntry,
    JobProgressUpdate, JobStatus, Language, ListingCandidate, ListingPage, ListingSelection,
    OutputMode, QueueHold, RateLimitJobWait, RateLimitListingWait, RateLimitResolveWait,
    RateLimitState, Settings, SubmissionResult, TagRef,
};
pub use output::OutputOpener;
pub use proxy::{
    read_system_proxy_settings, ProxyEndpoint, ProxyKind, ProxyMode, ProxyResolver, ProxyRoute,
    ProxySettings, SystemProxySettings,
};
pub use session::{ClearanceSession, SiteOrigin};
pub use storage::{
    database_path, CURRENT_SCHEMA_VERSION, DATABASE_FILE_NAME, MINIMUM_SQLITE_VERSION,
};
pub use transport::{
    is_loopback_host, FetchOutcome, RateLimitWaitSnapshot, RateLimitWaiter, ReqwestSiteTransport,
    ResourceKind, RetryPolicy, SiteRequest, SiteResponse, SiteTransport, TransportGeneration,
    VerifiedSession,
};
pub use trash::{TrashBin, WindowsTrashBin};
pub use trash_journal::{trash_journal_path, TRASH_JOURNAL_FILE_NAME};
pub use url::Url;
