use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use url::Url;

use crate::article::parse_article_metadata;
use crate::clearance::{ClearanceOutcome, ClearanceProvider};
use crate::error::{ConfigError, SiteLayoutError, SubmitError, TransportError};
use crate::model::{DownloadJob, EngineSnapshot, JobError, JobProgress, JobStatus};
use crate::transport::{SiteRequest, SiteResponse, SiteTransport};
use crate::viewer::parse_slide_sequence;

/// Configuration injected into [`DownloaderEngine`].
///
/// `site_base_url` is the origin that serves Article and viewer documents.
/// `download_root` is the folder **Download Jobs** save into; tests inject a
/// temporary directory so they never write under the user's Downloads folder.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub site_base_url: Url,
    pub download_root: PathBuf,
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
        })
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
    /// Must be called from within a Tokio runtime.
    pub async fn submit_article_url(&self, input: &str) -> Result<DownloadJob, SubmitError> {
        let article_id = parse_article_input(input, &self.inner.config.site_base_url)?;
        let source_url = self
            .inner
            .article_url(article_id)
            .map_err(SubmitError::new)?;
        let (job, job_id) = self.inner.create_job(article_id, source_url);
        tokio::spawn(run_job(Arc::clone(&self.inner), job_id));
        Ok(job)
    }
}

impl Inner {
    fn create_job(&self, article_id: u64, source_url: Url) -> (DownloadJob, String) {
        let snapshot;
        let job;
        let job_id;
        {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            state.next_job_number += 1;
            job_id = format!("job-{}", state.next_job_number);
            job = DownloadJob {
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
            state.revision += 1;
            snapshot = EngineSnapshot {
                revision: state.revision,
                jobs: state.jobs.clone(),
            };
        }
        self.snapshot_tx.send_replace(snapshot);
        (job, job_id)
    }

    fn update_job<F: FnOnce(&mut DownloadJob)>(&self, job_id: &str, mutate: F) {
        let snapshot = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
                return;
            };
            mutate(job);
            state.revision += 1;
            EngineSnapshot {
                revision: state.revision,
                jobs: state.jobs.clone(),
            }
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

fn parse_article_input(input: &str, site_base_url: &Url) -> Result<u64, SubmitError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(SubmitError::new(
            "Paste one Article URL to start a Download Job, for example https://hentaipaw.com/articles/123.",
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        SubmitError::new(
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
        return Err(SubmitError::new(format!(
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
            raw.parse::<u64>().ok().filter(|article_id| *article_id > 0)
        }
        _ => None,
    };
    article_id.ok_or_else(|| {
        SubmitError::new(format!(
            "Only one Article URL in the form {example} is supported right now. Paste one Article URL such as {example}."
        ))
    })
}

async fn run_job(inner: Arc<Inner>, job_id: String) {
    if let Err(error) = execute_job(&inner, &job_id).await {
        inner.update_job(&job_id, |job| {
            job.status = JobStatus::Failed;
            job.error = Some(error);
        });
    }
}

async fn execute_job(inner: &Inner, job_id: &str) -> Result<(), JobError> {
    let Some(initial) = inner.job(job_id) else {
        return Err(JobError {
            code: "internal_error".to_string(),
            message: format!("Download Job {job_id} disappeared before it started."),
        });
    };
    let article_id = initial.article_id;

    inner.update_job(job_id, |job| {
        job.status = JobStatus::Resolving;
        job.error = None;
    });

    let article_url = inner
        .article_url(article_id)
        .map_err(configuration_job_error)?;
    let article_response =
        fetch_with_clearance(inner, SiteRequest::document(article_url), "Article page").await?;
    let article_html = decode_html(&article_response.bytes, "Article page")?;
    let metadata = parse_article_metadata(&article_html, article_id, &inner.config.site_base_url)
        .map_err(site_layout_job_error)?;
    inner.update_job(job_id, |job| {
        job.metadata = Some(metadata);
    });

    let viewer_url = inner
        .viewer_url(article_id)
        .map_err(configuration_job_error)?;
    let viewer_response =
        fetch_with_clearance(inner, SiteRequest::document(viewer_url), "viewer document").await?;
    let viewer_html = decode_html(&viewer_response.bytes, "viewer document")?;
    let slide_urls =
        parse_slide_sequence(&viewer_html, article_id).map_err(site_layout_job_error)?;
    let filenames = slide_filenames(&slide_urls)?;
    let total = u32::try_from(slide_urls.len()).map_err(|_| JobError {
        code: "site_layout_changed".to_string(),
        message: format!(
            "The Slide Sequence has too many Slides to number ({})",
            slide_urls.len()
        ),
    })?;

    let folder = inner.config.download_root.join(article_id.to_string());
    std::fs::create_dir_all(&folder).map_err(|error| {
        io_job_error(format!(
            "Could not create the output folder {}: {error}",
            folder.display()
        ))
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
        let label = format!("Slide {} ({url})", index + 1);
        let slide = fetch_with_clearance(inner, SiteRequest::slide(url.clone()), &label).await?;
        let target = folder.join(filename);
        std::fs::write(&target, &slide.bytes).map_err(|error| {
            io_job_error(format!(
                "Could not write Slide {} to {}: {error}",
                index + 1,
                target.display()
            ))
        })?;
        let completed = (index + 1) as u32;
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
) -> Result<SiteResponse, JobError> {
    match inner.transport.fetch(request.clone()).await {
        Ok(response) => Ok(response),
        Err(TransportError::ChallengeRequired) => match inner.clearance.provide_clearance().await {
            ClearanceOutcome::Renewed => inner
                .transport
                .fetch(request)
                .await
                .map_err(|error| transport_job_error(error, label)),
            ClearanceOutcome::Dismissed => Err(JobError {
                code: "clearance_rejected".to_string(),
                message:
                    "Clearance rejected: verification was dismissed before it completed. No Slides were saved for this Download Job."
                        .to_string(),
            }),
            ClearanceOutcome::Unavailable => Err(JobError {
                code: "clearance_unavailable".to_string(),
                message:
                    "Clearance unavailable: this Article needs a Clearance Session, and verification is not available yet."
                        .to_string(),
            }),
        },
        Err(error) => Err(transport_job_error(error, label)),
    }
}

fn transport_job_error(error: TransportError, label: &str) -> JobError {
    match error {
        TransportError::ChallengeRequired => JobError {
            code: "challenge_required".to_string(),
            message: format!(
                "The site requires a Clearance Session for the {label} (challenge response)."
            ),
        },
        TransportError::AccessDenied => JobError {
            code: "access_denied".to_string(),
            message: format!("The site denied access to the {label} (HTTP 403)."),
        },
        TransportError::ConnectionResetExhausted => JobError {
            code: "connection_reset_exhausted".to_string(),
            message: format!(
                "The connection was reset repeatedly while fetching the {label}. Check your network or proxy and try again."
            ),
        },
        TransportError::RateLimited { retry_after } => JobError {
            code: "rate_limited".to_string(),
            message: match retry_after {
                Some(delay) => format!(
                    "The site rate-limited the request for the {label} (HTTP 429; retry after {}s).",
                    delay.as_secs()
                ),
                None => format!(
                    "The site rate-limited the request for the {label} (HTTP 429)."
                ),
            },
        },
        TransportError::NotFound => JobError {
            code: "not_found".to_string(),
            message: format!("The {label} was not found (HTTP 404)."),
        },
        TransportError::UnexpectedContent(detail) => JobError {
            code: "unexpected_content".to_string(),
            message: format!("Unexpected content for the {label}: {detail}"),
        },
        TransportError::HttpError { status } => JobError {
            code: "http_error".to_string(),
            message: format!("The site returned HTTP {status} for the {label}."),
        },
        TransportError::RequestFailed(detail) => JobError {
            code: "network_error".to_string(),
            message: format!("Could not fetch the {label}: {detail}"),
        },
    }
}

fn configuration_job_error(message: String) -> JobError {
    JobError {
        code: "configuration_error".to_string(),
        message,
    }
}

fn site_layout_job_error(error: SiteLayoutError) -> JobError {
    JobError {
        code: "site_layout_changed".to_string(),
        message: format!("The page layout could not be read: {}", error.0),
    }
}

fn io_job_error(message: String) -> JobError {
    JobError {
        code: "io_error".to_string(),
        message,
    }
}

fn decode_html(bytes: &[u8], label: &str) -> Result<String, JobError> {
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|error| JobError {
            code: "unexpected_content".to_string(),
            message: format!("The {label} was not valid UTF-8: {error}"),
        })
}

fn slide_filenames(slide_urls: &[Url]) -> Result<Vec<String>, JobError> {
    if slide_urls.is_empty() {
        return Err(site_layout_job_error(SiteLayoutError(
            "The Slide Sequence is empty".to_string(),
        )));
    }
    let width = slide_urls.len().to_string().len().max(3);
    slide_urls
        .iter()
        .enumerate()
        .map(|(index, url)| {
            let extension = slide_extension(url).ok_or_else(|| JobError {
                code: "site_layout_changed".to_string(),
                message: format!(
                    "The Slide Sequence entry {} has no usable source file extension: {url}",
                    index + 1
                ),
            })?;
            Ok(format!("{:0width$}.{extension}", index + 1, width = width))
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
