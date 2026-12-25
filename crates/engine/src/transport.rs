use std::sync::Once;
use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::{HeaderMap, LOCATION, RETRY_AFTER};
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
    loopback_only: bool,
}

impl ReqwestSiteTransport {
    /// Between-read timeout for the production transport. It resets after every
    /// successful read, so a slow but progressing Slide is not cut off by a
    /// total-request deadline.
    const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);

    pub fn new() -> Result<Self, TransportInitError> {
        Self::build(false, Self::DEFAULT_READ_TIMEOUT, None)
    }

    /// Build the loopback-only transport used while `HENTAIPAW_SITE_BASE_URL`
    /// is active. Its client ignores every proxy (environment, system and
    /// explicitly configured) and every request and redirect hop is checked
    /// against the loopback predicate.
    pub fn loopback_only() -> Result<Self, TransportInitError> {
        Self::build(true, Self::DEFAULT_READ_TIMEOUT, None)
    }

    /// Build the transport with an explicit per-read timeout. Tests inject a
    /// short duration instead of waiting 30 seconds for a stalled body.
    pub fn with_read_timeout(read_timeout: Duration) -> Result<Self, TransportInitError> {
        Self::build(false, read_timeout, None)
    }

    /// Test hook: inject an explicit proxy to prove loopback mode still clears
    /// it. Production proxy selection belongs to #19; normal mode keeps the
    /// default reqwest proxy behaviour.
    #[doc(hidden)]
    pub fn with_proxy_for_tests(
        proxy: Url,
        loopback_only: bool,
    ) -> Result<Self, TransportInitError> {
        Self::build(loopback_only, Self::DEFAULT_READ_TIMEOUT, Some(proxy))
    }

    fn build(
        loopback_only: bool,
        read_timeout: Duration,
        proxy: Option<Url>,
    ) -> Result<Self, TransportInitError> {
        ensure_rustls_provider();
        let mut builder = reqwest::Client::builder()
            .user_agent(concat!("HentaiPawDownloader/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(read_timeout)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(proxy) = proxy {
            let proxy = reqwest::Proxy::all(proxy)
                .map_err(|error| TransportInitError(error.to_string()))?;
            builder = builder.proxy(proxy);
        }
        if loopback_only {
            // Clears inherited environment/system proxies as well as the
            // explicit proxy above: loopback fixtures must never be diverted.
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|error| TransportInitError(error.to_string()))?;
        Ok(Self {
            client,
            loopback_only,
        })
    }
}

#[async_trait]
impl SiteTransport for ReqwestSiteTransport {
    async fn fetch(&self, request: SiteRequest) -> Result<SiteResponse, TransportError> {
        const MAX_REDIRECTS: usize = 10;

        let mut url = request.url.clone();
        let mut redirects_followed = 0usize;
        loop {
            if !matches!(url.scheme(), "http" | "https") {
                return Err(TransportError::UnexpectedContent(format!(
                    "unsupported URL scheme in {url}"
                )));
            }
            if self.loopback_only && !is_loopback_host(&url) {
                return Err(loopback_refusal(&url, None));
            }
            let response = self
                .client
                .get(url.clone())
                .send()
                .await
                .map_err(map_request_error)?;
            let status = response.status();
            let headers = response.headers().clone();
            // A challenge can arrive with a redirect; it must be handled before
            // the Location is followed.
            if is_challenge(&headers) {
                return Err(TransportError::ChallengeRequired);
            }

            let is_redirect = matches!(
                status,
                StatusCode::MOVED_PERMANENTLY
                    | StatusCode::FOUND
                    | StatusCode::SEE_OTHER
                    | StatusCode::TEMPORARY_REDIRECT
                    | StatusCode::PERMANENT_REDIRECT
            );
            if is_redirect {
                if let Some(location) = headers.get(LOCATION) {
                    let location = location.to_str().map_err(|_| {
                        TransportError::UnexpectedContent(format!(
                            "redirect from {url} has a non-text Location header"
                        ))
                    })?;
                    let next = url.join(location.trim()).map_err(|error| {
                        TransportError::UnexpectedContent(format!(
                            "redirect Location {location:?} from {url} is not a valid URL: {error}"
                        ))
                    })?;
                    if redirects_followed >= MAX_REDIRECTS {
                        return Err(TransportError::RequestFailed(format!(
                            "too many redirects (more than {MAX_REDIRECTS}) while fetching {url}"
                        )));
                    }
                    if self.loopback_only && !is_loopback_host(&next) {
                        return Err(loopback_refusal(&next, Some(&url)));
                    }
                    redirects_followed += 1;
                    url = next;
                    continue;
                }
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
                        TransportError::RequestFailed(format!(
                            "could not read response body: {error}"
                        ))
                    }
                })?
                .to_vec();
            return Ok(SiteResponse { bytes, final_url });
        }
    }
}

/// Shared loopback-host predicate for the smoke override rule in the shell and
/// the transport's request/redirect policy.
pub fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        None => false,
    }
}

fn loopback_refusal(url: &Url, redirected_from: Option<&Url>) -> TransportError {
    let detail = match redirected_from {
        Some(from) => format!(
            "the loopback-only override refused a redirect from {from} to non-loopback URL {url}"
        ),
        None => format!("the loopback-only override refused a request to non-loopback URL {url}"),
    };
    TransportError::UnexpectedContent(detail)
}

fn is_challenge(headers: &HeaderMap) -> bool {
    headers
        .get("cf-mitigated")
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("challenge"))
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
