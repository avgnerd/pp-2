use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use tokio::task::JoinHandle;
use url::Url;

use crate::article::parse_article_metadata;
use crate::clearance::{ClearanceOutcome, ClearanceProvider};
use crate::error::{ConfigError, EngineError, ErrorCode, SiteLayoutError, TransportError};
use crate::model::{
    CompletedHistoryRecord, DownloadJob, EngineSnapshot, JobProgress, JobStatus, Settings,
};
use crate::storage::{self, Database, LoadedJob};
use crate::transport::{SiteRequest, SiteResponse, SiteTransport};
use crate::viewer::parse_slide_sequence;

/// Configuration injected into [`DownloaderEngine`].
///
/// `site_base_url` is the origin that serves Article and viewer documents.
/// `download_root` is the default folder **Download Jobs** save into until the
/// user saves a different download root in Settings. Tests inject a temporary
/// directory so they never write under the user's Downloads folder.
#[derive(Debug, Clone)]
pub struct EngineConfig {
    site_base_url: Url,
    download_root: PathBuf,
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
/// [`DownloaderEngine::subscribe`] rather than through a third port. Durable
/// state lives in the SQLite database under the data root passed to
/// [`DownloaderEngine::open`].
pub struct DownloaderEngine {
    inner: Arc<Inner>,
}

impl Clone for DownloaderEngine {
    fn clone(&self) -> Self {
        self.inner.handles.fetch_add(1, Ordering::SeqCst);
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

impl Drop for DownloaderEngine {
    fn drop(&mut self) {
        if self.inner.handles.fetch_sub(1, Ordering::SeqCst) == 1 {
            for handle in self.inner.begin_shutdown() {
                handle.abort();
            }
        }
    }
}

struct Inner {
    config: EngineConfig,
    db: Arc<Database>,
    transport: Arc<dyn SiteTransport>,
    clearance: Arc<dyn ClearanceProvider>,
    state: Mutex<State>,
    snapshot_tx: watch::Sender<EngineSnapshot>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// Serializes accepting new submissions with starting shutdown.
    lifecycle: tokio::sync::RwLock<()>,
    /// Tracks blocking database closures so shutdown can wait for work that
    /// was queued on the blocking pool but not yet started when a task was
    /// aborted.
    db_ops: Arc<ActiveDbOps>,
    handles: AtomicUsize,
    shutting_down: AtomicBool,
}

struct ActiveDbOps {
    count: Mutex<usize>,
    changed: watch::Sender<usize>,
}

impl ActiveDbOps {
    fn new() -> Arc<Self> {
        let (changed, _receiver) = watch::channel(0);
        Arc::new(Self {
            count: Mutex::new(0),
            changed,
        })
    }

    fn enter(self: &Arc<Self>) -> ActiveDbOpGuard {
        let mut count = self
            .count
            .lock()
            .expect("database operation count mutex poisoned");
        *count += 1;
        self.changed.send_replace(*count);
        ActiveDbOpGuard {
            active: Arc::clone(self),
        }
    }

    fn leave(&self) {
        let mut count = self
            .count
            .lock()
            .expect("database operation count mutex poisoned");
        *count = count.saturating_sub(1);
        self.changed.send_replace(*count);
    }

    async fn wait_idle(&self) {
        let mut receiver = self.changed.subscribe();
        while *receiver.borrow() > 0 {
            if receiver.changed().await.is_err() {
                break;
            }
        }
    }
}

struct ActiveDbOpGuard {
    active: Arc<ActiveDbOps>,
}

impl Drop for ActiveDbOpGuard {
    fn drop(&mut self) {
        self.active.leave();
    }
}

struct State {
    revision: u64,
    jobs: Vec<DownloadJob>,
    /// Download root captured when each job was created. This is deliberately
    /// not part of `DownloadJob`'s UI contract.
    job_roots: HashMap<String, PathBuf>,
    settings: Settings,
}

impl DownloaderEngine {
    /// Open (creating if needed) the durable store under `data_root`, restore
    /// persisted state and start any Download Jobs that were not terminal when
    /// the app last closed.
    ///
    /// Must be called from within a Tokio runtime. Blocking database and
    /// validation work runs on blocking threads, never on Tokio workers.
    pub async fn open(
        config: EngineConfig,
        data_root: impl Into<PathBuf>,
        transport: Arc<dyn SiteTransport>,
        clearance: Arc<dyn ClearanceProvider>,
    ) -> Result<Self, EngineError> {
        let data_root = data_root.into();
        let database_path = storage::database_path(&data_root);
        let database = {
            let data_root = data_root.clone();
            tokio::task::spawn_blocking(move || Database::open(&data_root))
                .await
                .map_err(|error| join_error(&database_path, error))??
        };
        let database = Arc::new(database);
        let fallback_download_root = config.download_root().to_path_buf();
        let load_path = database_path.clone();
        let StartupState {
            jobs: loaded_jobs,
            job_roots,
            settings,
        } = {
            let database = Arc::clone(&database);
            tokio::task::spawn_blocking(move || {
                load_startup_state(&database, &load_path, fallback_download_root)
            })
            .await
            .map_err(|error| join_error(&database_path, error))??
        };
        let queued_ids = loaded_jobs
            .iter()
            .filter(|job| job.status == JobStatus::Queued)
            .map(|job| job.id.clone())
            .collect::<Vec<_>>();
        let (snapshot_tx, _initial_receiver) = watch::channel(EngineSnapshot {
            revision: 0,
            jobs: loaded_jobs.clone(),
        });
        let inner = Arc::new(Inner {
            config,
            db: database,
            transport,
            clearance,
            state: Mutex::new(State {
                revision: 0,
                jobs: loaded_jobs,
                job_roots,
                settings,
            }),
            snapshot_tx,
            tasks: Mutex::new(Vec::new()),
            lifecycle: tokio::sync::RwLock::new(()),
            db_ops: ActiveDbOps::new(),
            handles: AtomicUsize::new(1),
            shutting_down: AtomicBool::new(false),
        });
        for job_id in queued_ids {
            let spawned = inner.spawn_job(job_id);
            debug_assert!(spawned, "a fresh engine must not be shutting down");
        }
        Ok(Self { inner })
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

    /// Current Settings: the saved download root, or the configured default
    /// when the user has never saved Settings.
    pub fn settings(&self) -> Settings {
        self.inner
            .state
            .lock()
            .expect("engine state mutex poisoned")
            .settings
            .clone()
    }

    /// Validate and save Settings.
    ///
    /// Validation happens on a blocking thread and really uses the folder:
    /// a missing folder is created, then a small probe file is written,
    /// synced and removed. A rejected value leaves the previous setting
    /// untouched; a database failure leaves both the persisted and active
    /// setting untouched.
    pub async fn update_settings(&self, settings: Settings) -> Result<Settings, EngineError> {
        let _lifecycle = self.inner.lifecycle.read().await;
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(shutting_down_error());
        }
        self.inner.update_settings(settings).await
    }

    /// Read every **Completed History** record, ordered by Article id.
    ///
    /// History is independent of the visible Download Job list and of the files
    /// on disk: this method never checks whether the saved folders still exist.
    pub async fn completed_history(&self) -> Result<Vec<CompletedHistoryRecord>, EngineError> {
        let _lifecycle = self.inner.lifecycle.read().await;
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(shutting_down_error());
        }
        self.inner.completed_history().await
    }

    /// Validate one `/articles/{id}` URL, create a queued **Download Job**, and
    /// start resolving and downloading it in the background.
    ///
    /// The job row is committed before the job appears in a snapshot or is
    /// returned. Rejected input is a structured [`EngineError`] with
    /// [`ErrorCode::InvalidArticleUrl`]. Must be called from within a Tokio runtime.
    pub async fn submit_article_url(&self, input: &str) -> Result<DownloadJob, EngineError> {
        let _lifecycle = self.inner.lifecycle.read().await;
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(shutting_down_error());
        }
        let article_id = parse_article_input(input, &self.inner.config.site_base_url)?;
        let source_url = self
            .inner
            .article_url(article_id)
            .map_err(configuration_error)?;
        let (job, job_id) = self.inner.create_job(article_id, source_url).await?;
        let spawned = self.inner.spawn_job(job_id);
        debug_assert!(spawned, "submission holds the lifecycle read gate");
        Ok(job)
    }

    /// Stop background Download Job workers and wait for database work they
    /// already started to finish. Dropping the last engine handle aborts the
    /// workers without waiting.
    pub async fn shutdown(&self) {
        // Wait for an in-flight submission to finish creating and registering
        // its worker, and reject later submissions.
        let _lifecycle = self.inner.lifecycle.write().await;
        let handles = self.inner.begin_shutdown();
        for handle in &handles {
            handle.abort();
        }
        for handle in handles {
            let _ = handle.await;
        }
        // A task aborted while a blocking database write was queued could
        // still run it. Wait for every tracked database closure to finish
        // before the caller may reopen the same data root.
        self.inner.db_ops.wait_idle().await;
    }
}

impl Inner {
    /// Run one blocking database operation on the blocking pool while tracking
    /// it so [`DownloaderEngine::shutdown`] can wait for work that was queued
    /// before a task was aborted but has not started yet.
    async fn run_db_op<T, F>(self: &Arc<Self>, operation: F) -> Result<T, EngineError>
    where
        T: Send + 'static,
        F: FnOnce(&Arc<Self>) -> Result<T, EngineError> + Send + 'static,
    {
        let guard = self.db_ops.enter();
        let inner = Arc::clone(self);
        let database_path = self.db.path().to_path_buf();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            operation(&inner)
        })
        .await
        .map_err(|error| join_error(&database_path, error))?
    }

    async fn create_job(
        self: &Arc<Self>,
        article_id: u64,
        source_url: Url,
    ) -> Result<(DownloadJob, String), EngineError> {
        self.run_db_op(move |inner| inner.create_job_blocking(article_id, source_url))
            .await
    }

    fn create_job_blocking(
        &self,
        article_id: u64,
        source_url: Url,
    ) -> Result<(DownloadJob, String), EngineError> {
        let mut connection = self.db.lock();
        let download_root = self
            .state
            .lock()
            .expect("engine state mutex poisoned")
            .settings
            .download_root
            .clone();
        let (job, download_root) = storage::insert_job(
            &mut connection,
            self.db.path(),
            article_id,
            &source_url,
            &download_root,
        )?;
        let job_id = job.id.clone();
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        state.job_roots.insert(job_id.clone(), download_root);
        state.jobs.push(job.clone());
        self.publish_locked(&mut state);
        Ok((job, job_id))
    }

    async fn commit_job(self: &Arc<Self>, job: DownloadJob) -> Result<(), EngineError> {
        self.run_db_op(move |inner| inner.commit_job_blocking(job))
            .await
    }

    /// Commit the job row first, then publish the new snapshot while the
    /// connection lock still orders this commit after any earlier write.
    fn commit_job_blocking(&self, job: DownloadJob) -> Result<(), EngineError> {
        let connection = self.db.lock();
        storage::update_job_row(&connection, self.db.path(), &job)?;
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let Some(existing) = state.jobs.iter_mut().find(|existing| existing.id == job.id) else {
            return Err(EngineError::new(
                ErrorCode::InternalError,
                format!(
                    "Download Job {} disappeared while it was being saved.",
                    job.id
                ),
            ));
        };
        *existing = job;
        self.publish_locked(&mut state);
        Ok(())
    }

    async fn complete_job(self: &Arc<Self>, job: DownloadJob) -> Result<(), EngineError> {
        self.run_db_op(move |inner| inner.complete_job_blocking(job))
            .await
    }

    /// Commit the completed job row and its Completed History record in one
    /// transaction before publishing the Completed snapshot.
    fn complete_job_blocking(&self, job: DownloadJob) -> Result<(), EngineError> {
        let mut connection = self.db.lock();
        // Timestamp after taking the single writer lock, so the record written
        // last for an Article also carries the later completion time.
        let completed_at = time::OffsetDateTime::now_utc();
        storage::complete_job_with_history(&mut connection, self.db.path(), &job, completed_at)?;
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let Some(existing) = state.jobs.iter_mut().find(|existing| existing.id == job.id) else {
            return Err(EngineError::new(
                ErrorCode::InternalError,
                format!(
                    "Download Job {} disappeared while it was being completed.",
                    job.id
                ),
            ));
        };
        *existing = job;
        self.publish_locked(&mut state);
        Ok(())
    }

    async fn update_settings(
        self: &Arc<Self>,
        settings: Settings,
    ) -> Result<Settings, EngineError> {
        self.run_db_op(move |inner| inner.update_settings_blocking(settings))
            .await
    }

    fn update_settings_blocking(&self, settings: Settings) -> Result<Settings, EngineError> {
        crate::settings::validate_download_root(&settings.download_root)?;
        let connection = self.db.lock();
        storage::save_download_root(&connection, self.db.path(), &settings.download_root)?;
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        state.settings = settings.clone();
        Ok(settings)
    }

    async fn completed_history(
        self: &Arc<Self>,
    ) -> Result<Vec<CompletedHistoryRecord>, EngineError> {
        self.run_db_op(|inner| {
            let connection = inner.db.lock();
            storage::read_completed_history(&connection, inner.db.path())
        })
        .await
    }

    /// Per-Slide progress is intentionally memory-only: ticket #4 does not
    /// persist partially downloaded work (#6 owns resumable Slides).
    fn update_progress(&self, job_id: &str, completed: u32) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
            return;
        };
        job.progress.completed = completed;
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

    fn job_download_root(&self, job_id: &str) -> Option<PathBuf> {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .job_roots
            .get(job_id)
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

    fn spawn_job(self: &Arc<Self>, job_id: String) -> bool {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutting_down.load(Ordering::SeqCst) {
            return false;
        }
        let handle = tokio::spawn(run_job(Arc::clone(self), job_id));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
        true
    }

    fn begin_shutdown(&self) -> Vec<JoinHandle<()>> {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        self.shutting_down.store(true, Ordering::SeqCst);
        std::mem::take(&mut *tasks)
    }
}

struct StartupState {
    jobs: Vec<DownloadJob>,
    job_roots: HashMap<String, PathBuf>,
    settings: Settings,
}

fn load_startup_state(
    database: &Database,
    database_path: &Path,
    fallback_download_root: PathBuf,
) -> Result<StartupState, EngineError> {
    let mut connection = database.lock();
    let loaded = storage::load_and_recover_jobs(&mut connection, database_path)?;
    let saved_download_root = storage::load_download_root(&connection, database_path)?;
    let settings = Settings {
        download_root: saved_download_root.unwrap_or(fallback_download_root),
    };
    let mut jobs = Vec::with_capacity(loaded.len());
    let mut job_roots = HashMap::with_capacity(loaded.len());
    for LoadedJob { job, download_root } in loaded {
        job_roots.insert(job.id.clone(), download_root);
        jobs.push(job);
    }
    Ok(StartupState {
        jobs,
        job_roots,
        settings,
    })
}

fn join_error(path: &Path, error: tokio::task::JoinError) -> EngineError {
    EngineError::new(
        ErrorCode::StorageError,
        format!("The database worker did not finish: {error}"),
    )
    .with_path(path.to_string_lossy())
}

fn shutting_down_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The download engine is shutting down.",
    )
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
        ["articles", raw] | ["articles", raw, ""] => raw
            .parse::<u64>()
            .ok()
            .filter(|article_id| *article_id > 0 && *article_id <= MAX_JAVASCRIPT_SAFE_INTEGER),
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
        let Some(mut job) = inner.job(&job_id) else {
            return;
        };
        job.status = JobStatus::Failed;
        job.error = Some(error);
        if let Err(commit_error) = inner.commit_job(job).await {
            eprintln!(
                "HentaiPaw Downloader: could not persist the failed Download Job {job_id}: {commit_error}"
            );
        }
    }
}

async fn execute_job(inner: &Arc<Inner>, job_id: &str) -> Result<(), EngineError> {
    let Some(mut current) = inner.job(job_id) else {
        return Err(EngineError::new(
            ErrorCode::InternalError,
            format!("Download Job {job_id} disappeared before it started."),
        ));
    };
    let article_id = current.article_id;
    let download_root = inner.job_download_root(job_id).ok_or_else(|| {
        EngineError::new(
            ErrorCode::InternalError,
            format!("Download Job {job_id} has no captured download root."),
        )
    })?;

    current.status = JobStatus::Resolving;
    current.error = None;
    inner.commit_job(current.clone()).await?;

    let article_url = inner.article_url(article_id).map_err(configuration_error)?;
    let article_response = fetch_with_clearance(
        inner,
        SiteRequest::document(article_url),
        "Article page",
        None,
    )
    .await?;
    let article_html = decode_html(&article_response.bytes, "Article page")?;
    let metadata = parse_article_metadata(&article_html, article_id, &article_response.final_url)
        .map_err(site_layout_job_error)?;
    current.metadata = Some(metadata);
    inner.commit_job(current.clone()).await?;

    let viewer_url = inner.viewer_url(article_id).map_err(configuration_error)?;
    let viewer_response = fetch_with_clearance(
        inner,
        SiteRequest::document(viewer_url),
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

    let folder = download_root.join(article_id.to_string());
    std::fs::create_dir_all(&folder).map_err(|error| {
        io_error(format!(
            "Could not create the output folder {}: {error}",
            folder.display()
        ))
        .with_path(folder.to_string_lossy())
    })?;
    current.status = JobStatus::Downloading;
    current.progress = JobProgress {
        completed: 0,
        total: Some(total),
    };
    current.output_folder = Some(folder.clone());
    inner.commit_job(current.clone()).await?;

    for (index, (url, filename)) in slide_urls.iter().zip(filenames.iter()).enumerate() {
        let position = u32::try_from(index + 1).unwrap_or(u32::MAX);
        let label = format!("Slide {position} ({url})");
        let slide = fetch_with_clearance(
            inner,
            SiteRequest::slide(url.clone()),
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
        current.progress.completed = completed;
        inner.update_progress(job_id, completed);
    }

    current.status = JobStatus::Completed;
    current.progress.completed = total;
    current.progress.total = Some(total);
    current.error = None;
    inner.complete_job(current).await?;
    Ok(())
}

async fn fetch_with_clearance(
    inner: &Inner,
    request: SiteRequest,
    label: &str,
    slide_index: Option<u32>,
) -> Result<SiteResponse, EngineError> {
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
