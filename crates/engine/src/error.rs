use std::time::Duration;

use thiserror::Error;

/// Input rejected before a **Download Job** is created.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct SubmitError {
    pub message: String,
}

impl SubmitError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Invalid [`crate::EngineConfig`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid engine configuration: {0}")]
pub struct ConfigError(pub String);

/// Typed failures produced by a [`crate::SiteTransport`] implementation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TransportError {
    /// The site answered with `cf-mitigated: challenge`.
    #[error("the site requires a Clearance Session (challenge response)")]
    ChallengeRequired,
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

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub(crate) struct SiteLayoutError(pub String);
