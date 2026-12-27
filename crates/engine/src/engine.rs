use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use tokio::task::JoinHandle;
use url::Url;

use crate::article::parse_article_metadata;
use crate::clearance::{ClearanceOutcome, ClearanceProvider};
use crate::error::{ConfigError, EngineError, ErrorCode, SiteLayoutError, TransportError};
use crate::intake::{extract_intake, Listing};
use crate::model::{
    AddedJob, CompletedHistoryRecord, DownloadJob, DuplicateArticle, DuplicateReason,
    EngineSnapshot, JobProgress, JobStatus, Settings, SubmissionResult,
};
use crate::naming::{self, DEFAULT_OUTPUT_TEMPLATE};
use crate::session::SiteOrigin;
use crate::staging::{
    self, FolderMove, OwnedFinalFolder, OwnedStagingFolder, SlideMismatch, SlideRecord,
    WrittenSlide,
};
use crate::storage::{self, Database, EndingOutcome, EndingPersistence, LoadedJob};
use crate::transport::{SiteRequest, SiteResponse, SiteTransport};
use crate::viewer::parse_slide_sequence;

const MAX_ACTIVE_JOBS: usize = 2;

/// 대기열 후보 하나. `running`은 이 작업의 이전 시도가 아직 완전히 멈추지 않았다는 뜻이다.
#[derive(Debug, Clone, Copy)]
struct ClaimCandidate {
    status: JobStatus,
    article_id: u64,
    running: bool,
}

/// 대기 중인 작업에 빈 활성 슬롯을 배정하는 유일한 판단 지점이다.
///
/// `jobs`는 대기 순서대로 후보를 담는다. 활성 작업은 [`MAX_ACTIVE_JOBS`]개를
/// 넘을 수 없고, 같은 Article에 이미 활성(또는 이번에 배정하려는) 작업이 있으면
/// 해당 대기 작업은 건너뛴다. 이전 시도가 아직 멈추지 않은 작업도 건너뛴다.
/// 일시정지된 작업은 활성 슬롯을 차지하지 않는다. 반환된 인덱스는 대기 순서대로
/// 클레임된다.
fn plan_claim_indices(jobs: &[ClaimCandidate]) -> Vec<usize> {
    let mut active_articles: HashSet<u64> = HashSet::new();
    let mut active = 0usize;
    for candidate in jobs {
        if matches!(
            candidate.status,
            JobStatus::Resolving | JobStatus::Downloading
        ) {
            active += 1;
            active_articles.insert(candidate.article_id);
        }
    }
    let mut claimed = Vec::new();
    for (index, candidate) in jobs.iter().enumerate() {
        if active >= MAX_ACTIVE_JOBS {
            break;
        }
        if candidate.status == JobStatus::Queued
            && !candidate.running
            && !active_articles.contains(&candidate.article_id)
        {
            active += 1;
            active_articles.insert(candidate.article_id);
            claimed.push(index);
        }
    }
    claimed
}

fn claim_candidates(state: &State) -> Vec<ClaimCandidate> {
    state
        .jobs
        .iter()
        .map(|job| ClaimCandidate {
            status: job.status,
            article_id: job.article_id,
            running: state.running.contains_key(&job.id),
        })
        .collect()
}

/// 한 작업 시도를 멈추라고 알리는 깃발.
///
/// 일시정지·취소 전이가 데이터베이스 연결 잠금을 쥔 채 이 깃발을 세우므로,
/// 같은 잠금을 먼저 얻은 worker의 기록은 그 전이보다 먼저 커밋된 것으로 보고,
/// 그 뒤에 잠금을 얻는 worker의 기록은 거부된다.
struct AttemptCancel {
    changed: watch::Sender<bool>,
}

impl AttemptCancel {
    fn new() -> Arc<Self> {
        let (changed, _) = watch::channel(false);
        Arc::new(Self { changed })
    }

    fn cancel(&self) {
        self.changed.send_replace(true);
    }

    fn is_cancelled(&self) -> bool {
        *self.changed.borrow()
    }

    fn watch(&self) -> watch::Receiver<bool> {
        self.changed.subscribe()
    }

    async fn cancelled(receiver: &mut watch::Receiver<bool>) {
        if *receiver.borrow() {
            return;
        }
        while receiver.changed().await.is_ok() {
            if *receiver.borrow() {
                return;
            }
        }
    }
}

/// worker가 완전히 멈춘 뒤에야 command가 돌아올 수 있게 하는 신호.
struct AttemptStop {
    stopped: watch::Sender<bool>,
}

impl AttemptStop {
    fn new() -> Arc<Self> {
        let (stopped, _) = watch::channel(false);
        Arc::new(Self { stopped })
    }

    fn signal(&self) {
        self.stopped.send_replace(true);
    }

    async fn wait(&self) {
        let mut receiver = self.stopped.subscribe();
        while !*receiver.borrow() {
            if receiver.changed().await.is_err() {
                break;
            }
        }
    }
}

/// worker가 abort되어도 멈춤 신호를 보낸다.
struct AttemptStopGuard(Arc<AttemptStop>);

impl Drop for AttemptStopGuard {
    fn drop(&mut self) {
        self.0.signal();
    }
}

#[derive(Clone)]
struct RunningAttempt {
    id: u64,
    cancel: Arc<AttemptCancel>,
    stop: Arc<AttemptStop>,
}

/// worker가 시작하기 전에 상태에 등록된 한 번의 시도.
struct StartedAttempt {
    job_id: String,
    id: u64,
    cancel: Arc<AttemptCancel>,
    stop: Arc<AttemptStop>,
}

/// worker 하나가 보는 시도 정체성.
struct AttemptContext {
    id: u64,
    cancel: Arc<AttemptCancel>,
}

impl AttemptContext {
    fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

/// worker가 멈추라고 요청받았거나 오류로 끝났다.
enum JobError {
    Stopped,
    Failed(EngineError),
}

impl From<EngineError> for JobError {
    fn from(error: EngineError) -> Self {
        Self::Failed(error)
    }
}

/// 종료 적용 시도가 현재 시도를 이어받았는지 여부.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FinishOutcome {
    Applied,
    Skipped,
}

/// 한 **Download Job**에 내릴 수 있는 제어 명령.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobCommand {
    Pause,
    Resume,
    Cancel,
    Retry,
    StartOver,
}

impl JobCommand {
    /// 명령이 통하는 현재 상태인지. 계약의 상태 표와 같다.
    fn applies_to(self, status: JobStatus) -> bool {
        match self {
            Self::Pause => matches!(
                status,
                JobStatus::Queued | JobStatus::Resolving | JobStatus::Downloading
            ),
            Self::Resume => status == JobStatus::Paused,
            Self::Cancel => matches!(
                status,
                JobStatus::Queued
                    | JobStatus::Resolving
                    | JobStatus::Downloading
                    | JobStatus::Paused
            ),
            Self::Retry | Self::StartOver => status == JobStatus::Failed,
        }
    }

    fn target_status(self) -> JobStatus {
        match self {
            Self::Pause => JobStatus::Paused,
            Self::Resume | Self::Retry | Self::StartOver => JobStatus::Queued,
            Self::Cancel => JobStatus::Cancelled,
        }
    }

    fn stops_attempt(self) -> bool {
        matches!(self, Self::Pause | Self::Cancel)
    }

    fn cleans_staging(self) -> bool {
        matches!(self, Self::Cancel | Self::StartOver)
    }
}

/// 한 제어 명령이 한 트랜잭션으로 끝낸 상태 전이와 그 뒤에 할 일.
struct ControlPlan {
    changed: bool,
    snapshot: EngineSnapshot,
    started: Vec<StartedAttempt>,
    old_stop: Option<Arc<AttemptStop>>,
    cleanup: Option<storage::StagingCleanupPlan>,
}

impl ControlPlan {
    fn unchanged(snapshot: EngineSnapshot) -> Self {
        Self {
            changed: false,
            snapshot,
            started: Vec::new(),
            old_stop: None,
            cleanup: None,
        }
    }
}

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
        if !download_root.is_absolute() {
            return Err(ConfigError(
                "download root must be an absolute path".to_string(),
            ));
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
///
/// ## Tokio 런타임 계약
///
/// worker는 그 작업에 슬롯을 준 호출의 Tokio 런타임에서 실행된다. 슬롯은
/// 다음 세 곳에서 주며, 모두 가장 먼저 추가된 대기 작업부터 고른다.
///
/// - [`DownloaderEngine::open`]이 예약하는 복구 패스
/// - [`DownloaderEngine::submit_text`]. 새 작업뿐 아니라 복구된 작업을 포함한
///   기존 대기 작업도 시작할 수 있으며, 추가할 URL이 없는 호출도 마찬가지다.
/// - 작업의 종료. 다음 대기 작업은 끝난 worker의 런타임에서 이어진다.
///
/// 따라서 `open`이나 `submit_text`를 호출한 런타임은 모두
/// [`DownloaderEngine::shutdown`]이 반환되거나 마지막 engine handle이 떨어질
/// 때까지 살아 있고 계속 구동되어야 한다. 런타임이 먼저 끝나면 그 런타임의
/// 작업은 메모리에서 active로 남아 큐를 막으며, 다음 `open` 때 복구된다.
/// 살아 있어도 구동을 멈추면 그 런타임의 작업과 이를 기다리는 `shutdown`이
/// 다시 구동할 때까지 멈춘다. 엔진은 자체 런타임을 소유하지 않는다.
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
    /// 설정된 사이트의 출처. 같은 출처에서 받은 챌린지만 ClearanceProvider에 묻는다.
    site_origin: SiteOrigin,
    db: Arc<Database>,
    transport: Arc<dyn SiteTransport>,
    clearance: Arc<dyn ClearanceProvider>,
    state: Mutex<State>,
    snapshot_tx: watch::Sender<EngineSnapshot>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// 새 제출·작업 종료·복구를 shutdown 시작과 직렬화한다. 블로킹 closure가
    /// 소유권 있는 read guard를 들고 갈 수 있도록 `Arc`로 공유한다.
    lifecycle: Arc<tokio::sync::RwLock<()>>,
    /// Tracks blocking database closures so shutdown can wait for work that
    /// was queued on the blocking pool but not yet started when a task was
    /// aborted.
    db_ops: Arc<ActiveDbOps>,
    /// [`Self::db_ops`]와 같은 shutdown 계약으로 blocking 파일 closure를
    /// 추적한다. worker task가 abort되어도 큐에 있거나 실행 중인 파일 작업은
    /// 계속될 수 있고, 다음 `open`이 그것과 겹치면 안 된다.
    file_ops: Arc<ActiveDbOps>,
    handles: AtomicUsize,
    /// Set as soon as `shutdown()` is called, before it waits for in-flight
    /// lifecycle readers, so scheduler-driven claims and spawns stop promptly.
    /// `shutting_down` is set later under the lifecycle write gate.
    shutdown_requested: AtomicBool,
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
    /// 작업을 추가할 때 캡처한 Settings. `DownloadJob`의 UI 계약에는 넣지 않고
    /// 여기서만 추적한다.
    job_settings: HashMap<String, Settings>,
    settings: Settings,
    /// 이전 시도가 아직 완전히 멈추지 않은 작업. worker가 등록하고 종료할 때 지운다.
    running: HashMap<String, RunningAttempt>,
    next_attempt_id: u64,
}

struct SubmissionPlan {
    listings: Vec<Listing>,
    duplicates: Vec<DuplicateArticle>,
    new_specs: Vec<storage::NewJobSpec>,
    claimed_existing: Vec<DownloadJob>,
    settings: Settings,
}

impl DownloaderEngine {
    /// `data_root` 아래의 내구성 저장소를 열고(필요하면 만들고), 저장된 상태를
    /// 복원하며, 앱이 마지막으로 닫힐 때 terminal이 아니었던 Download Job을
    /// 시작한다.
    ///
    /// 복구 트랜잭션은 Article마다 가장 최신 행이 미완료일 때만 그 행을
    /// `queued`로 되돌리고, 더 새로운 행이 있는 오래된 미완료 행은
    /// `failed(storage_error)`로 확정한다. `open`은 복구된 상태로 revision 0
    /// 스냅샷을 만든 뒤 자동 복구 패스를 한 번 예약한다. 그 패스는 호출자가
    /// 첫 `snapshot()`을 읽기 전에 클레임과 스냅샷을 발행할 수 있으므로, 첫
    /// 스냅샷이 모두 `queued`인 revision 0이라고 보장하지 않는다. 호출자는
    /// 모두 `queued`인 스냅샷이나 앞쪽 작업이 `resolving`/`downloading`으로
    /// 클레임된 더 뒤의 스냅샷을 볼 수 있다. 어느 경우에도 활성 작업은 두 개를
    /// 넘지 않는다.
    ///
    /// Tokio 런타임 안에서 호출해야 한다. 이 호출이 예약하는 복구 패스와 그
    /// 패스가 시작하는 worker는 이 런타임에서 실행되므로 런타임 계약은
    /// [`DownloaderEngine`] 문서를 따르라. 블로킹 데이터베이스와 검증 작업은 Tokio worker가 아니라 blocking
    /// thread에서 실행된다.
    pub async fn open(
        config: EngineConfig,
        data_root: impl Into<PathBuf>,
        transport: Arc<dyn SiteTransport>,
        clearance: Arc<dyn ClearanceProvider>,
    ) -> Result<Self, EngineError> {
        let data_root = data_root.into();
        let site_origin = SiteOrigin::from_url(config.site_base_url()).map_err(|error| {
            configuration_error(format!(
                "Could not determine the site origin from the configured site base URL: {error}"
            ))
        })?;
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
            job_settings,
            settings,
        } = {
            let database = Arc::clone(&database);
            tokio::task::spawn_blocking(move || {
                load_startup_state(&database, &load_path, fallback_download_root)
            })
            .await
            .map_err(|error| join_error(&database_path, error))??
        };
        let has_queued = loaded_jobs
            .iter()
            .any(|job| job.status == JobStatus::Queued);
        let (snapshot_tx, _initial_receiver) = watch::channel(EngineSnapshot {
            revision: 0,
            jobs: loaded_jobs.clone(),
        });
        let inner = Arc::new(Inner {
            config,
            site_origin,
            db: database,
            transport,
            clearance,
            state: Mutex::new(State {
                revision: 0,
                jobs: loaded_jobs,
                job_settings,
                settings,
                running: HashMap::new(),
                next_attempt_id: 0,
            }),
            snapshot_tx,
            tasks: Mutex::new(Vec::new()),
            lifecycle: Arc::new(tokio::sync::RwLock::new(())),
            db_ops: ActiveDbOps::new(),
            file_ops: ActiveDbOps::new(),
            handles: AtomicUsize::new(1),
            shutdown_requested: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
        });
        if has_queued {
            let scheduled = inner.spawn_recovery_scheduler();
            debug_assert!(scheduled, "a fresh engine must not be shutting down");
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

    /// 저장 폴더와 템플릿으로 예시 작품의 최종 폴더 절대 경로를 계산한다.
    ///
    /// 실제 저장과 같은 템플릿 검사, 다운로드 루트 절대 경로 검사, UTF-16
    /// 경로 예산 검사, 이름 계산을 쓴다. 디스크를 읽거나 쓰지 않으며 거부할
    /// 때는 설정 저장과 같은 오류 코드를 돌려준다.
    pub fn preview_output_path(settings: &Settings) -> Result<PathBuf, EngineError> {
        crate::settings::validate_output_settings(settings)?;
        let example = naming::preview_example_article();
        naming::resolve_output_folder(&settings.download_root, &settings.output_template, &example)
    }

    /// Validate and save Settings.
    ///
    /// 템플릿 문법과 경로 길이 예산을 먼저 검사하고, 통과한 뒤에만 blocking
    /// thread에서 저장 폴더를 만들거나 probe 파일을 쓰고 지운다. 거부한 값은
    /// 이전 설정을 바꾸지 않고, 데이터베이스 실패도 저장된 설정과 활성 설정을
    /// 모두 그대로 둔다.
    pub async fn update_settings(&self, settings: Settings) -> Result<Settings, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let _lifecycle = self.inner.lifecycle.read().await;
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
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

    /// Extract every Article and Listing URL from arbitrary text, add one
    /// Download Job per new Article in a single SQLite transaction, and publish
    /// one snapshot containing all added jobs and the jobs that claimed the
    /// available active slots.
    ///
    /// Text without a usable URL is a normal result with empty lists. A
    /// database failure rejects the whole submission with `storage_error`
    /// without changing state or publishing a snapshot.
    ///
    /// Tokio 런타임 안에서 호출해야 한다. 이 호출이 시작하는 worker(기존 대기
    /// 작업 포함)는 그 런타임에서 실행되므로 런타임 계약은
    /// [`DownloaderEngine`] 문서를 따르라.
    pub async fn submit_text(&self, input: &str) -> Result<SubmissionResult, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let intake = extract_intake(input, self.inner.config.site_base_url());
        let mut occurrences = Vec::with_capacity(intake.articles.len());
        for &article_id in &intake.articles {
            let source_url = self
                .inner
                .article_url(article_id)
                .map_err(configuration_error)?;
            occurrences.push((article_id, source_url));
        }
        let lifecycle = Arc::clone(&self.inner.lifecycle).read_owned().await;
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        inner
            .run_db_op(move |inner| {
                let _lifecycle = lifecycle;
                let (result, started) =
                    inner.add_submission_blocking(intake.listings, occurrences)?;
                // Drop은 lifecycle write를 기다리지 않고 shutdown 상태를 먼저
                // 세팅한다. 그래서 spawn_attempt가 false를 돌려줄 수 있으며, 이때
                // 커밋된 작업은 다음 open의 복구가 이어받는다.
                for attempt in started {
                    if !inner.spawn_attempt(attempt) {
                        break;
                    }
                }
                Ok(result)
            })
            .await
    }

    /// Download Job 하나를 일시정지한다. `queued`, `resolving`, `downloading`에서만
    /// 통하며 그 밖의 상태이거나 없는 작업이면 아무것도 바꾸지 않는다.
    pub async fn pause_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        self.control_job(job_id, JobCommand::Pause).await
    }

    /// 일시정지한 Download Job을 원래 대기 순서로 대기열에 돌려보낸다.
    pub async fn resume_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        self.control_job(job_id, JobCommand::Resume).await
    }

    /// Download Job 하나를 취소하고, 그 작업이 받아 둔 임시 파일을 지운다.
    pub async fn cancel_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        self.control_job(job_id, JobCommand::Cancel).await
    }

    /// 실패한 Download Job을 저장된 진행에서 이어받도록 다시 시도한다.
    pub async fn retry_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        self.control_job(job_id, JobCommand::Retry).await
    }

    /// 실패한 Download Job의 저장된 진행과 임시 파일을 버리고 처음부터 다시 받는다.
    pub async fn start_over_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        self.control_job(job_id, JobCommand::StartOver).await
    }

    async fn control_job(
        &self,
        job_id: &str,
        command: JobCommand,
    ) -> Result<EngineSnapshot, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let lifecycle = Arc::clone(&self.inner.lifecycle).read_owned().await;
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        let job_id_owned = job_id.to_string();
        let plan = inner
            .run_db_op(move |inner| inner.control_job_blocking(&job_id_owned, command))
            .await?;
        if !plan.changed {
            return Ok(plan.snapshot);
        }
        let ControlPlan {
            snapshot: _,
            mut started,
            old_stop,
            cleanup,
            ..
        } = plan;
        match command {
            JobCommand::StartOver => {
                // 새 staging에 새로 받기 전에 이전 임시 파일을 버린다.
                if let Some(cleanup) = cleanup {
                    cleanup_staging(&inner, cleanup).await;
                }
                for attempt in started.drain(..) {
                    if !inner.spawn_attempt(attempt) {
                        break;
                    }
                }
                drop(lifecycle);
                Ok(self.snapshot())
            }
            JobCommand::Pause | JobCommand::Cancel => {
                // 빈 자리는 다음 대기 작업에 먼저 준다.
                for attempt in started.drain(..) {
                    if inner.shutdown_requested.load(Ordering::SeqCst)
                        || inner.shutting_down.load(Ordering::SeqCst)
                    {
                        break;
                    }
                    if !inner.spawn_attempt(attempt) {
                        break;
                    }
                }
                // 이전 worker가 멈추기를 기다리는 동안 shutdown이 lifecycle
                // write를 기다리지 않도록 read gate를 먼저 놓는다.
                drop(lifecycle);
                if let Some(stop) = old_stop {
                    stop.wait().await;
                }
                if command == JobCommand::Cancel {
                    if let Some(cleanup) = cleanup {
                        cleanup_staging(&inner, cleanup).await;
                    }
                }
                Ok(self.snapshot())
            }
            JobCommand::Resume | JobCommand::Retry => {
                for attempt in started.drain(..) {
                    if !inner.spawn_attempt(attempt) {
                        break;
                    }
                }
                drop(lifecycle);
                Ok(self.snapshot())
            }
        }
    }

    /// 백그라운드 Download Job worker를 멈추고 이미 시작한 데이터베이스 작업이
    /// 끝날 때까지 기다린다. 마지막 engine handle을 떨구면 기다리지 않고 worker만
    /// 중단한다.
    ///
    /// 한 번 시작한 shutdown은 되돌릴 수 없다. `shutdown_requested`가 설정되는
    /// 즉시 새 제출과 Settings 변경은 기존의 shutting-down 오류로 거부된다.
    /// 이 future가 완료되기 전에 호출자가 취소(drop)해도 그 요청은 남으므로
    /// 엔진이 계속 새 작업을 받게 할 수는 없다.
    pub async fn shutdown(&self) {
        // Stop scheduler-driven claims and launches as soon as a running
        // job-ending or recovery pass can observe the request. In-flight
        // submissions still finish creating and registering their workers
        // under the lifecycle read gate; shutdown then aborts those workers.
        self.inner.shutdown_requested.store(true, Ordering::SeqCst);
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
        // 파일 작업도 같은 방식으로 기다린다. abort된 worker가 이미 시작했거나
        // blocking pool에서 기다리던 쓰기·이름 바꾸기가 다음 open과 겹치면 안 된다.
        self.inner.file_ops.wait_idle().await;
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

    /// 파일 작업을 blocking pool에서 실행하고 [`DownloaderEngine::shutdown`]이
    /// 기다릴 수 있게 추적한다. closure 안에서는 DB 연결 잠금이나 상태 잠금을
    /// 쥐지 않는다.
    async fn run_file_op<T, F>(self: &Arc<Self>, operation: F) -> Result<T, EngineError>
    where
        T: Send + 'static,
        F: FnOnce() -> Result<T, EngineError> + Send + 'static,
    {
        let guard = self.file_ops.enter();
        tokio::task::spawn_blocking(move || {
            let _guard = guard;
            operation()
        })
        .await
        .map_err(|error| {
            EngineError::new(
                ErrorCode::IoError,
                format!("The file worker did not finish: {error}"),
            )
        })?
    }

    /// 내구성 변경은 **데이터베이스 연결 뮤텍스 -> 엔진 상태 뮤텍스** 순서를
    /// 따르지만, SQLite가 실행되는 동안 상태 뮤텍스를 잡고 있지는 않는다.
    /// 이 제출은 상태 뮤텍스로 계획만 세운 뒤 Immediate 트랜잭션을 위해
    /// 놓아 주고, 트랜잭션이 끝나면 작업 id별로 적용하고 스냅샷을 한 번
    /// 발행하기 위해서만 다시 잡는다. 데이터베이스 뮤텍스를 끝까지 유지하므로
    /// 다른 제출이나 작업 종료와 겹쳐 실행되지 않는다.
    fn add_submission_blocking(
        &self,
        listings: Vec<Listing>,
        occurrences: Vec<(u64, Url)>,
    ) -> Result<(SubmissionResult, Vec<StartedAttempt>), EngineError> {
        let mut connection = self.db.lock();
        let plan = {
            let state = self.state.lock().expect("engine state mutex poisoned");

            let active_before: HashSet<u64> = state
                .jobs
                .iter()
                .filter(|job| !job.status.is_terminal())
                .map(|job| job.article_id)
                .collect();
            let mut added_articles: HashSet<u64> = HashSet::new();
            let mut duplicate_articles: HashSet<u64> = HashSet::new();
            let mut duplicates: Vec<DuplicateArticle> = Vec::new();
            let mut new_articles: Vec<(u64, Url)> = Vec::new();
            for (article_id, source_url) in occurrences {
                if active_before.contains(&article_id) {
                    if duplicate_articles.insert(article_id) {
                        duplicates.push(DuplicateArticle {
                            article_id,
                            reason: DuplicateReason::AlreadyActive,
                        });
                    }
                    continue;
                }
                if !added_articles.insert(article_id) {
                    if duplicate_articles.insert(article_id) {
                        duplicates.push(DuplicateArticle {
                            article_id,
                            reason: DuplicateReason::RepeatedInSubmission,
                        });
                    }
                    continue;
                }
                new_articles.push((article_id, source_url));
            }

            let existing_count = state.jobs.len();
            let mut candidates = claim_candidates(&state);
            candidates.extend(new_articles.iter().map(|(article_id, _)| ClaimCandidate {
                status: JobStatus::Queued,
                article_id: *article_id,
                running: false,
            }));
            let mut claimed_existing: Vec<DownloadJob> = Vec::new();
            let mut new_claim_flags = vec![false; new_articles.len()];
            for claimed_index in plan_claim_indices(&candidates) {
                if claimed_index < existing_count {
                    let mut claimed = state.jobs[claimed_index].clone();
                    claimed.status = JobStatus::Resolving;
                    claimed.error = None;
                    claimed_existing.push(claimed);
                } else {
                    new_claim_flags[claimed_index - existing_count] = true;
                }
            }
            if new_articles.is_empty() && claimed_existing.is_empty() {
                // 중복 또는 Listing만 있는 경우다. 트랜잭션도, 스냅샷 발행도 하지 않는다.
                return Ok((
                    SubmissionResult {
                        snapshot: EngineSnapshot {
                            revision: state.revision,
                            jobs: state.jobs.clone(),
                        },
                        added: Vec::new(),
                        duplicates,
                        listings,
                    },
                    Vec::new(),
                ));
            }
            let new_specs = new_articles
                .iter()
                .enumerate()
                .map(|(index, (article_id, source_url))| storage::NewJobSpec {
                    article_id: *article_id,
                    source_url: source_url.clone(),
                    status: if new_claim_flags[index] {
                        JobStatus::Resolving
                    } else {
                        JobStatus::Queued
                    },
                })
                .collect::<Vec<_>>();
            SubmissionPlan {
                listings,
                duplicates,
                new_specs,
                claimed_existing,
                settings: state.settings.clone(),
            }
        };

        let created = storage::persist_submission_jobs(
            &mut connection,
            self.db.path(),
            &plan.settings,
            &plan.claimed_existing,
            &plan.new_specs,
        )?;

        // 트랜잭션이 커밋되었다. SQLite를 기다리는 동안 들어온 진행률 갱신을
        // 보존하도록 현재 항목에 작업 id별로 적용하고 스냅샷을 정확히 한 번
        // 발행한다.
        let (snapshot, started) = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            for claimed in &plan.claimed_existing {
                if let Some(existing) = state
                    .jobs
                    .iter_mut()
                    .find(|existing| existing.id == claimed.id)
                {
                    existing.status = claimed.status;
                    existing.error = claimed.error.clone();
                }
            }
            for job in &created {
                state
                    .job_settings
                    .insert(job.id.clone(), plan.settings.clone());
            }
            state.jobs.extend(created.iter().cloned());
            let mut started = Vec::new();
            for claimed in &plan.claimed_existing {
                started.push(Self::register_attempt_locked(&mut state, &claimed.id));
            }
            for job in created
                .iter()
                .filter(|job| job.status == JobStatus::Resolving)
            {
                started.push(Self::register_attempt_locked(&mut state, &job.id));
            }
            (self.publish_snapshot_locked(&mut state), started)
        };

        let added = created
            .iter()
            .map(|job| AddedJob {
                job_id: job.id.clone(),
                article_id: job.article_id,
            })
            .collect();
        Ok((
            SubmissionResult {
                snapshot,
                added,
                duplicates: plan.duplicates,
                listings: plan.listings,
            },
            started,
        ))
    }

    /// `queued`로 복원된 작업에 빈 활성 슬롯을 최대한 클레임한다.
    ///
    /// `open`이 초기 스냅샷을 발행한 뒤 한 번 예약하는 복구 패스에서 호출한다.
    /// 이 패스는 호출자가 `snapshot()`을 처음 읽기 전에 실행을 마칠 수 있어,
    /// 호출자의 첫 조회가 모두 `queued`인 revision 0이거나 이 패스가 클레임을
    /// 발행한 더 뒤의 스냅샷일 수 있다. 어느 경우에도 활성 슬롯과 Article당
    /// 하나 제한을 지키며 제출 순서대로 최대 두 개만 클레임한다.
    fn claim_recovered_blocking(&self) -> Vec<StartedAttempt> {
        let mut connection = self.db.lock();
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return Vec::new();
        }
        let claimed = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let candidates = claim_candidates(&state);
            let claimed_indices = plan_claim_indices(&candidates);
            if claimed_indices.is_empty() {
                return Vec::new();
            }
            claimed_indices
                .into_iter()
                .map(|index| {
                    let mut job = state.jobs[index].clone();
                    job.status = JobStatus::Resolving;
                    job.error = None;
                    job
                })
                .collect::<Vec<_>>()
        };
        if let Err(error) = storage::persist_claimed_jobs(&mut connection, self.db.path(), &claimed)
        {
            // Recovery still starts the first two jobs from memory; their own
            // writes will retry persistence, and the queue never stalls.
            eprintln!(
                "HentaiPaw Downloader: could not persist recovered Download Job claims; starting them from memory: {error}"
            );
        }
        let started = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            for claimed_job in &claimed {
                if let Some(job) = state.jobs.iter_mut().find(|job| job.id == claimed_job.id) {
                    job.status = JobStatus::Resolving;
                    job.error = None;
                }
            }
            let started = claimed
                .iter()
                .map(|job| Self::register_attempt_locked(&mut state, &job.id))
                .collect::<Vec<_>>();
            self.publish_locked(&mut state);
            started
        };
        started
    }

    /// 이 시도가 아직 현재이고 취소되지 않았는지 DB 연결 잠금을 쥔 채 확인한다.
    fn attempt_may_continue(&self, job_id: &str, attempt_id: u64) -> bool {
        let state = self.state.lock().expect("engine state mutex poisoned");
        state
            .running
            .get(job_id)
            .is_some_and(|running| running.id == attempt_id && !running.cancel.is_cancelled())
    }

    async fn commit_job_for_attempt(
        self: &Arc<Self>,
        job: DownloadJob,
        attempt: &AttemptContext,
    ) -> Result<bool, EngineError> {
        let attempt_id = attempt.id;
        self.run_db_op(move |inner| {
            let connection = inner.db.lock();
            if !inner.attempt_may_continue(&job.id, attempt_id) {
                return Ok(false);
            }
            storage::update_job_row(&connection, inner.db.path(), &job)?;
            let mut state = inner.state.lock().expect("engine state mutex poisoned");
            let Some(existing) = state.jobs.iter_mut().find(|existing| existing.id == job.id)
            else {
                return Err(EngineError::new(
                    ErrorCode::InternalError,
                    format!(
                        "Download Job {} disappeared while it was being saved.",
                        job.id
                    ),
                ));
            };
            *existing = job;
            inner.publish_locked(&mut state);
            Ok(true)
        })
        .await
    }

    /// **Slide Sequence**를 DB에 기록하고 같은 내용을 상태에 적용해 스냅샷을
    /// 한 번 발행한다. DB 연결 잠금을 먼저 쥐고 상태 잠금은 SQLite 작업이
    /// 끝난 뒤에만 잡는다.
    async fn save_sequence_for_attempt(
        self: &Arc<Self>,
        job: DownloadJob,
        staging_folder: PathBuf,
        slides: Vec<(Url, String)>,
        attempt: &AttemptContext,
    ) -> Result<bool, EngineError> {
        let attempt_id = attempt.id;
        self.run_db_op(move |inner| {
            let mut connection = inner.db.lock();
            if !inner.attempt_may_continue(&job.id, attempt_id) {
                return Ok(false);
            }
            storage::persist_slide_sequence(
                &mut connection,
                inner.db.path(),
                &job,
                &staging_folder,
                &slides,
            )?;
            let mut state = inner.state.lock().expect("engine state mutex poisoned");
            let Some(existing) = state.jobs.iter_mut().find(|existing| existing.id == job.id)
            else {
                return Err(EngineError::new(
                    ErrorCode::InternalError,
                    format!(
                        "Download Job {} disappeared while its Slide Sequence was being saved.",
                        job.id
                    ),
                ));
            };
            *existing = job;
            inner.publish_locked(&mut state);
            Ok(true)
        })
        .await
    }

    /// Finish one job and claim whatever waiting jobs can use the freed slot.
    /// The lifecycle read gate makes this whole sequence mutually exclusive
    /// with shutdown; the database-before-state lock order makes it exclusive
    /// with submissions and other job endings.
    async fn finish_job(
        self: &Arc<Self>,
        job_id: String,
        attempt_id: u64,
        error: Option<EngineError>,
        output_folder: Option<PathBuf>,
    ) -> FinishOutcome {
        let lifecycle = Arc::clone(&self.lifecycle).read_owned().await;
        match self
            .run_db_op(move |inner| {
                let _lifecycle = lifecycle;
                let (outcome, started) =
                    inner.finish_job_blocking(job_id, attempt_id, error, output_folder);
                if outcome == FinishOutcome::Applied {
                    for attempt in started {
                        if inner.shutdown_requested.load(Ordering::SeqCst)
                            || inner.shutting_down.load(Ordering::SeqCst)
                        {
                            break;
                        }
                        if !inner.spawn_attempt(attempt) {
                            break;
                        }
                    }
                }
                Ok(outcome)
            })
            .await
        {
            Ok(outcome) => outcome,
            Err(join_failure) => {
                eprintln!(
                    "HentaiPaw Downloader: could not finish a Download Job after its worker stopped: {join_failure}"
                );
                FinishOutcome::Skipped
            }
        }
    }

    /// 작업 하나를 끝내고, 비워진 슬롯을 쓸 수 있는 대기 작업을 클레임한다.
    ///
    /// 상태 뮤텍스는 계획할 때와 SQLite가 돌아온 뒤 작업 id별로 적용해
    /// 스냅샷 하나를 발행할 때만 잡는다. 데이터베이스 연결 뮤텍스는 끝까지
    /// 유지하므로 이 종료는 모든 제출 및 다른 종료와 직렬화된다. SQLite를
    /// 기다리는 동안 진행률 갱신이 들어올 수 있으므로, 오래된 작업 목록을
    /// 통째로 되돌려 쓰지 않고 작업 id별로 적용해 보존한다.
    ///
    /// 영속화 폴백은 [`storage::persist_ending_with_fallback`]에 맡기며, 그
    /// 반환값은 실제로 무엇이 커밋되었는지 알려 준다. 반환된 종료 상태는
    /// SQLite가 바쁘거나 최종 쓰기를 거부해도 슬롯을 비우도록 항상 메모리에
    /// 적용된다. 반환된 id는 터미널 스냅샷을 한 번 발행한 뒤 시작하며, 그
    /// 사이 종료가 요청되었다면 시작하지 않는다.
    fn finish_job_blocking(
        &self,
        job_id: String,
        attempt_id: u64,
        error: Option<EngineError>,
        output_folder: Option<PathBuf>,
    ) -> (FinishOutcome, Vec<StartedAttempt>) {
        let mut connection = self.db.lock();
        let allow_claims = !self.shutdown_requested.load(Ordering::SeqCst)
            && !self.shutting_down.load(Ordering::SeqCst);
        let (requested_ending, claimed) = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let Some(index) = state.jobs.iter().position(|job| job.id == job_id) else {
                return (FinishOutcome::Skipped, Vec::new());
            };
            let attempt_is_current = state
                .running
                .get(&job_id)
                .is_some_and(|running| running.id == attempt_id && !running.cancel.is_cancelled());
            if !attempt_is_current
                || !matches!(
                    state.jobs[index].status,
                    JobStatus::Resolving | JobStatus::Downloading
                )
            {
                return (FinishOutcome::Skipped, Vec::new());
            }
            let mut ending = state.jobs[index].clone();
            match &error {
                Some(failure) => {
                    ending.status = JobStatus::Failed;
                    ending.error = Some(failure.clone());
                    ending.output_folder = None;
                }
                None => {
                    let total = ending.progress.total.unwrap_or(ending.progress.completed);
                    ending.status = JobStatus::Completed;
                    ending.progress.completed = total;
                    ending.progress.total = Some(total);
                    ending.error = None;
                    ending.output_folder = output_folder;
                }
            }
            let claimed = if allow_claims {
                let mut candidates = claim_candidates(&state);
                candidates[index] = ClaimCandidate {
                    status: ending.status,
                    article_id: ending.article_id,
                    running: false,
                };
                plan_claim_indices(&candidates)
                    .into_iter()
                    .map(|claimed_index| {
                        let mut job = state.jobs[claimed_index].clone();
                        job.status = JobStatus::Resolving;
                        job.error = None;
                        job
                    })
                    .collect::<Vec<_>>()
            } else {
                Vec::new()
            };
            (ending, claimed)
        };

        // Timestamp after taking the single writer lock.
        let completed_at = time::OffsetDateTime::now_utc();
        let persistence = storage::persist_ending_with_fallback(
            &mut connection,
            self.db.path(),
            &requested_ending,
            &claimed,
            completed_at,
        );
        let EndingPersistence {
            ending: final_ending,
            outcome,
            fallback_error,
        } = persistence;
        if let Some(error) = &fallback_error {
            let job_id = &final_ending.id;
            let message = match outcome {
                EndingOutcome::EndingAndClaims => format!(
                    "saved Download Job {job_id} and its next job claims after a persistence retry: {error}"
                ),
                EndingOutcome::EndingOnly => format!(
                    "saved the terminal state of {job_id} but not its next job claims; continuing from memory: {error}"
                ),
                EndingOutcome::FailedInsteadOfCompletedAndClaims => format!(
                    "could not save the requested completion of {job_id}; saved it as failed(storage_error) with its next job claims: {error}"
                ),
                EndingOutcome::FailedInsteadOfCompletedOnly => format!(
                    "could not save the requested completion of {job_id} with its next job claims; saved failed(storage_error) without claims and continuing from memory: {error}"
                ),
                EndingOutcome::Nothing => format!(
                    "could not persist the terminal state of {job_id}; releasing its slot from memory so the queue continues: {error}"
                ),
            };
            eprintln!("HentaiPaw Downloader: {message}");
        }

        // 다른 writer를 기다리는 동안 보고된 진행률을 보존하도록 현재 항목에
        // 작업 id별로 적용한다. 종료와 클레임에 대한 스냅샷은 이 한 번뿐이다.
        let started = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            if let Some(current) = state.jobs.iter_mut().find(|job| job.id == final_ending.id) {
                current.status = final_ending.status;
                current.error = final_ending.error.clone();
                if final_ending.status == JobStatus::Completed {
                    current.progress = final_ending.progress;
                } else {
                    current.progress.completed = current
                        .progress
                        .completed
                        .max(final_ending.progress.completed);
                    if final_ending.progress.total.is_some() {
                        current.progress.total = final_ending.progress.total;
                    }
                }
                if final_ending.metadata.is_some() {
                    current.metadata = final_ending.metadata;
                }
                current.output_folder = final_ending.output_folder.clone();
            }
            for claimed_job in &claimed {
                if let Some(current) = state.jobs.iter_mut().find(|job| job.id == claimed_job.id) {
                    current.status = JobStatus::Resolving;
                    current.error = None;
                }
            }
            let started = claimed
                .iter()
                .map(|claimed_job| Self::register_attempt_locked(&mut state, &claimed_job.id))
                .collect::<Vec<_>>();
            self.publish_locked(&mut state);
            started
        };
        (FinishOutcome::Applied, started)
    }

    /// worker가 끝난 뒤 시도 등록을 지우고, 그 사이 `queued`로 돌아온 작업이
    /// 있으면 빈 슬롯을 배정한다. 일시정지 직후 재개하거나 실패 직후 재시도한
    /// 작업은 이전 시도가 완전히 멈춘 뒤에야 새 시도로 시작된다.
    async fn end_attempt(self: &Arc<Self>, job_id: String, attempt_id: u64) {
        let lifecycle = Arc::clone(&self.lifecycle).read_owned().await;
        let task_inner = Arc::clone(self);
        match task_inner
            .run_db_op(move |inner| {
                let _lifecycle = lifecycle;
                let started = inner.end_attempt_blocking(&job_id, attempt_id);
                for attempt in started {
                    if inner.shutdown_requested.load(Ordering::SeqCst)
                        || inner.shutting_down.load(Ordering::SeqCst)
                    {
                        break;
                    }
                    if !inner.spawn_attempt(attempt) {
                        break;
                    }
                }
                Ok(())
            })
            .await
        {
            Ok(()) => {}
            Err(error) => {
                eprintln!(
                    "HentaiPaw Downloader: could not clear a finished worker attempt: {error}"
                );
            }
        }
    }

    fn end_attempt_blocking(&self, job_id: &str, attempt_id: u64) -> Vec<StartedAttempt> {
        let mut connection = self.db.lock();
        let allow_claims = !self.shutdown_requested.load(Ordering::SeqCst)
            && !self.shutting_down.load(Ordering::SeqCst);
        let claimed = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            let Some(running) = state.running.get(job_id) else {
                return Vec::new();
            };
            if running.id != attempt_id {
                return Vec::new();
            }
            state.running.remove(job_id);
            if !allow_claims {
                return Vec::new();
            }
            let candidates = claim_candidates(&state);
            let claimed_indices = plan_claim_indices(&candidates);
            if claimed_indices.is_empty() {
                return Vec::new();
            }
            claimed_indices
                .into_iter()
                .map(|index| {
                    let mut job = state.jobs[index].clone();
                    job.status = JobStatus::Resolving;
                    job.error = None;
                    job
                })
                .collect::<Vec<_>>()
        };
        if let Err(error) = storage::persist_claimed_jobs(&mut connection, self.db.path(), &claimed)
        {
            eprintln!(
                "HentaiPaw Downloader: could not persist Download Job claims after a worker stopped; continuing from memory: {error}"
            );
        }
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        for claimed_job in &claimed {
            if let Some(job) = state.jobs.iter_mut().find(|job| job.id == claimed_job.id) {
                job.status = JobStatus::Resolving;
                job.error = None;
            }
        }
        let started = claimed
            .iter()
            .map(|job| Self::register_attempt_locked(&mut state, &job.id))
            .collect::<Vec<_>>();
        self.publish_locked(&mut state);
        started
    }

    /// 제어 명령 하나의 전이를 계획하고, 한 Immediate 트랜잭션으로 저장한 뒤
    /// 상태와 스냅샷에 적용한다. 통하지 않는 상태이거나 없는 작업이면 아무것도
    /// 바꾸지 않는다.
    fn control_job_blocking(
        &self,
        job_id: &str,
        command: JobCommand,
    ) -> Result<ControlPlan, EngineError> {
        let mut connection = self.db.lock();
        {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let Some(job) = state.jobs.iter().find(|job| job.id == job_id) else {
                return Ok(ControlPlan::unchanged(EngineSnapshot {
                    revision: state.revision,
                    jobs: state.jobs.clone(),
                }));
            };
            if !command.applies_to(job.status) {
                return Ok(ControlPlan::unchanged(EngineSnapshot {
                    revision: state.revision,
                    jobs: state.jobs.clone(),
                }));
            }
        }

        let (target, claimed, old_running, cleanup) = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let target_index = state
                .jobs
                .iter()
                .position(|job| job.id == job_id)
                .expect("target job was just found");
            let mut target = state.jobs[target_index].clone();
            target.status = command.target_status();
            target.error = None;
            target.output_folder = None;
            if command == JobCommand::StartOver {
                target.progress = JobProgress::default();
                target.metadata = None;
            }
            let cleanup = if command.cleans_staging() {
                match state.job_settings.get(job_id) {
                    Some(settings) => storage::staging_cleanup_plan(
                        &connection,
                        self.db.path(),
                        job_id,
                        &settings.download_root,
                    )?,
                    None => None,
                }
            } else {
                None
            };
            let old_running = state.running.get(job_id).cloned();
            let mut candidates = claim_candidates(&state);
            candidates[target_index] = ClaimCandidate {
                status: target.status,
                article_id: target.article_id,
                running: state.running.contains_key(job_id),
            };
            // `None`은 이번 명령의 대상 작업, `Some`은 새로 클레임한 다른 작업이다.
            let mut claimed: Vec<Option<DownloadJob>> = Vec::new();
            for index in plan_claim_indices(&candidates) {
                if index == target_index {
                    target.status = JobStatus::Resolving;
                    claimed.push(None);
                } else {
                    let mut job = state.jobs[index].clone();
                    job.status = JobStatus::Resolving;
                    job.error = None;
                    claimed.push(Some(job));
                }
            }
            (target, claimed, old_running, cleanup)
        };
        let claimed_jobs = claimed
            .iter()
            .filter_map(|slot| slot.clone())
            .collect::<Vec<_>>();
        storage::persist_job_transition(
            &mut connection,
            self.db.path(),
            &target,
            &claimed_jobs,
            command == JobCommand::StartOver,
        )?;

        let mut started = Vec::new();
        let snapshot = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            if let Some(current) = state.jobs.iter_mut().find(|job| job.id == job_id) {
                current.status = target.status;
                current.error = target.error.clone();
                current.output_folder = None;
                if command == JobCommand::StartOver {
                    current.progress = JobProgress::default();
                    current.metadata = None;
                }
            }
            for job in claimed.iter().flatten() {
                if let Some(current) = state.jobs.iter_mut().find(|current| current.id == job.id) {
                    current.status = JobStatus::Resolving;
                    current.error = None;
                }
            }
            if command.stops_attempt() {
                if let Some(running) = &old_running {
                    running.cancel.cancel();
                }
            }
            for slot in &claimed {
                match slot {
                    None => {
                        started.push(Self::register_attempt_locked(&mut state, job_id));
                    }
                    Some(job) => {
                        started.push(Self::register_attempt_locked(&mut state, &job.id));
                    }
                }
            }
            self.publish_snapshot_locked(&mut state)
        };
        let old_stop = if command.stops_attempt() {
            old_running.map(|running| running.stop)
        } else {
            None
        };
        Ok(ControlPlan {
            changed: true,
            snapshot,
            started,
            old_stop,
            cleanup,
        })
    }

    async fn update_settings(
        self: &Arc<Self>,
        settings: Settings,
    ) -> Result<Settings, EngineError> {
        self.run_db_op(move |inner| inner.update_settings_blocking(settings))
            .await
    }

    fn update_settings_blocking(&self, settings: Settings) -> Result<Settings, EngineError> {
        crate::settings::validate_output_settings(&settings)?;
        crate::settings::validate_download_root(&settings.download_root)?;
        let connection = self.db.lock();
        storage::save_settings(&connection, self.db.path(), &settings)?;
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

    /// 검증 기록이 커밋된 **Slide** 수로 진행률을 갱신한다.
    ///
    /// 호출자는 DB 연결 잠금을 쥐고 있어야 한다. 진행률과 스냅샷을 같은
    /// SQLite 트랜잭션 뒤에 적용해, 그 사이에 들어온 일시정지 전이가 뒤처진
    /// 진행률을 저장하지 않게 한다.
    fn update_progress_locked(&self, job_id: &str, completed: u32) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
            return;
        };
        job.progress.completed = completed;
        self.publish_locked(&mut state);
    }

    /// 복구한 작업이 이어서 내려받기 시작함을 표시한다.
    ///
    /// 검증된 **Slide** 수에서 이어지는 진행률과 상태만 메모리에 적용한다.
    /// 복구 경로에서는 이 시점에 추가 DB 쓰기를 하지 않아 끝나지 않은 작업의
    /// 기록을 불필요하게 막지 않는다.
    fn mark_downloading(&self, job_id: &str, attempt: &AttemptContext, completed: u32, total: u32) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if attempt.is_cancelled()
            || state.running.get(job_id).map(|running| running.id) != Some(attempt.id)
        {
            return;
        }
        let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
            return;
        };
        if !matches!(job.status, JobStatus::Resolving | JobStatus::Downloading) {
            return;
        }
        job.status = JobStatus::Downloading;
        job.error = None;
        job.output_folder = None;
        job.progress = JobProgress {
            completed,
            total: Some(total),
        };
        self.publish_locked(&mut state);
    }

    fn next_snapshot(state: &mut State) -> EngineSnapshot {
        state.revision += 1;
        EngineSnapshot {
            revision: state.revision,
            jobs: state.jobs.clone(),
        }
    }

    /// The state mutex must remain held until `send_replace` returns so that
    /// snapshots are published in revision order and the latest publication
    /// always matches the mutated state. The queue is cloned once; callers
    /// that need the snapshot use [`Self::publish_snapshot_locked`].
    fn publish_locked(&self, state: &mut State) {
        self.snapshot_tx.send_replace(Self::next_snapshot(state));
    }

    /// Publishes like [`Self::publish_locked`] and returns the snapshot to a
    /// caller that needs it, cloning the queue once more for that caller.
    fn publish_snapshot_locked(&self, state: &mut State) -> EngineSnapshot {
        let snapshot = Self::next_snapshot(state);
        self.snapshot_tx.send_replace(snapshot.clone());
        snapshot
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

    fn job_settings(&self, job_id: &str) -> Option<Settings> {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .job_settings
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

    /// 상태 잠금을 쥔 채 새 시도를 등록한다. 반환된 값을 worker로 넘긴다.
    fn register_attempt_locked(state: &mut State, job_id: &str) -> StartedAttempt {
        state.next_attempt_id += 1;
        let id = state.next_attempt_id;
        let cancel = AttemptCancel::new();
        let stop = AttemptStop::new();
        state.running.insert(
            job_id.to_string(),
            RunningAttempt {
                id,
                cancel: Arc::clone(&cancel),
                stop: Arc::clone(&stop),
            },
        );
        StartedAttempt {
            job_id: job_id.to_string(),
            id,
            cancel,
            stop,
        }
    }

    fn spawn_attempt(self: &Arc<Self>, started: StartedAttempt) -> bool {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutting_down.load(Ordering::SeqCst) {
            return false;
        }
        let handle = tokio::runtime::Handle::current().spawn(run_job(Arc::clone(self), started));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
        true
    }

    /// Start the one recovery scheduling pass that claims the free active
    /// slots for restored unfinished jobs. The task is registered like a job
    /// worker so shutdown aborts it if it has not started yet; once it holds
    /// the lifecycle read gate, shutdown waits for its claim/publication/spawn
    /// sequence to finish and then aborts the workers it started.
    fn spawn_recovery_scheduler(self: &Arc<Self>) -> bool {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutting_down.load(Ordering::SeqCst) {
            return false;
        }
        let handle =
            tokio::runtime::Handle::current().spawn(start_recovered_jobs(Arc::clone(self)));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
        true
    }

    fn begin_shutdown(&self) -> Vec<JoinHandle<()>> {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        self.shutdown_requested.store(true, Ordering::SeqCst);
        self.shutting_down.store(true, Ordering::SeqCst);
        std::mem::take(&mut *tasks)
    }
}

struct StartupState {
    jobs: Vec<DownloadJob>,
    job_settings: HashMap<String, Settings>,
    settings: Settings,
}

fn load_startup_state(
    database: &Database,
    database_path: &Path,
    fallback_download_root: PathBuf,
) -> Result<StartupState, EngineError> {
    let mut connection = database.lock();
    let settings = storage::load_settings(&connection, database_path)?.unwrap_or(Settings {
        download_root: fallback_download_root,
        metadata_sidecars: true,
        output_template: DEFAULT_OUTPUT_TEMPLATE.to_string(),
    });
    let loaded = storage::load_and_recover_jobs(&mut connection, database_path)?;
    let mut jobs = Vec::with_capacity(loaded.len());
    let mut job_settings = HashMap::with_capacity(loaded.len());
    for LoadedJob {
        job,
        settings: captured,
    } in loaded
    {
        job_settings.insert(job.id.clone(), captured);
        jobs.push(job);
    }
    Ok(StartupState {
        jobs,
        job_settings,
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

/// 취소·처음부터 다시 받기로 버리기로 한 staging 파일만 정리한다.
///
/// 정리는 이미 커밋된 제어 명령의 뒤처리이므로 실패해도 기록만 남기고 명령은
/// 성공으로 끝난다.
async fn cleanup_staging(inner: &Arc<Inner>, cleanup: storage::StagingCleanupPlan) {
    let result = inner
        .run_file_op(move || cleanup.staging.remove_owned_files(&cleanup.slide_filenames))
        .await;
    if let Err(error) = result {
        eprintln!("HentaiPaw Downloader: could not remove temporary staging files: {error}");
    }
}

fn shutting_down_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The download engine is shutting down.",
    )
}

async fn start_recovered_jobs(inner: Arc<Inner>) {
    let lifecycle = Arc::clone(&inner.lifecycle).read_owned().await;
    if inner.shutdown_requested.load(Ordering::SeqCst) || inner.shutting_down.load(Ordering::SeqCst)
    {
        return;
    }
    let task_inner = Arc::clone(&inner);
    match task_inner
        .run_db_op(move |inner| {
            let _lifecycle = lifecycle;
            let claimed = inner.claim_recovered_blocking();
            for attempt in claimed {
                if inner.shutdown_requested.load(Ordering::SeqCst)
                    || inner.shutting_down.load(Ordering::SeqCst)
                {
                    break;
                }
                if !inner.spawn_attempt(attempt) {
                    break;
                }
            }
            Ok(())
        })
        .await
    {
        Ok(()) => {}
        Err(error) => {
            eprintln!("HentaiPaw Downloader: could not start recovered Download Jobs: {error}");
        }
    }
}

/// 공개가 끝난 Download Job. 완료 기록이 성공한 뒤 빈 staging 부모를 정리할
/// 수 있도록 소유가 확인된 staging 경로를 함께 돌려준다.
struct CompletedDownload {
    output_folder: PathBuf,
    final_folder: OwnedFinalFolder,
    staging_folder: OwnedStagingFolder,
}

async fn run_job(inner: Arc<Inner>, started: StartedAttempt) {
    let StartedAttempt {
        job_id,
        id,
        cancel,
        stop,
    } = started;
    let _stop_guard = AttemptStopGuard(Arc::clone(&stop));
    let attempt = AttemptContext { id, cancel };
    match execute_job(&inner, &job_id, &attempt).await {
        Ok(completed) => {
            let finish = inner
                .finish_job(
                    job_id.clone(),
                    id,
                    None,
                    Some(completed.output_folder.clone()),
                )
                .await;
            match finish {
                FinishOutcome::Applied => {
                    // 완료 기록이 실제로 저장된 경우에만 빈 `.hentaipaw-staging`을 지운다.
                    if inner
                        .job(&job_id)
                        .is_some_and(|job| job.status == JobStatus::Completed)
                    {
                        let staging = completed.staging_folder;
                        let _ = inner
                            .run_file_op(move || {
                                if let Err(error) = staging.remove_parent_if_empty() {
                                    eprintln!(
                                        "HentaiPaw Downloader: could not remove the empty staging parent: {error}"
                                    );
                                }
                                Ok(())
                            })
                            .await;
                    }
                }
                FinishOutcome::Skipped => {
                    // 공개 뒤에 일시정지·취소가 이겼다. 최종 폴더를 staging으로 되돌린다.
                    let staging = completed.staging_folder;
                    let final_folder = completed.final_folder;
                    let _ = inner
                        .run_file_op(move || {
                            if let Err(error) = staging.unpublish(&final_folder) {
                                eprintln!(
                                    "HentaiPaw Downloader: could not move the published folder back to staging after a pause or cancel: {error}"
                                );
                            }
                            Ok(())
                        })
                        .await;
                }
            }
        }
        Err(JobError::Stopped) => {}
        Err(JobError::Failed(error)) => {
            let _ = inner
                .finish_job(job_id.clone(), id, Some(error), None)
                .await;
        }
    }
    inner.end_attempt(job_id, id).await;
}

/// [처음부터 하기]와 [저장된 **Slide Sequence**로 복구하기]가 공통으로
/// 이어받는 준비 결과.
enum PreparedDownload {
    /// 공개할 준비가 된 staging과 검증된 **Slide** 집합.
    Ready {
        staging_folder: OwnedStagingFolder,
        slides: Vec<SlideRecord>,
        verified: HashSet<u32>,
        recorded_final: Option<OwnedFinalFolder>,
    },
    /// 최종 폴더가 이미 모든 **Slide**를 검증된 상태로 갖고 있어 네트워크
    /// 요청 없이 완료만 기록하면 되는 경우.
    AlreadyPublished {
        output_folder: OwnedFinalFolder,
        staging_folder: OwnedStagingFolder,
    },
}

async fn execute_job(
    inner: &Arc<Inner>,
    job_id: &str,
    attempt: &AttemptContext,
) -> Result<CompletedDownload, JobError> {
    let Some(current) = inner.job(job_id) else {
        return Err(EngineError::new(
            ErrorCode::InternalError,
            format!("Download Job {job_id} disappeared before it started."),
        )
        .into());
    };
    let article_id = current.article_id;
    let captured = inner.job_settings(job_id).ok_or_else(|| {
        EngineError::new(
            ErrorCode::InternalError,
            format!("Download Job {job_id} has no captured download root."),
        )
    })?;
    let download_root = captured.download_root.clone();
    let record = {
        let job_id = job_id.to_string();
        let root = download_root.clone();
        let template = captured.output_template.clone();
        let metadata = current.metadata.clone();
        inner
            .run_db_op(move |inner| {
                let connection = inner.db.lock();
                storage::load_stored_record(
                    &connection,
                    inner.db.path(),
                    &job_id,
                    &root,
                    &template,
                    metadata.as_ref(),
                )
            })
            .await?
    };
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    let prepared = match record {
        storage::StoredRecord::Absent => {
            prepare_fresh_download(inner, job_id, current, article_id, &download_root, attempt)
                .await?
        }
        storage::StoredRecord::Valid(sequence) => {
            prepare_resumed_download(inner, job_id, article_id, &download_root, sequence, attempt)
                .await?
        }
        storage::StoredRecord::Invalid(error) => return Err(error.into()),
    };
    let (staging_folder, mut slides, verified, mut recorded_final) = match prepared {
        PreparedDownload::AlreadyPublished {
            output_folder,
            staging_folder,
        } => {
            return Ok(CompletedDownload {
                output_folder: output_folder.path().to_path_buf(),
                final_folder: output_folder,
                staging_folder,
            });
        }
        PreparedDownload::Ready {
            staging_folder,
            slides,
            verified,
            recorded_final,
        } => (staging_folder, slides, verified, recorded_final),
    };

    let pending = slides
        .iter()
        .enumerate()
        .filter(|(_, slide)| !verified.contains(&slide.index))
        .map(|(position, slide)| {
            (
                position,
                slide.index,
                slide.url.clone(),
                slide.filename.clone(),
            )
        })
        .collect::<Vec<_>>();
    for (position, index, url, filename) in pending {
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        let label = format!("Slide {index} ({url})");
        let response = fetch_with_clearance(
            inner,
            SiteRequest::slide(url.clone()),
            &label,
            Some(index),
            attempt,
        )
        .await?;
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        accept_slide_body(index, &url, &response.bytes)?;
        let staging_for_write = staging_folder.clone();
        let bytes = response.bytes;
        // 파일 쓰기·sync·이름 바꾸기는 DB 연결 잠금이나 상태 잠금 없이
        // blocking thread에서 끝낸다.
        let written = inner
            .run_file_op(move || staging_for_write.write_slide(index, &filename, &bytes))
            .await?;
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        if !record_verified_slide_for_attempt(inner, job_id, index, written, attempt).await? {
            return Err(JobError::Stopped);
        }
        // DB 기록이 커밋된 뒤에만 메모리의 Slide 기록을 맞춘다.
        slides[position].byte_count = Some(written.byte_count);
        slides[position].crc32 = Some(written.crc32);
    }

    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }

    // 모든 **Slide**가 검증되면 staging에 파일이 모두 있고 크기가 맞는지 다시 본다.
    let mismatch = {
        let staging_for_check = staging_folder.clone();
        let slides_for_check = slides.clone();
        inner
            .run_file_op(move || staging_for_check.check_sizes(&slides_for_check))
            .await?
    };
    if let Some(mismatch) = mismatch {
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        return Err(
            report_slide_mismatch(inner, job_id, &staging_folder, mismatch, attempt)
                .await
                .into(),
        );
    }

    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }

    // 모든 Slide 검증을 마쳤다. 최종 경로를 기록하기 전에 staging에 Metadata
    // Sidecar를 새로 쓴다. 설정은 작업을 추가할 때 캡처한 값이다.
    if captured.metadata_sidecars {
        let Some(job) = inner.job(job_id) else {
            return Err(EngineError::new(
                ErrorCode::InternalError,
                format!(
                    "Download Job {job_id} disappeared before its Metadata Sidecars were written."
                ),
            )
            .into());
        };
        let Some(metadata) = job.metadata else {
            return Err(EngineError::new(
                ErrorCode::InternalError,
                format!(
                    "Download Job {job_id} has no stored Article metadata for its Metadata Sidecars."
                ),
            )
            .into());
        };
        let source_url = job.source_url;
        let slide_count = u32::try_from(slides.len()).unwrap_or(u32::MAX);
        let staging_for_sidecars = staging_folder.clone();
        inner
            .run_file_op(move || {
                staging_for_sidecars.write_metadata_sidecars(&metadata, &source_url, slide_count)
            })
            .await?;
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
    }

    // 최종 경로를 기록한 뒤 staging 폴더를 옮긴다. 그 사이 대상이 생겼거나
    // 다른 작업이 같은 이름을 먼저 기록했으면 다음 이름을 골라 다시 기록한다.
    // 예약 재확인과 기록은 같은 DB 트랜잭션이며 파일 작업 동안 잠금을 잡지 않는다.
    let template = captured.output_template.clone();
    let metadata = inner.job(job_id).and_then(|job| job.metadata).ok_or_else(|| {
        EngineError::new(
            ErrorCode::InternalError,
            format!("Download Job {job_id} has no stored Article metadata for choosing its output folder."),
        )
    })?;
    loop {
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        let reserved = {
            let job_id_owned = job_id.to_string();
            inner
                .run_db_op(move |inner| {
                    let connection = inner.db.lock();
                    storage::reserved_final_folders(&connection, inner.db.path(), &job_id_owned)
                })
                .await?
        }
        .iter()
        .map(|path| naming::path_key(path))
        .collect::<HashSet<String>>();
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        let root_for_choice = download_root.clone();
        let template_for_choice = template.clone();
        let metadata_for_choice = metadata.clone();
        let candidate = inner
            .run_file_op(move || {
                staging::next_free_final_folder(
                    &root_for_choice,
                    &template_for_choice,
                    &metadata_for_choice,
                    &reserved,
                )
            })
            .await?;
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        if recorded_final.as_ref().map(OwnedFinalFolder::path) != Some(candidate.path()) {
            let candidate_for_claim = candidate.clone();
            match claim_final_folder_for_attempt(inner, job_id, candidate.path(), attempt).await? {
                ClaimResult::Stopped => return Err(JobError::Stopped),
                ClaimResult::Conflict => continue,
                ClaimResult::Claimed => recorded_final = Some(candidate_for_claim),
            }
        }
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        let staging_for_move = staging_folder.clone();
        let target_for_move = candidate.clone();
        let slides_for_move = slides.clone();
        let outcome = inner
            .run_file_op(move || Ok(staging_for_move.publish(&target_for_move, &slides_for_move)))
            .await?;
        match outcome {
            FolderMove::Moved => {
                return Ok(CompletedDownload {
                    output_folder: candidate.path().to_path_buf(),
                    final_folder: candidate,
                    staging_folder,
                });
            }
            FolderMove::TargetExists => continue,
            FolderMove::Mismatch(mismatch) => {
                if attempt.is_cancelled() {
                    return Err(JobError::Stopped);
                }
                return Err(report_slide_mismatch(
                    inner,
                    job_id,
                    &staging_folder,
                    mismatch,
                    attempt,
                )
                .await
                .into());
            }
            FolderMove::Failed(error) => return Err(error.into()),
        }
    }
}

enum ClaimResult {
    Claimed,
    Conflict,
    Stopped,
}

async fn claim_final_folder_for_attempt(
    inner: &Arc<Inner>,
    job_id: &str,
    candidate: &Path,
    attempt: &AttemptContext,
) -> Result<ClaimResult, EngineError> {
    let job_id_owned = job_id.to_string();
    let candidate = candidate.to_path_buf();
    let attempt_id = attempt.id;
    inner
        .run_db_op(move |inner| {
            let mut connection = inner.db.lock();
            if !inner.attempt_may_continue(&job_id_owned, attempt_id) {
                return Ok(ClaimResult::Stopped);
            }
            let claimed = storage::claim_final_folder(
                &mut connection,
                inner.db.path(),
                &job_id_owned,
                &candidate,
            )?;
            Ok(if claimed {
                ClaimResult::Claimed
            } else {
                ClaimResult::Conflict
            })
        })
        .await
}

/// **Slide** 하나의 검증 기록을 커밋하고 진행률을 같은 DB 잠금 안에서 맞춘다.
///
/// 일시정지·취소가 먼저 받아들여졌으면 `Ok(false)`를 돌려주고 아무것도 쓰지 않는다.
async fn record_verified_slide_for_attempt(
    inner: &Arc<Inner>,
    job_id: &str,
    slide_index: u32,
    written: WrittenSlide,
    attempt: &AttemptContext,
) -> Result<bool, EngineError> {
    let job_id_owned = job_id.to_string();
    let attempt_id = attempt.id;
    inner
        .run_db_op(move |inner| {
            let mut connection = inner.db.lock();
            if !inner.attempt_may_continue(&job_id_owned, attempt_id) {
                return Ok(false);
            }
            let verified = storage::record_verified_slide(
                &mut connection,
                inner.db.path(),
                &job_id_owned,
                slide_index,
                written.byte_count,
                written.crc32,
            )?;
            // DB 기록이 커밋된 뒤에만 메모리의 Slide 기록을 맞춘다.
            inner.update_progress_locked(&job_id_owned, verified);
            Ok(true)
        })
        .await
}

/// 검증 기록을 지우고 그 결과를 메모리 진행률과 스냅샷에 바로 반영한다.
///
/// DB의 검증 기록과 `progress_completed`, 메모리 진행률과 스냅샷을 한 번에
/// 맞춘다. 이 함수 뒤에 이어지는 파일 정리나 폴더 생성이 실패해도 두 값은
/// 실제 검증된 **Slide** 수와 같다. 일시정지·취소가 먼저 받아들여졌으면
/// `Ok(None)`을 돌려준다.
async fn clear_slide_verifications_and_progress(
    inner: &Arc<Inner>,
    job_id: &str,
    slide_indices: &[u32],
    attempt: &AttemptContext,
) -> Result<Option<u32>, EngineError> {
    let job_id_owned = job_id.to_string();
    let indices = slide_indices.to_vec();
    let attempt_id = attempt.id;
    inner
        .run_db_op(move |inner| {
            let mut connection = inner.db.lock();
            if !inner.attempt_may_continue(&job_id_owned, attempt_id) {
                return Ok(None);
            }
            let verified_count = storage::clear_slide_verifications(
                &mut connection,
                inner.db.path(),
                &job_id_owned,
                &indices,
            )?;
            inner.update_progress_locked(&job_id_owned, verified_count);
            Ok(Some(verified_count))
        })
        .await
}

/// staging이 사라진 작업을 새 staging에서 다시 받도록 기록을 비우고 메모리
/// 진행률을 0으로 맞춘다. 일시정지·취소가 먼저 받아들여졌으면 `Ok(false)`다.
async fn reset_for_new_staging_and_progress(
    inner: &Arc<Inner>,
    job_id: &str,
    staging_folder: &Path,
    attempt: &AttemptContext,
) -> Result<bool, EngineError> {
    let job_id_owned = job_id.to_string();
    let staging_for_db = staging_folder.to_path_buf();
    let attempt_id = attempt.id;
    inner
        .run_db_op(move |inner| {
            let mut connection = inner.db.lock();
            if !inner.attempt_may_continue(&job_id_owned, attempt_id) {
                return Ok(false);
            }
            storage::reset_for_new_staging(
                &mut connection,
                inner.db.path(),
                &job_id_owned,
                &staging_for_db,
            )?;
            inner.update_progress_locked(&job_id_owned, 0);
            Ok(true)
        })
        .await
}

fn slide_mismatch_error(staging_folder: &Path, mismatch: &SlideMismatch) -> EngineError {
    io_error(format!(
        "Slide {} in the staging folder {} is missing or has the wrong size: {}.",
        mismatch.index,
        staging_folder.display(),
        mismatch.detail
    ))
    .with_path(mismatch.path.to_string_lossy())
    .with_slide_index(mismatch.index)
}

/// 불일치한 **Slide**의 검증 기록을 지우고 메모리 진행률을 맞춘 뒤
/// `io_error`를 만든다. 기록 정리에 실패하면 그 저장소 오류를 돌려준다.
async fn report_slide_mismatch(
    inner: &Arc<Inner>,
    job_id: &str,
    staging_folder: &OwnedStagingFolder,
    mismatch: SlideMismatch,
    attempt: &AttemptContext,
) -> EngineError {
    let error = slide_mismatch_error(staging_folder.path(), &mismatch);
    match clear_slide_verifications_and_progress(inner, job_id, &[mismatch.index], attempt).await {
        Ok(_) => error,
        Err(storage_error) => storage_error,
    }
}

/// **Slide Sequence**를 처음 읽는 작업: Article과 viewer를 요청하고,
/// 메타데이터·순서별 URL과 파일 이름·전체 개수·staging 경로를 한 트랜잭션으로
/// 기록한 뒤에만 staging 폴더를 만든다.
async fn prepare_fresh_download(
    inner: &Arc<Inner>,
    job_id: &str,
    mut current: DownloadJob,
    article_id: u64,
    download_root: &Path,
    attempt: &AttemptContext,
) -> Result<PreparedDownload, JobError> {
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    current.status = JobStatus::Resolving;
    current.error = None;
    current.output_folder = None;

    let article_url = inner.article_url(article_id).map_err(configuration_error)?;
    let article_response = fetch_with_clearance(
        inner,
        SiteRequest::document(article_url),
        "Article page",
        None,
        attempt,
    )
    .await?;
    let article_html = decode_html(&article_response.bytes, "Article page")?;
    let metadata = parse_article_metadata(&article_html, article_id, &article_response.final_url)
        .map_err(site_layout_job_error)?;
    current.metadata = Some(metadata);
    if !inner
        .commit_job_for_attempt(current.clone(), attempt)
        .await?
    {
        return Err(JobError::Stopped);
    }
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }

    let viewer_url = inner.viewer_url(article_id).map_err(configuration_error)?;
    let viewer_response = fetch_with_clearance(
        inner,
        SiteRequest::document(viewer_url),
        "viewer document",
        None,
        attempt,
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

    let staging_folder = staging::allocate_staging_folder(download_root, job_id);
    current.status = JobStatus::Downloading;
    current.progress = JobProgress {
        completed: 0,
        total: Some(total),
    };
    current.output_folder = None;
    let plan = slide_urls
        .iter()
        .cloned()
        .zip(filenames.iter().cloned())
        .collect::<Vec<_>>();
    // Slide Sequence를 기록하기 전에 download root가 있는지 확인하고 없으면
    // 만든다. 그러면 복구할 때 root가 없는 것은 "접근할 수 없음"뿐이다.
    let root_for_create = download_root.to_path_buf();
    inner
        .run_file_op(move || staging::ensure_download_root_exists(&root_for_create))
        .await?;
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    {
        let job = current.clone();
        let staging_for_db = staging_folder.path().to_path_buf();
        let plan_for_db = plan.clone();
        if !inner
            .save_sequence_for_attempt(job, staging_for_db, plan_for_db, attempt)
            .await?
        {
            return Err(JobError::Stopped);
        }
    }
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    // staging 경로는 폴더를 만들기 전에 이미 DB에 기록됐다.
    let staging_for_create = staging_folder.clone();
    inner
        .run_file_op(move || staging_for_create.create())
        .await?;
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    let slides = plan
        .into_iter()
        .enumerate()
        .map(|(offset, (url, filename))| SlideRecord {
            index: u32::try_from(offset + 1).unwrap_or(u32::MAX),
            url,
            filename,
            byte_count: None,
            crc32: None,
        })
        .collect::<Vec<_>>();
    Ok(PreparedDownload::Ready {
        staging_folder,
        slides,
        verified: HashSet::new(),
        recorded_final: None,
    })
}

/// **Slide Sequence**가 저장된 **Slide**와 같은지 비교한다.
///
/// 개수와 순서, 각 **Slide** URL의 경로만 본다. 출처·쿼리·조각은 보지 않는다.
fn slide_sequence_matches(saved: &[SlideRecord], fresh: &[Url]) -> bool {
    saved.len() == fresh.len()
        && saved
            .iter()
            .zip(fresh)
            .all(|(saved, fresh)| saved.url.path() == fresh.path())
}

fn article_changed_error(saved: &[SlideRecord], fresh: &[Url]) -> EngineError {
    let detail = if saved.len() != fresh.len() {
        format!(
            "{} Slides were saved but the viewer now lists {}",
            saved.len(),
            fresh.len()
        )
    } else {
        let position = saved
            .iter()
            .zip(fresh)
            .position(|(saved, fresh)| saved.url.path() != fresh.path())
            .unwrap_or(0);
        format!("Slide {} is no longer at the saved position", position + 1)
    };
    EngineError::new(
        ErrorCode::ArticleChanged,
        format!(
            "The Article's Slide Sequence changed since this download started: {detail}. Choose Start over to download the current revision."
        ),
    )
}

async fn fetch_viewer_slide_sequence(
    inner: &Arc<Inner>,
    article_id: u64,
    attempt: &AttemptContext,
) -> Result<Vec<Url>, JobError> {
    let viewer_url = inner.viewer_url(article_id).map_err(configuration_error)?;
    let viewer_response = fetch_with_clearance(
        inner,
        SiteRequest::document(viewer_url),
        "viewer document",
        None,
        attempt,
    )
    .await?;
    let viewer_html = decode_html(&viewer_response.bytes, "viewer document")?;
    let slide_urls =
        parse_slide_sequence(&viewer_html, article_id).map_err(site_layout_job_error)?;
    Ok(slide_urls)
}

/// 저장된 **Slide Sequence**가 있는 작업의 복구 표를 적용한다.
///
/// 받을 **Slide**가 남아 있으면 기록을 바꾸기 전에 viewer를 다시 읽어
/// **Slide Sequence**를 비교한다. 다르면 `article_changed`로 끝나며 받아 둔
/// 파일과 기록은 그대로 남는다. 같으면 새로 읽은 URL로 남은 **Slide**를 받는다.
async fn prepare_resumed_download(
    inner: &Arc<Inner>,
    job_id: &str,
    article_id: u64,
    download_root: &Path,
    stored: storage::ValidSequence,
    attempt: &AttemptContext,
) -> Result<PreparedDownload, JobError> {
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    let total = stored.total();
    let (old_staging, recorded_final, stored_slides) = stored.into_parts();
    // download root 자체에 접근할 수 없으면 staging이 없는 것으로 보지 않는다.
    // 검증 기록을 지우지 않고 io_error(path)로 실패한다.
    let root_for_check = download_root.to_path_buf();
    inner
        .run_file_op(move || staging::ensure_download_root_accessible(&root_for_check))
        .await?;
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }

    let staging_present = {
        let staging_for_check = old_staging.clone();
        inner
            .run_file_op(move || staging_for_check.exists())
            .await?
    };
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    if !staging_present {
        // [최종 경로 있음 | staging 없음] 최종 폴더가 기록된 크기와 CRC-32까지
        // 모두 맞으면 네트워크 요청 없이 완료만 기록한다.
        if let Some(final_folder) = recorded_final.clone() {
            let folder_for_check = final_folder.clone();
            let slides_for_check = stored_slides.clone();
            let matches = inner
                .run_file_op(move || folder_for_check.matches(&slides_for_check))
                .await?;
            if attempt.is_cancelled() {
                return Err(JobError::Stopped);
            }
            if matches {
                return Ok(PreparedDownload::AlreadyPublished {
                    output_folder: final_folder,
                    staging_folder: old_staging,
                });
            }
        }

        // [그 밖에 staging이 없는 경우] 받을 Slide가 남아 있으므로 viewer를 다시
        // 읽어 저장된 Slide Sequence와 비교한다. 기록은 비교가 끝나기 전까지
        // 바꾸지 않는다.
        let fresh_urls = fetch_viewer_slide_sequence(inner, article_id, attempt).await?;
        if !slide_sequence_matches(&stored_slides, &fresh_urls) {
            return Err(article_changed_error(&stored_slides, &fresh_urls).into());
        }
        let new_staging = staging::allocate_staging_folder(download_root, job_id);
        if !reset_for_new_staging_and_progress(inner, job_id, new_staging.path(), attempt).await? {
            return Err(JobError::Stopped);
        }
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        let staging_for_create = new_staging.clone();
        inner
            .run_file_op(move || staging_for_create.create())
            .await?;
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        let slides = stored_slides
            .into_iter()
            .zip(fresh_urls)
            .map(|(mut slide, url)| {
                slide.url = url;
                slide.byte_count = None;
                slide.crc32 = None;
                slide
            })
            .collect::<Vec<_>>();
        inner.mark_downloading(job_id, attempt, 0, total);
        return Ok(PreparedDownload::Ready {
            staging_folder: new_staging,
            slides,
            verified: HashSet::new(),
            recorded_final: None,
        });
    }

    // [최종 경로 없음 | staging 있음]과 [최종 경로 있음 | staging 있음]:
    // 기록된 Slide의 크기와 CRC-32를 다시 확인하고, 맞는 것은 유지하고
    // 나머지만 내려받는다.
    let validation = {
        let staging_for_validation = old_staging.clone();
        let slides_for_validation = stored_slides.clone();
        inner
            .run_file_op(move || staging_for_validation.validate(&slides_for_validation))
            .await?
    };
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    let verified = validation.verified.iter().copied().collect::<HashSet<_>>();
    let all_verified = verified.len() as u32 == total;
    let fresh_urls = if all_verified {
        None
    } else {
        // 받을 Slide가 남아 있으면 먼저 viewer를 다시 읽어 Slide Sequence를 비교한다.
        let urls = fetch_viewer_slide_sequence(inner, article_id, attempt).await?;
        if !slide_sequence_matches(&stored_slides, &urls) {
            return Err(article_changed_error(&stored_slides, &urls).into());
        }
        Some(urls)
    };
    let verified_count = if validation.rejected.is_empty() {
        u32::try_from(verified.len()).unwrap_or(u32::MAX)
    } else {
        match clear_slide_verifications_and_progress(inner, job_id, &validation.rejected, attempt)
            .await?
        {
            Some(count) => count,
            None => return Err(JobError::Stopped),
        }
    };
    // DB에서 지운 기록과 검증 기록이 없던 Slide의 파일, 그리고 모든 .part를
    // 지운다. 이 작업은 기록 정리 뒤에 한다.
    {
        let staging_for_cleanup = old_staging.clone();
        let slides_for_cleanup = stored_slides.clone();
        let verified_for_cleanup = verified.clone();
        inner
            .run_file_op(move || {
                staging_for_cleanup
                    .remove_unverified_files(&slides_for_cleanup, &verified_for_cleanup)
            })
            .await?;
    }
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    // 복구한 작업의 진행률은 검증된 Slide 수에서 이어진다.
    inner.mark_downloading(job_id, attempt, verified_count, total);
    let mut slides = stored_slides;
    if let Some(urls) = fresh_urls {
        for (slide, url) in slides.iter_mut().zip(urls) {
            slide.url = url;
        }
    }
    for slide in slides.iter_mut() {
        if !verified.contains(&slide.index) {
            slide.byte_count = None;
            slide.crc32 = None;
        }
    }
    Ok(PreparedDownload::Ready {
        staging_folder: old_staging,
        slides,
        verified,
        recorded_final,
    })
}

/// 요청 하나를 수행하고, 챌린지를 받으면 설정된 사이트 출처일 때만
/// [`ClearanceProvider`]에 묻는다.
///
/// 챌린지를 받은 URL(리다이렉트 홉이면 그 홉)이 설정된 사이트 출처 밖이면 인증
/// 창으로 풀 수 없으므로 provider를 부르지 않고 바로
/// [`ErrorCode::ChallengeRequired`]로 실패시킨다. 같은 출처의 챌린지에
/// `Renewed`를 받으면 정확히 한 번 다시 시도하며, 그 재시도가 어느 출처에서든
/// 다시 챌린지를 받으면 provider를 다시 부르지 않고 `ChallengeRequired`로 끝낸다.
///
/// 응답 대기·인증 대기·재시도 대기 중에 일시정지·취소가 받아들여지면 그
/// 요청을 즉시 버리고 [`JobError::Stopped`]로 끝난다.
async fn fetch_with_clearance(
    inner: &Inner,
    request: SiteRequest,
    label: &str,
    slide_index: Option<u32>,
    attempt: &AttemptContext,
) -> Result<SiteResponse, JobError> {
    let mut cancel_rx = attempt.cancel.watch();
    let response = tokio::select! {
        biased;
        _ = AttemptCancel::cancelled(&mut cancel_rx) => return Err(JobError::Stopped),
        result = inner.transport.fetch(request.clone()) => result,
    };
    match response {
        Ok(response) => Ok(response),
        Err(TransportError::ChallengeRequired(challenged_url)) => {
            if !inner.site_origin.matches(&challenged_url) {
                return Err(transport_engine_error(
                    TransportError::ChallengeRequired(challenged_url),
                    label,
                    slide_index,
                )
                .into());
            }
            let outcome = tokio::select! {
                biased;
                _ = AttemptCancel::cancelled(&mut cancel_rx) => return Err(JobError::Stopped),
                outcome = inner.clearance.provide_clearance(challenged_url) => outcome,
            };
            match outcome {
                ClearanceOutcome::Renewed => {
                    let retry = tokio::select! {
                        biased;
                        _ = AttemptCancel::cancelled(&mut cancel_rx) => return Err(JobError::Stopped),
                        result = inner.transport.fetch(request) => result,
                    };
                    retry.map_err(|error| {
                        transport_engine_error(error, label, slide_index).into()
                    })
                }
                ClearanceOutcome::Dismissed => Err(EngineError::new(
                    ErrorCode::ClearanceRejected,
                    "Clearance rejected: verification was dismissed before it completed.",
                )
                .with_optional_slide_index(slide_index)
                .into()),
                ClearanceOutcome::Unavailable => Err(EngineError::new(
                    ErrorCode::ClearanceUnavailable,
                    "Clearance unavailable: the site asked for verification and there is no usable Clearance Session.",
                )
                .with_optional_slide_index(slide_index)
                .into()),
            }
        }
        Err(error) => Err(transport_engine_error(error, label, slide_index).into()),
    }
}

fn transport_engine_error(
    error: TransportError,
    label: &str,
    slide_index: Option<u32>,
) -> EngineError {
    error
        .into_engine_error(label)
        .with_optional_slide_index(slide_index)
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn transport_engine_error_delegates_to_the_shared_mapping_and_adds_slide_index() {
        let slide_url = "https://cdn.example/2.webp";
        let error = transport_engine_error(
            TransportError::RateLimited {
                retry_after: Some(Duration::from_secs(9)),
            },
            &format!("Slide 2 ({slide_url})"),
            Some(2),
        );
        assert_eq!(error.code, ErrorCode::RateLimited);
        assert_eq!(error.status, Some(429));
        assert_eq!(error.retry_after_seconds, Some(9));
        assert_eq!(error.slide_index, Some(2));
        assert_eq!(
            error.message,
            format!(
                "The site rate-limited the request for the Slide 2 ({slide_url}) (HTTP 429; retry after 9s)."
            )
        );

        let document = transport_engine_error(TransportError::NotFound, "Article page", None);
        assert_eq!(document.code, ErrorCode::NotFound);
        assert_eq!(document.status, Some(404));
        assert_eq!(document.slide_index, None);
        assert_eq!(
            document.message,
            "The Article page was not found (HTTP 404)."
        );
    }
}
