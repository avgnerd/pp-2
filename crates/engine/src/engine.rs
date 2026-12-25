use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use url::Url;

use crate::article::parse_article_metadata;
use crate::clearance::{ClearanceOutcome, ClearanceProvider};
use crate::error::{ConfigError, EngineError, ErrorCode, SiteLayoutError, TransportError};
use crate::model::{DownloadJob, EngineSnapshot, JobProgress, JobStatus};
use crate::transport::{is_loopback_url, SiteRequest, SiteResponse, SiteTransport};
use crate::viewer::parse_slide_sequence;

/// Configuration injected into [`DownloaderEngine`].
///
/// `site_base_url` is the origin that serves Article and viewer documents.
/// `download_root` is the folder **Download Jobs** save into; tests inject a
/// temporary directory so they never write under the user's Downloads folder.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    site_base_url: Url,
    download_root: PathBuf,
    loopback_only: bool,
}

impl EngineConfig {
    pub fn new(site_base_url: Url, download_root: impl Into<PathBuf>) -> Result<Self, ConfigError> {
        if !matches!(site_base_url.scheme(), "http" | "https") {
            return Err(ConfigError(
                "site base URL must use http or https".to_string(),
            ));
        }
        if site_base_url.host_str().is_none() {
            return Err(ConfigError("site base URL must include a host".to_string()));
        }
        if !matches!(site_base_url.path(), "" | "/") {
            return Err(ConfigError(
                "site base URL must be an origin without a path".to_string(),
            ));
        }
        if site_base_url.query().is_some() || site_base_url.fragment().is_some() {
            return Err(ConfigError(
                "site base URL must not include a query or fragment".to_string(),
            ));
        }
        let download_root = download_root.into();
        if download_root.as_os_str().is_empty() {
            return Err(ConfigError("download root must not be empty".to_string()));
        }
        Ok(Self {
            site_base_url,
            download_root,
            loopback_only: false,
        })
    }

    /// Refuse every request and every redirect hop that leaves loopback. Set
    /// by the shell only while the `HENTAIPAW_SITE_BASE_URL` smoke override is
    /// active; normal mode keeps following Slides and redirects wherever the
    /// site points.
    pub fn with_loopback_only(mut self) -> Self {
        self.loopback_only = true;
        self
    }

    pub fn site_base_url(&self) -> &Url {
        &self.site_base_url
    }

    pub fn download_root(&self) -> &Path {
        &self.download_root
    }
}

/// Tauri-independent download engine.
///
/// It has exactly two injected ports: [`SiteTransport`] and [`ClearanceProvider`].
/// Observations flow out through [`DownloaderEngine::snapshot`] and
/// [`DownloaderEngine::subscribe`] rather than through a third port.
#[derive(Clone)]
pub struct DownloaderEngine {
    inner: Arc<Inner>,
}

struct Inner {
    config: EngineConfig,
    transport: Arc<dyn SiteTransport>,
    clearance: Arc<dyn ClearanceProvider>,
    state: Mutex<State>,
    snapshot_tx: watch::Sender<EngineSnapshot>,
}

struct State {
    revision: u64,
    next_job_number: u64,
    jobs: Vec<DownloadJob>,
}

impl DownloaderEngine {
    pub fn new(
        config: EngineConfig,
        transport: Arc<dyn SiteTransport>,
        clearance: Arc<dyn ClearanceProvider>,
    ) -> Self {
        let (snapshot_tx, _initial_receiver) = watch::channel(EngineSnapshot {
            revision: 0,
            jobs: Vec::new(),
        });
        Self {
            inner: Arc::new(Inner {
                config,
                transport,
                clearance,
                state: Mutex::new(State {
                    revision: 0,
                    next_job_number: 0,
                    jobs: Vec::new(),
                }),
                snapshot_tx,
            }),
        }
    }

    /// Latest complete view of all **Download Jobs**.
    pub fn snapshot(&self) -> EngineSnapshot {
        self.inner.snapshot_tx.borrow().clone()
    }

    /// Subscribe to ordered snapshots. Every observed snapshot has a strictly
    /// larger `revision` than the previous one.
    pub fn subscribe(&self) -> watch::Receiver<EngineSnapshot> {
        self.inner.snapshot_tx.subscribe()
    }

    /// Validate one `/articles/{id}` URL, create a queued **Download Job**, and
    /// start resolving and downloading it in the background.
    ///
    /// Rejected input is a structured [`EngineError`] with
    /// [`ErrorCode::InvalidArticleUrl`]. Must be called from within a Tokio runtime.
    pub async fn submit_article_url(&self, input: &str) -> Result<DownloadJob, EngineError> {
        let article_id = parse_article_input(input, &self.inner.config.site_base_url)?;
        let source_url = self
            .inner
            .article_url(article_id)
            .map_err(configuration_error)?;
        let (job, job_id) = self.inner.create_job(article_id, source_url);
        tokio::spawn(run_job(Arc::clone(&self.inner), job_id));
        Ok(job)
    }
}

impl Inner {
    fn create_job(&self, article_id: u64, source_url: Url) -> (DownloadJob, String) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        state.next_job_number += 1;
        let job_id = format!("job-{}", state.next_job_number);
        let job = DownloadJob {
            id: job_id.clone(),
            article_id,
            source_url,
            status: JobStatus::Queued,
            progress: JobProgress::default(),
            metadata: None,
            output_folder: None,
            error: None,
        };
        state.jobs.push(job.clone());
        self.publish_locked(&mut state);
        drop(state);
        (job, job_id)
    }

    fn update_job<F: FnOnce(&mut DownloadJob)>(&self, job_id: &str, mutate: F) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
            return;
        };
        mutate(job);
        self.publish_locked(&mut state);
    }

    /// The state mutex must remain held until `send_replace` returns so that
    /// snapshots are published in revision order and the latest publication
    /// always matches the mutated state.
    fn publish_locked(&self, state: &mut State) {
        state.revision += 1;
        let snapshot = EngineSnapshot {
            revision: state.revision,
            jobs: state.jobs.clone(),
        };
        self.snapshot_tx.send_replace(snapshot);
    }

    fn job(&self, job_id: &str) -> Option<DownloadJob> {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .jobs
            .iter()
            .find(|job| job.id == job_id)
            .cloned()
    }

    fn article_url(&self, article_id: u64) -> Result<Url, String> {
        self.config
            .site_base_url
            .join(&format!("/articles/{article_id}"))
            .map_err(|error| {
                format!(
                    "Could not build the Article URL from the configured site base URL: {error}"
                )
            })
    }

    fn viewer_url(&self, article_id: u64) -> Result<Url, String> {
        self.config
            .site_base_url
            .join(&format!("/viewer?articleId={article_id}&page=1"))
            .map_err(|error| {
                format!("Could not build the viewer URL from the configured site base URL: {error}")
            })
    }
}

fn parse_article_input(input: &str, site_base_url: &Url) -> Result<u64, EngineError> {
    const MAX_JAVASCRIPT_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(invalid_article_url(
            "Paste one Article URL to start a Download Job, for example https://hentaipaw.com/articles/123.",
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        invalid_article_url(
            "That is not a valid URL. Paste one Article URL such as https://hentaipaw.com/articles/123.",
        )
    })?;
    let example = site_base_url
        .join("/articles/123")
        .map(|url| url.to_string())
        .unwrap_or_else(|_| "https://hentaipaw.com/articles/123".to_string());
    let same_origin = parsed.scheme() == site_base_url.scheme()
        && parsed.host_str() == site_base_url.host_str()
        && parsed.port_or_known_default() == site_base_url.port_or_known_default();
    if !same_origin {
        return Err(invalid_article_url(format!(
            "Only Article URLs on {} are supported. Paste one Article URL such as {example}.",
            site_base_url.host_str().unwrap_or("the configured site")
        )));
    }
    let segments = parsed
        .path_segments()
        .map(|segments| segments.collect::<Vec<_>>())
        .unwrap_or_default();
    let article_id = match segments.as_slice() {
        ["articles", raw] | ["articles", raw, ""] => {
            raw.parse::<u64>()
                .ok()
                .filter(|article_id| *article_id > 0 && *article_id <= MAX_JAVASCRIPT_SAFE_INTEGER)
        }
        _ => None,
    };
    article_id.ok_or_else(|| {
        invalid_article_url(format!(
            "Only one Article URL in the form {example} is supported right now. Paste one Article URL such as {example}."
        ))
    })
}

fn invalid_article_url(message: impl Into<String>) -> EngineError {
    EngineError::new(ErrorCode::InvalidArticleUrl, message)
}

async fn run_job(inner: Arc<Inner>, job_id: String) {
    if let Err(error) = execute_job(&inner, &job_id).await {
        inner.update_job(&job_id, |job| {
            job.status = JobStatus::Failed;
            job.error = Some(error);
        });
    }
}

async fn execute_job(inner: &Inner, job_id: &str) -> Result<(), EngineError> {
    let Some(initial) = inner.job(job_id) else {
        return Err(EngineError::new(
            ErrorCode::InternalError,
            format!("Download Job {job_id} disappeared before it started."),
        ));
    };
    let article_id = initial.article_id;

    inner.update_job(job_id, |job| {
        job.status = JobStatus::Resolving;
        job.error = None;
    });

    let article_url = inner.article_url(article_id).map_err(configuration_error)?;
    let article_response = fetch_with_clearance(
        inner,
        SiteRequest::document(article_url).with_loopback_only(inner.config.loopback_only),
        "Article page",
        None,
    )
    .await?;
    let article_html = decode_html(&article_response.bytes, "Article page")?;
    let metadata = parse_article_metadata(&article_html, article_id, &article_response.final_url)
        .map_err(site_layout_job_error)?;
    inner.update_job(job_id, |job| {
        job.metadata = Some(metadata);
    });

    let viewer_url = inner.viewer_url(article_id).map_err(configuration_error)?;
    let viewer_response = fetch_with_clearance(
        inner,
        SiteRequest::document(viewer_url).with_loopback_only(inner.config.loopback_only),
        "viewer document",
        None,
    )
    .await?;
    let viewer_html = decode_html(&viewer_response.bytes, "viewer document")?;
    let slide_urls =
        parse_slide_sequence(&viewer_html, article_id).map_err(site_layout_job_error)?;
    let filenames = slide_filenames(&slide_urls)?;
    let total = u32::try_from(slide_urls.len()).map_err(|_| {
        EngineError::new(
            ErrorCode::SiteLayoutChanged,
            format!(
                "The Slide Sequence has too many Slides to number ({})",
                slide_urls.len()
            ),
        )
    })?;

    let folder = inner.config.download_root.join(article_id.to_string());
    std::fs::create_dir_all(&folder).map_err(|error| {
        io_error(format!(
            "Could not create the output folder {}: {error}",
            folder.display()
        ))
        .with_path(folder.to_string_lossy())
    })?;
    inner.update_job(job_id, |job| {
        job.status = JobStatus::Downloading;
        job.progress = JobProgress {
            completed: 0,
            total: Some(total),
        };
        job.output_folder = Some(folder.clone());
    });

    for (index, (url, filename)) in slide_urls.iter().zip(filenames.iter()).enumerate() {
        let position = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let label = format!("Slide {position} ({url})");
        let slide = fetch_with_clearance(
            inner,
            SiteRequest::slide(url.clone()).with_loopback_only(inner.config.loopback_only),
            &label,
            Some(position),
        )
        .await?;
        accept_slide_body(position, url, &slide.bytes)?;
        let target = folder.join(filename);
        std::fs::write(&target, &slide.bytes).map_err(|error| {
            io_error(format!(
                "Could not write Slide {} to {}: {error}",
                position,
                target.display()
            ))
            .with_path(target.to_string_lossy())
            .with_slide_index(position)
        })?;
        let completed = position;
        inner.update_job(job_id, |job| {
            job.progress.completed = completed;
        });
    }

    inner.update_job(job_id, |job| {
        job.status = JobStatus::Completed;
        job.progress.completed = total;
        job.progress.total = Some(total);
        job.error = None;
    });
    Ok(())
}

async fn fetch_with_clearance(
    inner: &Inner,
    request: SiteRequest,
    label: &str,
    slide_index: Option<u32>,
) -> Result<SiteResponse, EngineError> {
    if request.loopback_only && !is_loopback_url(&request.url) {
        return Err(loopback_policy_error(&request.url, label, slide_index));
    }
    match inner.transport.fetch(request.clone()).await {
        Ok(response) => Ok(response),
        Err(TransportError::ChallengeRequired) => match inner.clearance.provide_clearance().await {
            ClearanceOutcome::Renewed => inner
                .transport
                .fetch(request)
                .await
                .map_err(|error| transport_engine_error(error, label, slide_index)),
            ClearanceOutcome::Dismissed => Err(EngineError::new(
                ErrorCode::ClearanceRejected,
                "Clearance rejected: verification was dismissed before it completed.",
            )
            .with_optional_slide_index(slide_index)),
            ClearanceOutcome::Unavailable => Err(EngineError::new(
                ErrorCode::ClearanceUnavailable,
                "Clearance unavailable: this Article needs a Clearance Session, and verification is not available yet.",
            )
            .with_optional_slide_index(slide_index)),
        },
        Err(error) => Err(transport_engine_error(error, label, slide_index)),
    }
}

fn loopback_policy_error(url: &Url, label: &str, slide_index: Option<u32>) -> EngineError {
    EngineError::new(
        ErrorCode::UnexpectedContent,
        format!("Loopback-only override refused the {label}: {url} is not a loopback URL."),
    )
    .with_optional_slide_index(slide_index)
}

fn transport_engine_error(
    error: TransportError,
    label: &str,
    slide_index: Option<u32>,
) -> EngineError {
    let error = match error {
        TransportError::ChallengeRequired => EngineError::new(
            ErrorCode::ChallengeRequired,
            format!("The site requires a Clearance Session for the {label} (challenge response)."),
        ),
        TransportError::AccessDenied => EngineError::new(
            ErrorCode::AccessDenied,
            format!("The site denied access to the {label} (HTTP 403)."),
        )
        .with_status(403),
        TransportError::ConnectionResetExhausted => EngineError::new(
            ErrorCode::ConnectionResetExhausted,
            format!(
                "The connection was reset repeatedly while fetching the {label}. Check your network or proxy and try again."
            ),
        ),
        TransportError::RateLimited { retry_after } => {
            let error = EngineError::new(
                ErrorCode::RateLimited,
                match retry_after {
                    Some(delay) => format!(
                        "The site rate-limited the request for the {label} (HTTP 429; retry after {}s).",
                        delay.as_secs()
                    ),
                    None => format!("The site rate-limited the request for the {label} (HTTP 429)."),
                },
            )
            .with_status(429);
            match retry_after {
                Some(delay) => error.with_retry_after_seconds(delay.as_secs()),
                None => error,
            }
        }
        TransportError::NotFound => EngineError::new(
            ErrorCode::NotFound,
            format!("The {label} was not found (HTTP 404)."),
        )
        .with_status(404),
        TransportError::UnexpectedContent(detail) => EngineError::new(
            ErrorCode::UnexpectedContent,
            format!("Unexpected content for the {label}: {detail}"),
        ),
        TransportError::HttpError { status } => EngineError::new(
            ErrorCode::HttpError,
            format!("The site returned HTTP {status} for the {label}."),
        )
        .with_status(status),
        TransportError::RequestFailed(detail) => EngineError::new(
            ErrorCode::NetworkError,
            format!("Could not fetch the {label}: {detail}"),
        ),
    };
    error.with_optional_slide_index(slide_index)
}

fn configuration_error(message: String) -> EngineError {
    EngineError::new(ErrorCode::ConfigurationError, message)
}

fn site_layout_job_error(error: SiteLayoutError) -> EngineError {
    EngineError::new(
        ErrorCode::SiteLayoutChanged,
        format!("The page layout could not be read: {}", error.message),
    )
    .with_optional_slide_index(error.slide_index)
}

fn io_error(message: String) -> EngineError {
    EngineError::new(ErrorCode::IoError, message)
}

fn decode_html(bytes: &[u8], label: &str) -> Result<String, EngineError> {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|error| {
            EngineError::new(
                ErrorCode::UnexpectedContent,
                format!("The {label} was not valid UTF-8: {error}"),
            )
        })
}

fn accept_slide_body(position: u32, url: &Url, bytes: &[u8]) -> Result<(), EngineError> {
    let detail = if bytes.is_empty() {
        "the body is empty".to_string()
    } else if !has_known_image_signature(bytes) {
        "the body does not start with a recognized WebP, JPEG, PNG, GIF, or AVIF image signature"
            .to_string()
    } else {
        return Ok(());
    };
    Err(EngineError::new(
        ErrorCode::UnexpectedContent,
        format!("Unexpected content for the Slide {position} ({url}): {detail}."),
    )
    .with_slide_index(position))
}

/// Walking-skeleton content check only: real format validation (CRC, lengths,
/// decoding) belongs to ticket #6.
fn has_known_image_signature(bytes: &[u8]) -> bool {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    const JPEG: &[u8] = &[0xff, 0xd8, 0xff];
    if bytes.starts_with(PNG)
        || bytes.starts_with(JPEG)
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
    {
        return true;
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return true;
    }
    bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis")
}

fn slide_filenames(slide_urls: &[Url]) -> Result<Vec<String>, EngineError> {
    if slide_urls.is_empty() {
        return Err(site_layout_job_error(SiteLayoutError::new(
            "The Slide Sequence is empty",
        )));
    }
    let width = slide_urls.len().to_string().len().max(3);
    slide_urls
        .iter()
        .enumerate()
        .map(|(index, url)| {
            let position = u32::try_from(index + 1).unwrap_or(u32::MAX);
            let extension = slide_extension(url).ok_or_else(|| {
                EngineError::new(
                    ErrorCode::SiteLayoutChanged,
                    format!(
                        "The Slide Sequence entry {position} has no usable source file extension: {url}"
                    ),
                )
                .with_slide_index(position)
            })?;
            Ok(format!("{:0width$}.{extension}", position, width = width))
        })
        .collect()
}

fn slide_extension(url: &Url) -> Option<String> {
    let segment = url
        .path_segments()?
        .rev()
        .find(|segment| !segment.is_empty())?;
    let (_, extension) = segment.rsplit_once('.')?;
    if extension.is_empty()
        || extension.len() > 10
        || !extension
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(extension.to_string())
}
