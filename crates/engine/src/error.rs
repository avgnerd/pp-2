use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use url::Url;

/// Invalid [`crate::EngineConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid engine configuration: {0}")]
pub struct ConfigError(pub String);

/// Typed failures produced by a [`crate::SiteTransport`] implementation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TransportError {
    /// The site answered with `cf-mitigated: challenge`.
    ///
    /// Carries the URL of the request or redirect hop that received the
    /// challenge, so callers can tell a configured-site challenge from a
    /// challenge on another origin (for example the image server).
    #[error("the site requires a Clearance Session (challenge response)")]
    ChallengeRequired(Url),
    /// The site answered HTTP 403 without a challenge header.
    #[error("the site denied access (HTTP 403)")]
    AccessDenied,
    /// Connection establishment was reset repeatedly.
    #[error("connection establishment was reset repeatedly")]
    ConnectionResetExhausted,
    /// The site answered HTTP 429.
    #[error("the site rate-limited the request (HTTP 429)")]
    RateLimited { retry_after: Option<Duration> },
    /// The requested resource does not exist.
    #[error("the requested resource was not found (HTTP 404)")]
    NotFound,
    /// A response arrived but was not the expected content.
    #[error("unexpected content: {0}")]
    UnexpectedContent(String),
    /// Any other non-success HTTP status.
    #[error("the site returned HTTP {status}")]
    HttpError { status: u16 },
    /// The request could not be completed (connection, timeout, body read).
    #[error("request failed: {0}")]
    RequestFailed(String),
}

/// The HTTP adapter could not be constructed.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("could not build the HTTP client: {0}")]
pub struct TransportInitError(pub String);

/// Closed set of stable, machine-readable error codes that reach the UI.
///
/// Serialized as snake_case strings. Adding a variant is a deliberate contract
/// change; UI translates from these codes, never from `message` text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// HTTP 404 while fetching the Article page, viewer document, or a Slide.
    NotFound,
    /// HTTP 403 without `cf-mitigated: challenge`.
    AccessDenied,
    /// HTTP 429. Carries `status` (429) and, when the header is numeric seconds, `retryAfterSeconds`.
    RateLimited,
    /// Any other non-success HTTP status. Carries `status`.
    HttpError,
    /// The request failed before an HTTP status arrived (connection, timeout, body read).
    NetworkError,
    /// A request was still challenged after a Clearance Session renewal attempt.
    ChallengeRequired,
    /// The ClearanceProvider reported that verification was dismissed.
    ClearanceRejected,
    /// The ClearanceProvider reported that verification cannot be provided.
    ClearanceUnavailable,
    /// The transport reported repeated connection-establishment resets.
    ConnectionResetExhausted,
    /// A response body was not usable content (for example, a document was not UTF-8).
    UnexpectedContent,
    /// The site layout did not match: missing metadata, missing/empty/ambiguous Slide Sequence,
    /// malformed Slide entry, or a Slide without a usable source extension.
    SiteLayoutChanged,
    /// A file-system operation failed. Carries `path`; Slide writes also carry `slideIndex`.
    IoError,
    /// The engine could not build a document URL from the configured site base URL.
    ConfigurationError,
    /// A download root in Settings was not an absolute path. Carries `path`.
    DownloadRootNotAbsolute,
    /// A download root in Settings exists but is not a folder (it is a file). Carries `path`.
    DownloadRootNotAFolder,
    /// A download root's drive or parent folder cannot be reached or created. Carries `path`.
    DownloadRootUnavailable,
    /// A download root exists but a probe file could not be written and removed there. Carries `path`.
    DownloadRootNotWritable,
    /// SQLite persistence failed. Carries `path` when the database location is known.
    StorageError,
    /// Defensive failure: a Download Job disappeared before its worker started.
    InternalError,
}

/// Structured error stored on a failed Download Job, or returned when an engine
/// operation itself fails.
///
/// `code` and English `message` are always present. Optional detail fields are
/// omitted from JSON when they do not apply:
///
/// - `status`: HTTP response status, for HTTP-derived codes
/// - `path`: file-system path, for `io_error`
/// - `retryAfterSeconds`: numeric `Retry-After` hint, for `rate_limited`
/// - `slideIndex`: 1-based position in the Slide Sequence when the error concerns a specific Slide
#[derive(Debug, Clone, PartialEq, Eq, Error, Serialize, Deserialize)]
#[error("{message}")]
#[serde(rename_all = "camelCase")]
pub struct EngineError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slide_index: Option<u32>,
}

impl EngineError {
    /// 주어진 코드와 메시지로 선택적 세부 필드가 없는 [`EngineError`]를 만든다.
    /// 셸처럼 엔진 밖에서 사용자에게 보여 줄 구조화 오류를 만들 때 쓴다.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            status: None,
            path: None,
            retry_after_seconds: None,
            slide_index: None,
        }
    }

    pub(crate) fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    pub(crate) fn with_path(mut self, path: impl Into<String>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub(crate) fn with_retry_after_seconds(mut self, seconds: u64) -> Self {
        self.retry_after_seconds = Some(seconds);
        self
    }

    pub(crate) fn with_slide_index(mut self, slide_index: u32) -> Self {
        self.slide_index = Some(slide_index);
        self
    }

    pub(crate) fn with_optional_slide_index(mut self, slide_index: Option<u32>) -> Self {
        self.slide_index = slide_index;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub(crate) struct SiteLayoutError {
    pub message: String,
    pub slide_index: Option<u32>,
}

impl SiteLayoutError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            slide_index: None,
        }
    }

    pub(crate) fn for_slide(slide_index: u32, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            slide_index: Some(slide_index),
        }
    }
}
