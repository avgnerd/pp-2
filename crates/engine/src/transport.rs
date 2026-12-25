use std::sync::Once;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{HeaderMap, RETRY_AFTER};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::error::{TransportError, TransportInitError};

/// Distinguishes site documents from **Slide** downloads at the transport boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResourceKind {
    Document,
    Slide,
}

/// One fetch through a [`SiteTransport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteRequest {
    pub url: Url,
    pub kind: ResourceKind,
}

impl SiteRequest {
    pub fn document(url: Url) -> Self {
        Self {
            url,
            kind: ResourceKind::Document,
        }
    }

    pub fn slide(url: Url) -> Self {
        Self {
            url,
            kind: ResourceKind::Slide,
        }
    }
}

/// Successful response body and the URL it was finally served from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SiteResponse {
    pub bytes: Vec<u8>,
    pub final_url: Url,
}

/// Port for fetching documents and **Slides**.
///
/// The engine never assumes that a **Slide** shares the configured site origin:
/// every **Slide** is fetched from the absolute URL found in the **Slide Sequence**.
#[async_trait]
pub trait SiteTransport: Send + Sync {
    async fn fetch(&self, request: SiteRequest) -> Result<SiteResponse, TransportError>;
}

static INSTALL_RUSTLS_PROVIDER: Once = Once::new();

fn ensure_rustls_provider() {
    INSTALL_RUSTLS_PROVIDER.call_once(|| {
        // reqwest is built with `rustls-no-provider`, so the process picks the
        // crypto provider explicitly. `ring` avoids a NASM dependency on Windows.
        // rustls 0.23.48+ deprecates this ring constructor only because it lacks
        // post-quantum algorithms; ring is still the chosen provider for this app.
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Production [`SiteTransport`] backed by `reqwest` and `rustls` (`ring`).
pub struct ReqwestSiteTransport {
    client: reqwest::Client,
}

impl ReqwestSiteTransport {
    /// Between-read timeout for the production transport. It resets after every
    /// successful read, so a slow but progressing Slide is not cut off by a
    /// total-request deadline.
    const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);

    pub fn new() -> Result<Self, TransportInitError> {
        Self::with_read_timeout(Self::DEFAULT_READ_TIMEOUT)
    }

    /// Build the transport with an explicit per-read timeout. Tests inject a
    /// short duration instead of waiting 30 seconds for a stalled body.
    pub fn with_read_timeout(read_timeout: Duration) -> Result<Self, TransportInitError> {
        ensure_rustls_provider();
        let client = reqwest::Client::builder()
            .user_agent(concat!("HentaiPawDownloader/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(read_timeout)
            .build()
            .map_err(|error| TransportInitError(error.to_string()))?;
        Ok(Self { client })
    }
}

#[async_trait]
impl SiteTransport for ReqwestSiteTransport {
    async fn fetch(&self, request: SiteRequest) -> Result<SiteResponse, TransportError> {
        if !matches!(request.url.scheme(), "http" | "https") {
            return Err(TransportError::UnexpectedContent(format!(
                "unsupported URL scheme in {}",
                request.url
            )));
        }
        let response = self
            .client
            .get(request.url.clone())
            .send()
            .await
            .map_err(map_request_error)?;
        let status = response.status();
        let headers = response.headers().clone();
        if is_challenge(&headers) {
            return Err(TransportError::ChallengeRequired);
        }
        if status == StatusCode::FORBIDDEN {
            return Err(TransportError::AccessDenied);
        }
        if status == StatusCode::NOT_FOUND {
            return Err(TransportError::NotFound);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            return Err(TransportError::RateLimited {
                retry_after: parse_retry_after(&headers),
            });
        }
        if !status.is_success() {
            return Err(TransportError::HttpError {
                status: status.as_u16(),
            });
        }
        if status != StatusCode::OK {
            return Err(TransportError::UnexpectedContent(format!(
                "the server returned HTTP {status} instead of 200 OK"
            )));
        }
        let final_url = response.url().clone();
        let bytes = response
            .bytes()
            .await
            .map_err(|error| {
                if error.is_timeout() {
                    TransportError::RequestFailed(format!(
                        "timed out while reading the response body: {error}"
                    ))
                } else {
                    TransportError::RequestFailed(format!("could not read response body: {error}"))
                }
            })?
            .to_vec();
        Ok(SiteResponse { bytes, final_url })
    }
}

fn is_challenge(headers: &HeaderMap) -> bool {
    headers
        .get("cf-mitigated")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("challenge"))
}

fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .map(Duration::from_secs)
}

fn map_request_error(error: reqwest::Error) -> TransportError {
    if error.is_timeout() {
        TransportError::RequestFailed(format!("request timed out: {error}"))
    } else if error.is_connect() {
        TransportError::RequestFailed(format!("could not connect: {error}"))
    } else {
        TransportError::RequestFailed(error.to_string())
    }
}
