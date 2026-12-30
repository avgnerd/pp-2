use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant as StdInstant, SystemTime};

use rusqlite::Connection;
use time::OffsetDateTime;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use url::Url;

use crate::archive::{self, ArchiveEntry, ArchiveError, ArchiveMatch};
use crate::article::parse_article_metadata;
use crate::clearance::ClearanceProvider;
use crate::cover::{CoverImage, CoverService};
use crate::error::{ConfigError, EngineError, ErrorCode, SiteLayoutError, TransportError};
use crate::intake::{extract_intake, recognized_listing, Listing};
use crate::listing::parse_listing;
use crate::model::{
    AddedJob, AlreadyDownloadedArticle, ArticleMetadata, CompletedHistoryRecord, DownloadJob,
    DuplicateArticle, DuplicateReason, EngineSnapshot, EngineUpdate, JobProgress, JobProgressEntry,
    JobProgressUpdate, JobStatus, ListingCandidate, ListingPage, ListingSelection, OutputMode,
    QueueHold, RateLimitJobWait, RateLimitListingWait, RateLimitState, Settings, SubmissionResult,
};
use crate::naming::{self, DEFAULT_OUTPUT_TEMPLATE};
use crate::output::{self, OutputOpener};
use crate::replacement::{self, ReplacementBackups};
use crate::session::SiteOrigin;
use crate::sidecar;
use crate::staging::{
    self, ArchiveMove, FolderMove, OwnedFinalFolder, OwnedStagingFolder, SlideMismatch,
    SlideRecord, WrittenSlide,
};
use crate::storage::{self, Database, EndingOutcome, EndingPersistence, LoadedJob};
use crate::transport::{
    with_request_tracking, RateLimitWaiter, RequestTracking, ResourceKind, SiteRequest,
    SiteResponse, SiteTransport,
};
use crate::trash::{TrashBin, WindowsTrashBin};
use crate::viewer::parse_slide_sequence;

const MAX_ACTIVE_JOBS: usize = 2;

/// 등록보다 먼저 도착한 **Listing** 취소를 기억해 두는 최대 개수.
///
/// 취소 기록은 일치하는 등록이 오면 소비되고, 넘치면 오래된 것부터 잊는다.
const MAX_REMEMBERED_LISTING_CANCELLATIONS: usize = 64;

/// 앱 전체에 하나뿐인 진행률·속도 발행 간격.
///
/// 125ms마다 한 번만 계산·발행하므로 초당 갱신은 약 8회이며 계약의 10회 상한과
/// 4회 하한 사이에 여유가 있다. 상태 변경은 이 간격을 기다리지 않고 즉시
/// 발행한다.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(125);

/// 속도를 재는 최근 시간 창.
const SPEED_WINDOW: Duration = Duration::from_secs(3);

/// 진행률을 포함한 모든 엔진 갱신을 구독자에게 전달하는 채널 용량.
const UPDATE_CHANNEL_CAPACITY: usize = 256;

/// 한 작업이 받는 중인 **Slide** 본문 바이트로 최근 [`SPEED_WINDOW`] 평균 속도를
/// 계산한다.
///
/// 이미 받아 둔 **Slide**나 사이트 문서 요청은 여기에 들어오지 않는다. 받기
/// 시작·재개 전이나 일시정지·보류·종료 뒤에는 호출자가 이 추적기를 비우므로
/// 이전 속도가 남지 않는다.
#[derive(Debug, Default)]
struct SpeedTracker {
    samples: VecDeque<(StdInstant, u64)>,
    window_total: u64,
    received_any: bool,
}

impl SpeedTracker {
    /// 이번 다운로드 기간에 받은 바이트를 더한다.
    fn record(&mut self, now: StdInstant, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.received_any = true;
        self.samples.push_back((now, bytes));
        self.window_total = self.window_total.saturating_add(bytes);
        self.prune(now);
    }

    fn prune(&mut self, now: StdInstant) {
        let Some(cutoff) = now.checked_sub(SPEED_WINDOW) else {
            return;
        };
        while let Some(&(at, bytes)) = self.samples.front() {
            if at > cutoff {
                break;
            }
            self.samples.pop_front();
            self.window_total = self.window_total.saturating_sub(bytes);
        }
    }

    /// 최근 창의 평균 바이트/초. 아직 아무 바이트도 받지 않았으면 `None`이다.
    fn bytes_per_second(&mut self, now: StdInstant) -> Option<u64> {
        self.prune(now);
        if !self.received_any {
            return None;
        }
        let window_ms = SPEED_WINDOW.as_millis().max(1);
        let per_second = u128::from(self.window_total) * 1000 / window_ms;
        Some(u64::try_from(per_second).unwrap_or(u64::MAX))
    }
}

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

/// 빈 활성 슬롯을 받을 대기 작업을 골라 `resolving` 상태의 복사본으로 돌려준다.
///
/// `ending`은 아직 상태에 반영되지 않은 종료 작업의 후보 값이다.
fn plan_claims(state: &State, ending: Option<(usize, ClaimCandidate)>) -> Vec<DownloadJob> {
    let mut candidates = claim_candidates(state);
    if let Some((index, candidate)) = ending {
        candidates[index] = candidate;
    }
    plan_claim_indices(&candidates)
        .into_iter()
        .map(|index| {
            let mut job = state.jobs[index].clone();
            job.status = JobStatus::Resolving;
            job.error = None;
            job
        })
        .collect()
}

/// 한 작업 시도. 상태와 worker가 같은 `Arc`를 공유한다.
///
/// 일시정지·취소는 `cancelled`를 켠다. 시도를 등록할 때 돌려준 완료 신호
/// 수신자를 worker가 끝까지 쥐므로, worker가 끝나거나 abort되어도
/// `finished.closed()`를 기다리는 쪽이 깨어난다. 시작하지 못한 시도의 수신자는
/// 목록이 버려질 때 함께 닫힌다.
struct Attempt {
    job_id: String,
    cancelled: watch::Sender<bool>,
    finished: watch::Sender<()>,
    publishing: AtomicBool,
}

impl Attempt {
    fn new(job_id: &str, publishing: bool) -> (Arc<Self>, watch::Receiver<()>) {
        let (cancelled, _) = watch::channel(false);
        let (finished, worker_done) = watch::channel(());
        (
            Arc::new(Self {
                job_id: job_id.to_string(),
                cancelled,
                finished,
                publishing: AtomicBool::new(publishing),
            }),
            worker_done,
        )
    }

    /// 이 시도를 취소한다. 호출자는 엔진 상태 잠금을 쥐고 있어야 하며,
    /// 보류·성공 기록처럼 상태 잠금 안에서 확인하는 공유 상태와 직렬화된다.
    fn cancel(&self) {
        self.cancelled.send_replace(true);
    }

    fn is_cancelled(&self) -> bool {
        *self.cancelled.borrow()
    }

    async fn cancelled(&self) {
        let mut receiver = self.cancelled.subscribe();
        while !*receiver.borrow_and_update() {
            if receiver.changed().await.is_err() {
                break;
            }
        }
    }

    fn is_publishing(&self) -> bool {
        self.publishing.load(Ordering::SeqCst)
    }

    async fn wait_finished(&self) {
        self.finished.closed().await;
    }
}

/// **Listing** 요청 등록을 지운다. 같은 `request_id`의 새 요청이 이미 자리를
/// 차지했으면 그대로 둔다.
struct ListingRequestGuard {
    inner: Arc<Inner>,
    request_id: String,
    attempt: Arc<Attempt>,
}

impl Drop for ListingRequestGuard {
    fn drop(&mut self) {
        self.inner
            .listing_requests
            .lock()
            .expect("listing requests mutex poisoned")
            .finish(&self.request_id, &self.attempt);
    }
}

/// 등록된 **Listing** 요청과 등록 전에 온 취소 기록.
///
/// 활성 요청이 있으면 취소는 그 요청을 바로 깨우고, 없으면 나중에 같은 ID의
/// 등록이 왔을 때 거부하도록 최근 취소 목록에 남긴다.
#[derive(Default)]
struct ListingRequests {
    active: HashMap<String, Arc<Attempt>>,
    cancelled: VecDeque<String>,
}

enum ListingRegistration {
    Registered(Option<Arc<Attempt>>),
    Cancelled,
}

impl ListingRequests {
    /// 등록 전에 온 취소가 있으면 그것을 소비하고 거부한다. 없으면 요청을
    /// 등록하고 같은 ID의 이전 요청을 돌려준다.
    fn register(&mut self, request_id: &str, attempt: Arc<Attempt>) -> ListingRegistration {
        if let Some(position) = self
            .cancelled
            .iter()
            .position(|cancelled| cancelled == request_id)
        {
            self.cancelled.remove(position);
            return ListingRegistration::Cancelled;
        }
        ListingRegistration::Registered(self.active.insert(request_id.to_string(), attempt))
    }

    fn finish(&mut self, request_id: &str, attempt: &Arc<Attempt>) {
        if self
            .active
            .get(request_id)
            .is_some_and(|current| Arc::ptr_eq(current, attempt))
        {
            self.active.remove(request_id);
        }
    }

    fn cancel(&mut self, request_id: &str) -> Option<Arc<Attempt>> {
        if let Some(attempt) = self.active.remove(request_id) {
            return Some(attempt);
        }
        if self
            .cancelled
            .iter()
            .any(|cancelled| cancelled == request_id)
        {
            return None;
        }
        if self.cancelled.len() >= MAX_REMEMBERED_LISTING_CANCELLATIONS {
            self.cancelled.pop_front();
        }
        self.cancelled.push_back(request_id.to_string());
        None
    }

    fn cancel_all(&mut self) -> Vec<Arc<Attempt>> {
        self.cancelled.clear();
        self.active.drain().map(|(_, attempt)| attempt).collect()
    }
}

/// 새 시도와 worker가 끝까지 쥘 완료 신호 수신자.
type StartedAttempt = (Arc<Attempt>, watch::Receiver<()>);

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

/// worker가 끝난 뒤 적용할 결과. `None`은 종료 기록 없이 멈춘 시도다.
enum JobEnding {
    Completed(CompletedOutputs),
    Failed(EngineError),
}

/// 완료된 **Download Job**이 실제로 만든 결과물 경로. 만들지 않은 쪽은 `None`이다.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CompletedOutputs {
    output_folder: Option<PathBuf>,
    output_archive: Option<PathBuf>,
}

impl CompletedOutputs {
    fn for_mode(mode: OutputMode, base: &Path) -> Self {
        Self {
            output_folder: mode.writes_folder().then(|| base.to_path_buf()),
            output_archive: mode.writes_archive().then(|| naming::archive_path(base)),
        }
    }
}

/// 대기열 보류의 내부 상태.
///
/// 대기 중인 작업은 이 값으로 보류가 풀렸는지, 네트워크 보류의 확인 차례가
/// 되었는지 판단한다. 스냅샷에는 `kind`가 그대로 나간다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ActiveHold {
    /// 보류 인스턴스 번호. 같은 종류의 새 보류와 구분한다.
    serial: u64,
    kind: QueueHold,
    /// Network 보류: 다음 연결 확인 요청을 시작할 시각.
    next_probe_at: Instant,
    /// Network 보류: 지금 연결 확인 요청이 진행 중인지.
    probing: bool,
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

/// 통하는 제어 명령이 남긴 뒤처리. 새 시도 시작 → 멈출 시도 기다림 →
/// 정리할 임시 폴더 정리 순서로 한 흐름에서 처리한다.
struct ControlPlan {
    started: Vec<StartedAttempt>,
    wait_for: Option<Arc<Attempt>>,
    cleanup: Option<storage::StagingCleanupPlan>,
}

impl ControlPlan {
    /// 공개가 시작된 작업에 온 일시정지·취소: 상태를 바꾸지 않고 기다리기만 한다.
    fn wait_for(attempt: Arc<Attempt>) -> Self {
        Self {
            started: Vec::new(),
            wait_for: Some(attempt),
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
/// 제품 경로는 [`SiteTransport`]와 [`ClearanceProvider`] 두 포트를 주입받는다.
/// 시험은 [`DownloaderEngine::open_with_trash`]로 휴지통 경계 [`TrashBin`]까지
/// 바꿔 끼워 휴지통을 쓸 수 없는 경우와 이동 실패를 흉내 낸다. 관찰은
/// [`DownloaderEngine::snapshot`]과 [`DownloaderEngine::subscribe`]로 나가며
/// 내구성 상태는 [`DownloaderEngine::open`]에 넘긴 데이터 루트의 SQLite
/// 데이터베이스에 산다.
///
/// ## Tokio 런타임 계약
///
/// worker는 그 작업에 슬롯을 준 호출의 Tokio 런타임에서 실행된다. 슬롯은
/// 다음 네 곳에서 주며, 모두 가장 먼저 추가된 대기 작업부터 고른다.
///
/// - [`DownloaderEngine::open`]이 예약하는 복구 패스
/// - [`DownloaderEngine::submit_text`]. 새 작업뿐 아니라 복구된 작업을 포함한
///   기존 대기 작업도 시작할 수 있으며, 추가할 URL이 없는 호출도 마찬가지다.
/// - 제어 명령([`DownloaderEngine::pause_job`], [`DownloaderEngine::resume_job`],
///   [`DownloaderEngine::cancel_job`], [`DownloaderEngine::retry_job`],
///   [`DownloaderEngine::start_over_job`]). 빈 슬롯이나 재개·재시도한 작업을
///   이 호출의 런타임에서 시작할 수 있다.
/// - 작업의 종료. 다음 대기 작업은 끝난 worker의 런타임에서 이어진다.
///
/// 따라서 `open`, `submit_text`, 제어 명령을 호출한 런타임은 모두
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
    covers: Arc<CoverService>,
    state: Mutex<State>,
    /// 상태 변경의 전체 스냅샷만 보내는 기존 구독 채널.
    snapshot_tx: watch::Sender<EngineSnapshot>,
    /// 전체 스냅샷과 진행률 갱신을 발행 순서대로 보내는 채널. 구독자는
    /// `snapshot()`으로 현재 상태를 먼저 읽고 이 채널의 갱신을 적용한다.
    updates_tx: broadcast::Sender<EngineUpdate>,
    /// 보류가 바뀌거나 확인 차례 같은 내부 상태가 바뀔 때마다 새 값을 보낸다.
    /// 기다리는 작업은 이 신호로 보류가 풀렸는지, 확인 차례가 되었는지 안다.
    hold_tx: watch::Sender<Option<ActiveHold>>,
    /// 전송 계층에 넘기는 보류 유무 신호. 보류 중에는 새 요청을 보내지 않는다.
    hold_present_tx: watch::Sender<bool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// 진행 중이거나 보류를 기다리는 **Listing** 요청과 등록 전에 온 취소 기록.
    /// `cancel_listing`과 종료가 같은 깃발로 즉시 멈추게 한다.
    listing_requests: Mutex<ListingRequests>,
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
    /// 앱 전체에 하나뿐인 `.cbz` 만들기·검증 차례. 다른 작업의 슬라이드
    /// 다운로드는 이 잠금을 기다리지 않는다.
    archive_turn: tokio::sync::Mutex<()>,
    /// 목록 정리와 파일 삭제를 한 번에 하나씩 실행한다.
    /// 상태 잠금과 달리 파일 작업이 오래 걸려도 다른 관찰을 막지 않는다.
    cleanup_turn: tokio::sync::Mutex<()>,
    /// 교체 작업의 최종 이름 계획·공개와 파일 삭제의 확인~휴지통 이동을
    /// 서로 겹치지 않게 한다. 일반 작업의 이름 경합은 기존 DB 예약으로 처리한다.
    deletion_gate: tokio::sync::Mutex<()>,
    /// 결과물을 Windows 휴지통으로 보내는 경계.
    trash: Arc<dyn TrashBin>,
    handles: AtomicUsize,
    /// Set as soon as `shutdown()` is called, before it waits for in-flight
    /// lifecycle readers, so scheduler-driven claims and spawns stop promptly.
    /// `shutting_down` is set later under the lifecycle write gate.
    shutdown_requested: AtomicBool,
    shutting_down: AtomicBool,
}

pub(crate) struct ActiveDbOps {
    count: Mutex<usize>,
    changed: watch::Sender<usize>,
}

impl ActiveDbOps {
    pub(crate) fn new() -> Arc<Self> {
        let (changed, _receiver) = watch::channel(0);
        Arc::new(Self {
            count: Mutex::new(0),
            changed,
        })
    }

    pub(crate) fn enter(self: &Arc<Self>) -> ActiveDbOpGuard {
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

pub(crate) struct ActiveDbOpGuard {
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
    /// 이전 시도가 아직 완전히 멈추지 않은 작업. 시도를 등록할 때 넣고,
    /// worker가 끝나 종료를 기록할 때 지운다.
    running: HashMap<String, Arc<Attempt>>,
    /// 앱 전체에 하나뿐인 대기열 보류. 스냅샷의 `hold`가 이 값이다.
    hold: Option<ActiveHold>,
    /// 마지막으로 스냅샷에 실은 요청 제한 대기 상태.
    rate_limit: Option<RateLimitState>,
    /// 다음에 만들 보류에 붙일 번호.
    next_hold_serial: u64,
    /// 마지막으로 요청이 성공한 세션 세대. 아직 성공이 없으면 0이다.
    ///
    /// 새 세션으로 아직 한 번도 성공하지 못한 상태에서 챌린지를 받았는지
    /// 판단하는 데 쓴다.
    succeeded_generation: u64,
    /// 지금 파일 삭제가 확인~휴지통 이동을 진행 중인 최종 이름(기준 경로) 키.
    /// 이 이름으로 새 작업이 결과물을 차지하지 않게 예약 집합에 더한다.
    deleting_outputs: HashSet<String>,
    /// 완료 worker가 종료를 기록한 뒤 남은 백업과 staging을 정리하는 동안의
    /// 작업. 목록 정리 명령은 이 뒤처리가 끝난 뒤에 같은 파일을 지운다.
    post_processing: HashMap<String, watch::Sender<()>>,
    /// 받는 중인 작업의 **Slide** 본문 수신 바이트 추적기.
    speed: HashMap<String, SpeedTracker>,
    /// 마지막으로 발행한 작업별 진행률. 진행률·속도만 바뀐 갱신에 넣을 작업을
    /// 고르는 데 쓴다. 상태 변경 전체 스냅샷을 발행할 때 함께 맞춘다.
    published_progress: HashMap<String, JobProgress>,
    /// **Listing** 카드에서 읽은 작품별 표지 주소. 아직 작업이 없는 작품도
    /// `get_cover`·`get_stored_cover`가 작품 번호만으로 표지를 찾게 한다.
    listing_covers: HashMap<u64, Url>,
}

/// 완료 worker의 파일 뒤처리 동안 살아 있는 표시. drop되면 기다리던 쪽이
/// 깨어난다.
struct PostProcessingGuard {
    inner: Arc<Inner>,
    job_id: String,
}

impl Inner {
    fn begin_post_processing(self: &Arc<Self>, job_id: &str) -> PostProcessingGuard {
        let (done, _) = watch::channel(());
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .post_processing
            .insert(job_id.to_string(), done);
        PostProcessingGuard {
            inner: Arc::clone(self),
            job_id: job_id.to_string(),
        }
    }
}

impl Drop for PostProcessingGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.post_processing.remove(&self.job_id);
        }
    }
}

/// 완료 worker의 뒤처리가 끝나 표시가 지워질 때까지 기다린다.
async fn wait_for_post_processing(mut receiver: watch::Receiver<()>) {
    while receiver.changed().await.is_ok() {}
}

struct SubmissionPlan {
    listings: Vec<Listing>,
    duplicates: Vec<DuplicateArticle>,
    already_downloaded: Vec<AlreadyDownloadedArticle>,
    new_specs: Vec<storage::NewJobSpec>,
    claimed_existing: Vec<DownloadJob>,
    settings: Settings,
}

impl DownloaderEngine {
    /// `data_root` 아래의 내구성 저장소를 열고(필요하면 만들고), 저장된 상태를
    /// 복원하며, 앱이 마지막으로 닫힐 때 terminal이 아니고 일시정지되지도 않은
    /// Download Job을 시작한다. 일시정지한 작업은 그대로 `paused`로 남고 받은
    /// **Slide** 수를 보존하며, 자동 복구 패스도 시작하지 않는다.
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
    /// 완료·취소된 작업이 남긴 staging 정리는 `open`이 끝난 뒤 백그라운드에서
    /// 저장 폴더별로 이어지며, `shutdown`은 그 파일 작업이 끝날 때까지 기다린다.
    pub async fn open(
        config: EngineConfig,
        data_root: impl Into<PathBuf>,
        transport: Arc<dyn SiteTransport>,
        clearance: Arc<dyn ClearanceProvider>,
    ) -> Result<Self, EngineError> {
        let data_root = data_root.into();
        Self::open_with_trash(
            config,
            data_root.clone(),
            transport,
            clearance,
            Arc::new(WindowsTrashBin::new(data_root)),
        )
        .await
    }

    /// [`Self::open`]과 같지만 결과물을 휴지통으로 보내는 경계를 주입한다.
    ///
    /// 제품 셸은 [`Self::open`]을 쓴다. 시험은 휴지통을 쓸 수 없는 경우와
    /// 이동 실패를 흉내 내는 [`TrashBin`]을 넣어 이 생성자로 연다.
    #[doc(hidden)]
    pub async fn open_with_trash(
        config: EngineConfig,
        data_root: impl Into<PathBuf>,
        transport: Arc<dyn SiteTransport>,
        clearance: Arc<dyn ClearanceProvider>,
        trash: Arc<dyn TrashBin>,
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
        let startup_data_root = data_root.clone();
        let StartupState {
            jobs: loaded_jobs,
            job_settings,
            settings,
        } = {
            let database = Arc::clone(&database);
            tokio::task::spawn_blocking(move || {
                let startup = load_startup_state(&database, &load_path, fallback_download_root)?;
                // 기록이 있을 때만 그 경로 하나를 본다. 원격·연결 불가 경로는
                // 건드리지 않고 기록을 남겨 다음 시작으로 미룬다.
                crate::trash_journal::recover_trash_journal(&startup_data_root);
                if let Err(error) = cleanup_pending_at_startup(&database, &load_path) {
                    eprintln!(
                        "HentaiPaw Downloader: could not clean pending replacement or staging leftovers: {error}"
                    );
                }
                Ok::<StartupState, EngineError>(startup)
            })
            .await
            .map_err(|error| join_error(&database_path, error))??
        };
        let has_staging_cleanup = loaded_jobs
            .iter()
            .any(|job| matches!(job.status, JobStatus::Completed | JobStatus::Cancelled));
        let has_queued = loaded_jobs
            .iter()
            .any(|job| job.status == JobStatus::Queued);
        let initial_snapshot = EngineSnapshot {
            revision: 0,
            jobs: loaded_jobs.clone(),
            hold: None,
            rate_limit: None,
        };
        let published_progress = initial_snapshot
            .jobs
            .iter()
            .map(|job| (job.id.clone(), job.progress))
            .collect();
        let (snapshot_tx, _initial_receiver) = watch::channel(initial_snapshot);
        let (updates_tx, _) = broadcast::channel(UPDATE_CHANNEL_CAPACITY);
        let (hold_tx, _initial_hold_receiver) = watch::channel(None);
        let (hold_present_tx, _initial_hold_present_receiver) = watch::channel(false);
        let file_ops = ActiveDbOps::new();
        let covers = CoverService::new(&data_root, Arc::clone(&file_ops), Arc::clone(&transport));
        transport.set_hold_gate(hold_present_tx.subscribe());
        let inner = Arc::new(Inner {
            config,
            site_origin,
            db: database,
            transport,
            clearance,
            covers,
            state: Mutex::new(State {
                revision: 0,
                jobs: loaded_jobs,
                job_settings,
                settings,
                running: HashMap::new(),
                hold: None,
                rate_limit: None,
                next_hold_serial: 0,
                succeeded_generation: 0,
                deleting_outputs: HashSet::new(),
                post_processing: HashMap::new(),
                speed: HashMap::new(),
                published_progress,
                listing_covers: HashMap::new(),
            }),
            snapshot_tx,
            updates_tx,
            hold_tx,
            hold_present_tx,
            tasks: Mutex::new(Vec::new()),
            listing_requests: Mutex::new(ListingRequests::default()),
            lifecycle: Arc::new(tokio::sync::RwLock::new(())),
            db_ops: ActiveDbOps::new(),
            file_ops,
            archive_turn: tokio::sync::Mutex::new(()),
            cleanup_turn: tokio::sync::Mutex::new(()),
            deletion_gate: tokio::sync::Mutex::new(()),
            trash,
            handles: AtomicUsize::new(1),
            shutdown_requested: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
        });
        {
            let mut tasks = inner.tasks.lock().expect("engine tasks mutex poisoned");
            tasks
                .push(tokio::runtime::Handle::current().spawn(progress_ticker(Arc::clone(&inner))));
        }
        if let Some(changes) = inner.transport.rate_limit_changes() {
            let mut tasks = inner.tasks.lock().expect("engine tasks mutex poisoned");
            tasks.push(
                tokio::runtime::Handle::current()
                    .spawn(publish_rate_limit_changes(Arc::clone(&inner), changes)),
            );
        }
        if has_staging_cleanup {
            let scheduled = inner.spawn_staging_cleanup();
            debug_assert!(scheduled, "a fresh engine must not be shutting down");
        }
        if has_queued {
            let scheduled = inner.spawn_recovery_scheduler();
            debug_assert!(scheduled, "a fresh engine must not be shutting down");
        }
        Ok(Self { inner })
    }

    /// Latest complete view of all **Download Jobs**.
    pub fn snapshot(&self) -> EngineSnapshot {
        self.inner.snapshot()
    }

    /// 상태가 바뀐 전체 스냅샷만 순서대로 받는다. 진행률과 속도만 바뀐 갱신은
    /// 오지 않으므로 그런 갱신까지 보려면 [`Self::subscribe_updates`]를 쓴다.
    /// 관찰한 스냅샷의 `revision`은 이전 것보다 항상 크다.
    pub fn subscribe(&self) -> watch::Receiver<EngineSnapshot> {
        self.inner.snapshot_tx.subscribe()
    }

    /// 전체 스냅샷과 진행률 갱신을 발행 순서대로 받는다.
    ///
    /// 구독 시점 이후의 갱신만 오므로 먼저 구독한 뒤 [`Self::snapshot`]으로
    /// 현재 상태를 읽어야 한다. 구독 뒤 읽은 스냅샷보다 오래된 갱신은 버리면
    /// 된다. 수신자가 밀려 `Lagged`를 받으면 [`Self::snapshot`]으로 다시 맞춘다.
    pub fn subscribe_updates(&self) -> broadcast::Receiver<EngineUpdate> {
        self.inner.updates_tx.subscribe()
    }

    /// 작업에 기록된 결과물을 Windows 기본 방식으로 연다.
    ///
    /// 폴더 기록이 있으면 폴더를, 없으면 `.cbz` 파일을 연다. 없는 작업·기록
    /// 없는 작업·기록된 자리에 없거나 종류가 다르거나 닿을 수 없는 경로는
    /// `output_missing`, 여는 동작 자체의 실패는 `io_error`다. 경로 확인과
    /// 여는 동작은 blocking pool에서 실행되며 작업과 **Completed History**는
    /// 바꾸지 않는다. 여는 방법은 [`OutputOpener`] 경계로 주입한다.
    pub async fn open_job_output(
        &self,
        job_id: &str,
        opener: Arc<dyn OutputOpener>,
    ) -> Result<(), EngineError> {
        let job_id_owned = job_id.to_string();
        let target = {
            let state = self
                .inner
                .state
                .lock()
                .expect("engine state mutex poisoned");
            let job = state.jobs.iter().find(|job| job.id == job_id_owned);
            output::recorded_output(job, &job_id_owned)?
        };
        self.inner
            .run_file_op(move || output::open_recorded_output(&target, opener.as_ref()))
            .await
    }

    /// 작업 없이 작품 번호와 표지 주소로 표지를 읽거나 받는다.
    ///
    /// 저장된 파일이 있으면 네트워크 없이 그대로 읽는다. 없으면 요청을 받아
    /// 검증한 뒤 데이터 루트 아래에 저장하고 돌려준다. 표지 요청 실패는
    /// **Download Job**과 대기열 보류를 바꾸지 않는다.
    pub async fn cover(&self, article_id: u64, cover_url: &Url) -> Result<CoverImage, EngineError> {
        self.inner.covers.get(article_id, cover_url).await
    }

    /// 저장된 작업 메타데이터의 표지 주소로 그 작품의 표지를 읽거나 받는다.
    ///
    /// 작품 정보가 아직 없으면 받기 실패로 세지 않고 `not_found`로 거부한다.
    pub async fn cover_for_article(&self, article_id: u64) -> Result<CoverImage, EngineError> {
        let Some(cover_url) = self.cover_url_for_article(article_id) else {
            return Err(EngineError::new(
                ErrorCode::NotFound,
                format!("No stored Article metadata has a cover URL for Article {article_id}."),
            ));
        };
        self.inner.covers.get(article_id, &cover_url).await
    }

    /// 저장된 표지만 읽는다. 없거나 읽을 수 없으면 `None`이다.
    ///
    /// 네트워크와 진행 중인 표지 요청, 동시 요청 자리를 쓰지 않으며 받기 실패로
    /// 세지 않는다. 작업 없이 작품 번호만으로 같은 저장소를 읽을 수 있다.
    pub async fn stored_cover(&self, article_id: u64) -> Option<CoverImage> {
        self.inner.covers.read_stored(article_id).await
    }

    /// 저장된 작업 메타데이터가 있는 작품의 저장된 표지만 읽는다.
    ///
    /// 작품 정보를 아직 모르거나 저장된 표지가 없거나 읽을 수 없으면 `None`이다.
    /// 네트워크와 표지 요청 자리를 쓰지 않는다.
    pub async fn stored_cover_for_article(&self, article_id: u64) -> Option<CoverImage> {
        self.cover_url_for_article(article_id)?;
        self.inner.covers.read_stored(article_id).await
    }

    fn cover_url_for_article(&self, article_id: u64) -> Option<Url> {
        let state = self
            .inner
            .state
            .lock()
            .expect("engine state mutex poisoned");
        state
            .jobs
            .iter()
            .rev()
            .find_map(|job| {
                (job.article_id == article_id)
                    .then(|| {
                        job.metadata
                            .as_ref()
                            .map(|metadata| metadata.cover_url.clone())
                    })
                    .flatten()
            })
            .or_else(|| state.listing_covers.get(&article_id).cloned())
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

    /// 저장 폴더와 템플릿으로 예시 작품의 최종 결과물 절대 경로를 계산한다.
    ///
    /// `.cbz`만 만드는 모드면 `<이름>.cbz`, 나머지는 폴더 경로다. 실제 저장과
    /// 같은 템플릿 검사, 다운로드 루트 절대 경로 검사, UTF-16 경로 예산 검사,
    /// 이름 계산을 쓴다. 디스크를 읽거나 쓰지 않으며 거부할 때는 설정 저장과
    /// 같은 오류 코드를 돌려준다.
    pub fn preview_output_path(settings: &Settings) -> Result<PathBuf, EngineError> {
        crate::settings::validate_output_settings(settings)?;
        let example = naming::preview_example_article();
        let folder = naming::resolve_output_folder(
            &settings.download_root,
            &settings.output_template,
            &example,
        )?;
        Ok(if settings.output_mode == OutputMode::Cbz {
            naming::archive_path(&folder)
        } else {
            folder
        })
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
        let intake = extract_intake(input, self.inner.config.site_base_url());
        let mut occurrences = Vec::with_capacity(intake.articles.len());
        for &article_id in &intake.articles {
            let source_url = self
                .inner
                .article_url(article_id)
                .map_err(configuration_error)?;
            occurrences.push((article_id, source_url, false));
        }
        self.add_occurrences(intake.listings, occurrences).await
    }

    /// 완료 기록에 있는 **Article**들을 그때의 설정으로 교체 작업에 추가한다.
    ///
    /// 고르는 사이 진행 중이 된 **Article**은 `duplicates`에 `already_active`로
    /// 들어간다. 완료 기록에 없는 id는 아무 작업도 만들지 않고 건너뛴다.
    pub async fn force_redownload(
        &self,
        article_ids: impl AsRef<[u64]>,
    ) -> Result<SubmissionResult, EngineError> {
        let mut occurrences = Vec::with_capacity(article_ids.as_ref().len());
        for &article_id in article_ids.as_ref() {
            let source_url = self
                .inner
                .article_url(article_id)
                .map_err(configuration_error)?;
            occurrences.push((article_id, source_url, true));
        }
        self.add_occurrences(Vec::new(), occurrences).await
    }

    /// **Listing** 선택 창에서 고른 작품을 화면에 나온 순서대로 추가한다.
    ///
    /// `redownload`가 `true`인 항목은 완료 기록에 있어도 교체 작업으로
    /// 추가한다. `false`인 항목이 그사이 완료 기록에 들어갔으면
    /// `already_downloaded`에 넣고, 이미 대기열에 있으면 `redownload` 값과
    /// 무관하게 `duplicates`에 넣고 작업을 만들지 않는다. 모든 작업은 한
    /// 트랜잭션으로 저장한다.
    pub async fn add_listing_selection(
        &self,
        selections: impl AsRef<[ListingSelection]>,
    ) -> Result<SubmissionResult, EngineError> {
        let mut occurrences = Vec::with_capacity(selections.as_ref().len());
        for selection in selections.as_ref() {
            let source_url = self
                .inner
                .article_url(selection.article_id)
                .map_err(configuration_error)?;
            occurrences.push((selection.article_id, source_url, selection.redownload));
        }
        self.add_occurrences(Vec::new(), occurrences).await
    }

    /// 한 쪽 **Listing** 문서를 읽어 **Listing Candidate**를 돌려준다.
    ///
    /// #13이 인식하는 설정 사이트의 **Listing** URL만 받는다. 챌린지나 연결
    /// 실패는 다운로드와 같은 보류를 쓰고, 보류가 풀리면 이어서 읽는다.
    /// 결과가 없는 목록은 빈 `candidates`이고, 구조가 바뀐 경우는
    /// `site_layout_changed`다. `request_id`는 화면이 정하며 `cancel_listing`
    /// 으로 바로 그만둘 수 있다. `snapshot`은 `completed`·`active`를 판정한
    /// 시점의 엔진 상태이며, 이 호출이 새 스냅샷을 발행하거나 revision을 올리지
    /// 않는다.
    pub async fn load_listing(
        &self,
        url: &str,
        request_id: &str,
    ) -> Result<ListingPage, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let listing = recognized_listing(url, self.inner.config.site_base_url())
            .ok_or_else(listing_url_error)?;
        let request_url = Url::parse(&listing.url).map_err(|_| listing_url_error())?;
        let (attempt, _worker_done) = Attempt::new(request_id, false);
        let previous = {
            let mut requests = self
                .inner
                .listing_requests
                .lock()
                .expect("listing requests mutex poisoned");
            if self.inner.shutdown_requested.load(Ordering::SeqCst)
                || self.inner.shutting_down.load(Ordering::SeqCst)
            {
                return Err(shutting_down_error());
            }
            match requests.register(request_id, Arc::clone(&attempt)) {
                ListingRegistration::Cancelled => return Err(listing_cancelled_error()),
                ListingRegistration::Registered(previous) => previous,
            }
        };
        if let Some(previous) = previous {
            let _state = self
                .inner
                .state
                .lock()
                .expect("engine state mutex poisoned");
            previous.cancel();
        }
        let _registration = ListingRequestGuard {
            inner: Arc::clone(&self.inner),
            request_id: request_id.to_string(),
            attempt: Arc::clone(&attempt),
        };
        let response = fetch_with_clearance(
            &self.inner,
            SiteRequest::document(request_url),
            "Listing page",
            None,
            &attempt,
            RateLimitWaiter::Listing(request_id.to_string()),
        )
        .await
        .map_err(listing_fetch_error)?;
        if attempt.is_cancelled() {
            return Err(listing_cancelled_error());
        }
        let html = decode_html(&response.bytes, "Listing page")?;
        let parsed = parse_listing(&html, &response.final_url, listing.kind)
            .map_err(site_layout_job_error)?;
        let article_ids = parsed
            .iter()
            .map(|candidate| candidate.article_id)
            .collect::<Vec<_>>();
        let (candidates, snapshot) = self
            .inner
            .run_db_op({
                let attempt = Arc::clone(&attempt);
                move |inner| {
                    let connection = inner.db.lock();
                    let completed = if article_ids.is_empty() {
                        HashSet::new()
                    } else {
                        storage::read_completed_history_for_articles(
                            &connection,
                            inner.db.path(),
                            &article_ids,
                        )?
                        .into_iter()
                        .map(|record| record.article_id)
                        .collect::<HashSet<_>>()
                    };
                    let mut state = inner.state.lock().expect("engine state mutex poisoned");
                    if attempt.is_cancelled() {
                        return Err(listing_cancelled_error());
                    }
                    for candidate in &parsed {
                        if let Some(cover_url) = &candidate.cover_url {
                            state
                                .listing_covers
                                .insert(candidate.article_id, cover_url.clone());
                        }
                    }
                    let active = state
                        .jobs
                        .iter()
                        .filter(|job| !job.status.is_terminal())
                        .map(|job| job.article_id)
                        .collect::<HashSet<_>>();
                    let candidates = parsed
                        .into_iter()
                        .map(|candidate| ListingCandidate {
                            article_id: candidate.article_id,
                            title: candidate.title,
                            language: candidate.language,
                            completed: completed.contains(&candidate.article_id),
                            active: active.contains(&candidate.article_id),
                        })
                        .collect::<Vec<_>>();
                    let snapshot = inner.snapshot_locked(&mut state);
                    Ok((candidates, snapshot))
                }
            })
            .await?;
        Ok(ListingPage {
            kind: listing.kind,
            url: listing.url,
            candidates,
            snapshot,
        })
    }

    /// 진행 중이거나 보류를 기다리는 **Listing** 요청을 바로 그만둔다.
    ///
    /// 아직 등록되지 않은 요청의 취소도 기억해 두었다가 뒤에 온 같은
    /// `request_id`의 `load_listing`을 거부한다.
    pub fn cancel_listing(&self, request_id: &str) {
        let attempt = self
            .inner
            .listing_requests
            .lock()
            .expect("listing requests mutex poisoned")
            .cancel(request_id);
        if let Some(attempt) = attempt {
            let _state = self
                .inner
                .state
                .lock()
                .expect("engine state mutex poisoned");
            attempt.cancel();
        }
    }

    async fn add_occurrences(
        &self,
        listings: Vec<Listing>,
        occurrences: Vec<(u64, Url, bool)>,
    ) -> Result<SubmissionResult, EngineError> {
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
        inner
            .run_db_op(move |inner| {
                let _lifecycle = lifecycle;
                let (result, started) = inner.add_submission_blocking(listings, occurrences)?;
                // Drop은 lifecycle write를 기다리지 않고 shutdown 상태를 먼저
                // 세팅한다. 그래서 spawn_attempt가 false를 돌려줄 수 있으며, 이때
                // 커밋된 작업은 다음 open의 복구가 이어받는다.
                inner.spawn_attempts(started);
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

    /// 끝난 Download Job 하나를 목록에서 없앤다.
    ///
    /// `completed` 작업의 결과물은 그대로 두고, 교체를 마친 작업에 남은 백업
    /// 기록과 작업의 staging만 먼저 정리한다. `failed`·`cancelled` 작업은
    /// 되돌리지 못한 백업을 먼저 되돌리고 staging을 지운 뒤 행을 없앤다. 파일
    /// 정리를 하나라도 마치지 못하면 작업을 목록에 남기고 오류를 돌려준다.
    /// 상태가 맞지 않거나 없는 작업은 아무것도 바꾸지 않고 최신 스냅샷을
    /// 돌려준다.
    pub async fn remove_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        let job_id_owned = job_id.to_string();
        loop {
            let _cleanup_turn = inner.cleanup_turn.lock().await;
            let lifecycle = Arc::clone(&inner.lifecycle).read_owned().await;
            if inner.shutdown_requested.load(Ordering::SeqCst)
                || inner.shutting_down.load(Ordering::SeqCst)
            {
                return Err(shutting_down_error());
            }
            let _deletion_gate = inner.deletion_gate.lock().await;
            let (eligible, memory_status, running, post_processing) = {
                let state = inner.state.lock().expect("engine state mutex poisoned");
                match state.jobs.iter().find(|job| job.id == job_id) {
                    Some(job)
                        if matches!(
                            job.status,
                            JobStatus::Completed | JobStatus::Failed | JobStatus::Cancelled
                        ) =>
                    {
                        (
                            true,
                            Some(job.status),
                            state.running.get(job_id).cloned(),
                            state
                                .post_processing
                                .get(job_id)
                                .map(watch::Sender::subscribe),
                        )
                    }
                    _ => (false, None, None, None),
                }
            };
            if !eligible {
                return Ok(self.snapshot());
            }
            if let Some(attempt) = running {
                drop(_deletion_gate);
                drop(lifecycle);
                drop(_cleanup_turn);
                attempt.wait_finished().await;
                continue;
            }
            if let Some(receiver) = post_processing {
                drop(_deletion_gate);
                drop(lifecycle);
                drop(_cleanup_turn);
                wait_for_post_processing(receiver).await;
                continue;
            }
            let job_id_for_op = job_id_owned.clone();
            return inner
                .run_db_op(move |inner| {
                    let _lifecycle = lifecycle;
                    let connection = inner.db.lock();
                    inner.remove_job_with_connection(
                        &connection,
                        inner.db.path(),
                        &job_id_for_op,
                        memory_status,
                    )
                })
                .await;
        }
    }

    /// 완료된 Download Job을 모두 목록에서 없앤다.
    ///
    /// 결과물과 **Completed History**는 그대로 둔다. 백업이나 staging을 지우지
    /// 못한 완료 작업만 목록에 남기고, 나머지를 없앤 뒤 오류를 돌려준다.
    /// 목록이 바뀌었으면 오류를 돌려주기 전에 새 스냅샷을 발행한다.
    pub async fn clear_completed_jobs(&self) -> Result<EngineSnapshot, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        let _cleanup_turn = inner.cleanup_turn.lock().await;
        loop {
            let lifecycle = Arc::clone(&inner.lifecycle).read_owned().await;
            if inner.shutdown_requested.load(Ordering::SeqCst)
                || inner.shutting_down.load(Ordering::SeqCst)
            {
                return Err(shutting_down_error());
            }
            let _deletion_gate = inner.deletion_gate.lock().await;
            let attempt = inner
                .run_db_op(move |inner| {
                    let _lifecycle = lifecycle;
                    let connection = inner.db.lock();
                    inner.clear_completed_jobs_attempt(&connection)
                })
                .await?;
            match attempt {
                ClearCompletedAttempt::Done(result) => return result,
                ClearCompletedAttempt::Wait(waiting) => {
                    drop(_deletion_gate);
                    for receiver in waiting {
                        wait_for_post_processing(receiver).await;
                    }
                }
            }
        }
    }

    /// **Completed History** 전체를 지운다. 작업 목록과 파일은 바꾸지 않는다.
    pub async fn reset_completed_history(&self) -> Result<(), EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        let lifecycle = Arc::clone(&inner.lifecycle).read_owned().await;
        if inner.shutdown_requested.load(Ordering::SeqCst)
            || inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        inner
            .run_db_op(move |inner| {
                let _lifecycle = lifecycle;
                let connection = inner.db.lock();
                storage::clear_completed_history(&connection, inner.db.path())
            })
            .await
    }

    /// 완료된 Download Job 하나의 결과물을 Windows 휴지통으로 보낸다.
    ///
    /// 작업과 **Completed History**는 남고, 보낸 쪽의 저장 위치만 비운다.
    /// 다른 Article의 **Completed History**가 가리키는 경로, 연결 경로, 교체
    /// 작업이 다루는 경로는 옮기지 않고 오류로 거부한다. 두 경로가 있으면 둘 다
    /// 확인한 뒤에만 옮기기 시작하며, 한쪽만 성공하면 성공한 쪽만 기록에서
    /// 비우고 오류를 돌려준다. 이미 없는 경로는 삭제된 것으로 본다.
    pub async fn delete_job_files(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        let _cleanup_turn = inner.cleanup_turn.lock().await;
        let _lifecycle = Arc::clone(&inner.lifecycle).read_owned().await;
        if inner.shutdown_requested.load(Ordering::SeqCst)
            || inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        // 확인부터 마지막 휴지통 이동과 저장까지 이 잠금을 쥔다. 일반 작업의
        // 이름 경합은 막지 않고, 교체 작업만 이 경로를 다루지 못하게 기다린다.
        // 상태 잠금은 쥐지 않으므로 이동이 오래 걸려도 관찰을 막지 않는다.
        let _deletion_gate = inner.deletion_gate.lock().await;
        let job_id_owned = job_id.to_string();
        let prepared = inner
            .run_db_op(move |inner| {
                let connection = inner.db.lock();
                let Some(loaded) =
                    storage::load_job_for_recovery(&connection, inner.db.path(), &job_id_owned)?
                else {
                    return Ok(None);
                };
                if loaded.job.status != JobStatus::Completed
                    || (loaded.job.output_folder.is_none() && loaded.job.output_archive.is_none())
                {
                    return Ok(None);
                }
                let keys = deletion_reserved_keys(&loaded.job);
                // DB 잠금 안에서 예약을 세우므로 이름 후보를 기록하는 다른
                // 작업의 트랜잭션과 겹치지 않는다.
                inner.register_deleting_outputs(&keys);
                match plan_job_file_deletion(&connection, inner.db.path(), &loaded) {
                    Ok(plan) => Ok(Some((plan, keys))),
                    Err(error) => {
                        inner.release_deleting_outputs(&keys);
                        Err(error)
                    }
                }
            })
            .await?;
        let Some((plan, keys)) = prepared else {
            return Ok(self.snapshot());
        };
        let _deleting_guard = DeletingOutputsGuard {
            inner: Arc::clone(&inner),
            keys,
        };
        async {
            let mut last_snapshot = self.snapshot();
            for (part, path_plan) in [
                (DeletePathPart::Folder, plan.folder),
                (DeletePathPart::Archive, plan.archive),
            ] {
                let Some(DeletePathPlan { path, action }) = path_plan else {
                    continue;
                };
                match action {
                    DeletePathAction::Missing | DeletePathAction::Taken => {
                        last_snapshot = inner
                            .clear_output_path_and_publish(&plan.job_id, part)
                            .await?;
                    }
                    DeletePathAction::Move => {
                        let trash = Arc::clone(&inner.trash);
                        let trash_path = path.clone();
                        match inner.run_file_op(move || trash.recycle(&trash_path)).await {
                            Ok(()) => {
                                last_snapshot = inner
                                    .clear_output_path_and_publish(&plan.job_id, part)
                                    .await?;
                            }
                            Err(mut error) => {
                                if error.path.is_none() {
                                    error.path = Some(path.to_string_lossy().into_owned());
                                }
                                return Err(error);
                            }
                        }
                    }
                }
            }
            Ok(last_snapshot)
        }
        .await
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
        let Some(ControlPlan {
            started,
            wait_for,
            cleanup,
        }) = plan
        else {
            return Ok(self.snapshot());
        };
        // 빈 자리는 다음 대기 작업에 먼저 준다.
        inner.spawn_attempts(started);
        // 이전 worker가 끝나기를 기다리는 동안 shutdown이 lifecycle write를
        // 기다리지 않도록 read gate를 먼저 놓는다.
        drop(lifecycle);
        if let Some(attempt) = wait_for {
            attempt.wait_finished().await;
        }
        if let Some(cleanup) = cleanup {
            cleanup_staging(&inner, cleanup).await;
        }
        Ok(self.snapshot())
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
        // 표지 요청은 수명주기 읽기 잠금을 쥐지 않으므로 여기서 바로 끊는다.
        // 느린 네트워크 요청을 기다리지 않고, 이미 시작한 파일 쓰기만 아래의
        // `file_ops.wait_idle()`이 끝나기를 기다린다.
        self.inner.covers.begin_shutdown();
        // 목록 요청도 워커가 아니라 호출자의 future에서 돌므로 즉시 취소한다.
        self.inner.cancel_listing_requests();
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
        // 취소된 요청이 모두 사라진 뒤의 대기 표시를 마지막 스냅샷에 맞춘다.
        // 읽기만 하는 `snapshot()`은 상태를 바꾸지 않으므로 여기서 발행한다.
        {
            let mut state = self
                .inner
                .state
                .lock()
                .expect("engine state mutex poisoned");
            if self.inner.sync_rate_limit_locked(&mut state) {
                self.inner.publish_snapshot_locked(&mut state);
            }
        }
    }
}

impl Inner {
    fn snapshot(&self) -> EngineSnapshot {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        self.snapshot_locked(&mut state)
    }

    fn deleting_output_keys(&self) -> HashSet<String> {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .deleting_outputs
            .clone()
    }

    fn is_output_path_deleting(&self, path: &Path) -> bool {
        let key = naming::path_key(path);
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .deleting_outputs
            .contains(&key)
    }

    fn register_deleting_outputs(&self, keys: &HashSet<String>) {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .deleting_outputs
            .extend(keys.iter().cloned());
    }

    fn release_deleting_outputs(&self, keys: &HashSet<String>) {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .deleting_outputs
            .retain(|key| !keys.contains(key));
    }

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
        occurrences: Vec<(u64, Url, bool)>,
    ) -> Result<(SubmissionResult, Vec<StartedAttempt>), EngineError> {
        let mut connection = self.db.lock();
        let requested_articles = occurrences
            .iter()
            .map(|(article_id, _, _)| *article_id)
            .collect::<Vec<_>>();
        let history = storage::read_completed_history_for_articles(
            &connection,
            self.db.path(),
            &requested_articles,
        )?;
        let plan = {
            let state = self.state.lock().expect("engine state mutex poisoned");

            let active_before: HashSet<u64> = state
                .jobs
                .iter()
                .filter(|job| !job.status.is_terminal())
                .map(|job| job.article_id)
                .collect();
            let mut handled: HashSet<u64> = HashSet::new();
            let mut duplicate_articles: HashSet<u64> = HashSet::new();
            let mut duplicates: Vec<DuplicateArticle> = Vec::new();
            let mut already_downloaded: Vec<AlreadyDownloadedArticle> = Vec::new();
            let mut new_articles: Vec<(u64, Url, bool)> = Vec::new();
            let push_duplicate = |duplicate_articles: &mut HashSet<u64>,
                                  duplicates: &mut Vec<DuplicateArticle>,
                                  article_id: u64,
                                  reason: DuplicateReason| {
                if duplicate_articles.insert(article_id) {
                    duplicates.push(DuplicateArticle { article_id, reason });
                }
            };
            for (article_id, source_url, is_replacement) in occurrences {
                if active_before.contains(&article_id) {
                    push_duplicate(
                        &mut duplicate_articles,
                        &mut duplicates,
                        article_id,
                        DuplicateReason::AlreadyActive,
                    );
                    continue;
                }
                let record = history
                    .iter()
                    .find(|record| record.article_id == article_id);
                if !is_replacement {
                    if let Some(record) = record {
                        if handled.insert(article_id) {
                            already_downloaded.push(AlreadyDownloadedArticle {
                                article_id,
                                title: record.title.clone(),
                                completed_at: record.completed_at,
                                output_folder: record.output_folder.clone(),
                                output_archive: record.output_archive.clone(),
                            });
                        }
                        continue;
                    }
                }
                if !handled.insert(article_id) {
                    push_duplicate(
                        &mut duplicate_articles,
                        &mut duplicates,
                        article_id,
                        DuplicateReason::RepeatedInSubmission,
                    );
                    continue;
                }
                new_articles.push((article_id, source_url, is_replacement));
            }

            let existing_count = state.jobs.len();
            let mut candidates = claim_candidates(&state);
            candidates.extend(
                new_articles
                    .iter()
                    .map(|(article_id, _, _)| ClaimCandidate {
                        status: JobStatus::Queued,
                        article_id: *article_id,
                        running: false,
                    }),
            );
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
                            hold: state.hold.map(|hold| hold.kind),
                            rate_limit: state.rate_limit.clone(),
                        },
                        added: Vec::new(),
                        duplicates,
                        listings,
                        already_downloaded,
                    },
                    Vec::new(),
                ));
            }
            let new_specs = new_articles
                .iter()
                .enumerate()
                .map(
                    |(index, (article_id, source_url, is_replacement))| storage::NewJobSpec {
                        article_id: *article_id,
                        source_url: source_url.clone(),
                        is_replacement: *is_replacement,
                        status: if new_claim_flags[index] {
                            JobStatus::Resolving
                        } else {
                            JobStatus::Queued
                        },
                    },
                )
                .collect::<Vec<_>>();
            SubmissionPlan {
                listings,
                duplicates,
                already_downloaded,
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
                already_downloaded: plan.already_downloaded,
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
            plan_claims(&state, None)
        };
        self.persist_and_apply_claims(&mut connection, &claimed)
    }

    /// 대기 작업을 상태에 `resolving`으로 반영하고 시도를 등록한다.
    /// 호출자는 상태 잠금을 쥐고 있어야 한다.
    fn apply_claims_locked(state: &mut State, claimed: &[DownloadJob]) -> Vec<StartedAttempt> {
        for claimed_job in claimed {
            if let Some(job) = state.jobs.iter_mut().find(|job| job.id == claimed_job.id) {
                job.status = JobStatus::Resolving;
                job.error = None;
            }
        }
        claimed
            .iter()
            .map(|job| Self::register_attempt_locked(state, &job.id))
            .collect()
    }

    /// DB 연결 잠금을 쥔 채 대기 작업 클레임을 저장하고 상태에 반영한다.
    /// 저장에 실패해도 메모리 클레임으로 계속해 대기열이 멈추지 않게 한다.
    fn persist_and_apply_claims(
        &self,
        connection: &mut Connection,
        claimed: &[DownloadJob],
    ) -> Vec<StartedAttempt> {
        if claimed.is_empty() {
            return Vec::new();
        }
        if let Err(error) = storage::persist_claimed_jobs(connection, self.db.path(), claimed) {
            eprintln!(
                "HentaiPaw Downloader: could not persist Download Job claims; continuing from memory: {error}"
            );
        }
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let started = Self::apply_claims_locked(&mut state, claimed);
        self.publish_locked(&mut state);
        started
    }

    /// DB 연결 잠금을 얻고, 이 시도가 취소되지 않았으면 `operation`을 실행한다.
    /// 일시정지·취소는 같은 DB 연결 잠금을 쥔 채 취소 깃발을 세우므로, 이 잠금
    /// 안에서는 커밋된 쓰기와 취소 뒤의 쓰기가 갈린다. `operation`은 SQLite
    /// 작업을 끝낸 뒤에만 상태 잠금을 잡아야 한다.
    ///
    /// `plan_claim_indices`가 이전 시도가 남은 작업을 고르지 않으므로 한 작업의
    /// 시도는 언제나 하나다. 그래서 시도 id를 비교하지 않고 취소 깃발만 본다.
    async fn run_db_for_attempt<T, F>(
        self: &Arc<Self>,
        attempt: &Arc<Attempt>,
        operation: F,
    ) -> Result<T, JobError>
    where
        T: Send + 'static,
        F: FnOnce(&Arc<Self>, &mut Connection) -> Result<T, EngineError> + Send + 'static,
    {
        let attempt = Arc::clone(attempt);
        let result = self
            .run_db_op(move |inner| {
                let mut connection = inner.db.lock();
                if attempt.is_cancelled() {
                    return Ok(None);
                }
                operation(inner, &mut connection).map(Some)
            })
            .await;
        match result {
            Ok(Some(value)) => Ok(value),
            Ok(None) => Err(JobError::Stopped),
            Err(error) => Err(JobError::Failed(error)),
        }
    }

    /// 폴더를 옮기기 직전에 "취소되지 않았으면 공개 시작"을 한 번에 정한다.
    ///
    /// 일시정지·취소 전이와 같은 DB 연결 잠금 아래에서 취소 깃발을 확인하므로
    /// 취소가 먼저였으면 [`JobError::Stopped`]이고, 아니면 `publishing`을 켠다.
    async fn begin_publishing(self: &Arc<Self>, attempt: &Arc<Attempt>) -> Result<(), JobError> {
        let attempt_for_publish = Arc::clone(attempt);
        self.run_db_for_attempt(attempt, move |_, _| {
            attempt_for_publish.publishing.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await
    }

    async fn commit_job_for_attempt(
        self: &Arc<Self>,
        job: DownloadJob,
        attempt: &Arc<Attempt>,
    ) -> Result<(), JobError> {
        self.run_db_for_attempt(attempt, move |inner, connection| {
            storage::update_job_row(connection, inner.db.path(), &job)?;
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
            Ok(())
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
        attempt: &Arc<Attempt>,
    ) -> Result<(), JobError> {
        self.run_db_for_attempt(attempt, move |inner, connection| {
            storage::persist_slide_sequence(
                connection,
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
            Ok(())
        })
        .await
    }

    /// worker가 끝난 뒤 시도 등록을 지우고, 종료 결과와 비워진 슬롯을 쓸 수
    /// 있는 대기 작업을 한 트랜잭션으로 반영한다. `ending`이 `None`이면 종료
    /// 기록 없이 멈춘 시도다.
    ///
    /// lifecycle read gate가 shutdown과 이 시퀀스를 직렬화한다. DB 연결 잠금은
    /// 끝까지 유지하므로 제출·다른 종료·제어 명령과 직렬화되고, 상태 잠금은
    /// 계획할 때와 SQLite 뒤에 적용하고 스냅샷을 발행할 때만 잡는다.
    async fn finish_job(self: &Arc<Self>, attempt: Arc<Attempt>, ending: Option<JobEnding>) {
        let lifecycle = Arc::clone(&self.lifecycle).read_owned().await;
        let job_id = attempt.job_id.clone();
        let task_inner = Arc::clone(self);
        match task_inner
            .run_db_op(move |inner| {
                let _lifecycle = lifecycle;
                let started = inner.finish_job_blocking(&attempt, ending);
                inner.spawn_attempts(started);
                Ok(())
            })
            .await
        {
            Ok(()) => {}
            Err(error) => {
                eprintln!(
                    "HentaiPaw Downloader: could not finish Download Job {job_id} after its worker stopped: {error}"
                );
            }
        }
    }

    /// 작업 하나를 끝내거나 멈춘 시도를 정리하고, 비워진 슬롯을 쓸 수 있는
    /// 대기 작업을 클레임한다.
    ///
    /// 영속화 폴백은 [`storage::persist_ending_with_fallback`]에 맡기며, 그
    /// 반환값은 실제로 무엇이 커밋되었는지 알려 준다. 반환된 종료 상태는
    /// SQLite가 바쁘거나 최종 쓰기를 거부해도 슬롯을 비우도록 항상 메모리에
    /// 적용된다. 반환된 시도와 완료 신호는 터미널 스냅샷을 한 번 발행한 뒤
    /// 시작한다.
    fn finish_job_blocking(
        &self,
        attempt: &Arc<Attempt>,
        ending: Option<JobEnding>,
    ) -> Vec<StartedAttempt> {
        let job_id = attempt.job_id.as_str();
        let mut connection = self.db.lock();
        let allow_claims = !self.shutdown_requested.load(Ordering::SeqCst)
            && !self.shutting_down.load(Ordering::SeqCst);

        let (requested, claimed) = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            // `finish_job`은 시도마다 한 번만 불리므로 등록은 항상 남아 있다.
            state
                .running
                .remove(job_id)
                .expect("finished attempt was registered");
            let Some(index) = state.jobs.iter().position(|job| job.id == job_id) else {
                return Vec::new();
            };
            let active = matches!(
                state.jobs[index].status,
                JobStatus::Resolving | JobStatus::Downloading
            );
            let requested = match (ending, active) {
                (Some(ending), true) => {
                    let mut requested = state.jobs[index].clone();
                    match ending {
                        JobEnding::Completed(outputs) => {
                            let total = requested
                                .progress
                                .total
                                .unwrap_or(requested.progress.completed);
                            requested.status = JobStatus::Completed;
                            requested.progress.completed = total;
                            requested.progress.total = Some(total);
                            requested.error = None;
                            requested.output_folder = outputs.output_folder;
                            requested.output_archive = outputs.output_archive;
                        }
                        JobEnding::Failed(error) => {
                            requested.status = JobStatus::Failed;
                            requested.error = Some(error);
                            requested.output_folder = None;
                            requested.output_archive = None;
                        }
                    }
                    Some(requested)
                }
                // 종료 기록 없이 멈췄거나, 일시정지·취소가 먼저 상태를 바꿨다.
                _ => None,
            };
            let claimed = if allow_claims {
                plan_claims(
                    &state,
                    requested.as_ref().map(|requested| {
                        (
                            index,
                            ClaimCandidate {
                                status: requested.status,
                                article_id: requested.article_id,
                                running: false,
                            },
                        )
                    }),
                )
            } else {
                Vec::new()
            };
            (requested, claimed)
        };
        let Some(requested) = requested else {
            return self.persist_and_apply_claims(&mut connection, &claimed);
        };
        // Timestamp after taking the single writer lock.
        let completed_at = time::OffsetDateTime::now_utc();
        let persistence = storage::persist_ending_with_fallback(
            &mut connection,
            self.db.path(),
            &requested,
            &claimed,
            completed_at,
        );
        let EndingPersistence {
            ending: mut final_ending,
            outcome,
            fallback_error,
            superseded: superseded_jobs,
        } = persistence;
        if requested.status == JobStatus::Completed
            && requested.is_replacement
            && final_ending.status != JobStatus::Completed
        {
            // 완료 기록을 커밋하지 못했으므로, Failed 스냅샷을 내보내기 전에
            // 이전 결과물을 되돌린다. DB 연결 잠금을 쥔 채 실패 경로만
            // 동기적으로 복구한다.
            let original_error = final_ending.error.clone().unwrap_or_else(|| {
                EngineError::new(
                    ErrorCode::StorageError,
                    "The completion record could not be saved.",
                )
            });
            let rollback = match rollback_replacement_for_job(
                &connection,
                self.db.path(),
                Some(self),
                &final_ending.id,
            ) {
                Ok(outcome) => outcome,
                Err(error) => {
                    eprintln!(
                        "HentaiPaw Downloader: could not roll back Download Job {} after its completion record failed: {error}",
                        final_ending.id
                    );
                    RollbackOutcome::NotNeeded
                }
            };
            let error = ended_replacement_error(&final_ending.id, original_error, Ok(rollback));
            let _ = storage::replace_failed_job_error(
                &connection,
                self.db.path(),
                &final_ending.id,
                &error,
            );
            final_ending.error = Some(error);
        }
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
            current.output_archive = final_ending.output_archive.clone();
        }
        for job_id in superseded_jobs {
            state.jobs.retain(|job| job.id != job_id);
            state.job_settings.remove(&job_id);
        }
        let started = Self::apply_claims_locked(&mut state, &claimed);
        self.publish_locked(&mut state);
        started
    }

    /// 제어 명령 하나의 전이를 계획하고, 한 Immediate 트랜잭션으로 저장한 뒤
    /// 상태와 스냅샷에 적용한다. 통하지 않는 상태이거나 없는 작업이면 아무것도
    /// 바꾸지 않는다. 공개가 시작된 작업에 온 일시정지·취소는 상태를 바꾸지 않고
    /// 그 시도가 끝나기를 기다리기만 한다. DB 연결 잠금을 함수 끝까지 쥐므로
    /// 정리 계획을 읽는 동안 공개가 시작될 수 없다.
    fn control_job_blocking(
        &self,
        job_id: &str,
        command: JobCommand,
    ) -> Result<Option<ControlPlan>, EngineError> {
        let mut connection = self.db.lock();

        // 정리 계획은 SQLite를 읽으므로 상태 잠금 밖에서 세운다.
        let cleanup_root = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let Some(job) = state.jobs.iter().find(|job| job.id == job_id) else {
                return Ok(None);
            };
            if !command.applies_to(job.status) {
                return Ok(None);
            }
            if command.stops_attempt() {
                if let Some(attempt) = state
                    .running
                    .get(job_id)
                    .filter(|attempt| attempt.is_publishing())
                {
                    return Ok(Some(ControlPlan::wait_for(Arc::clone(attempt))));
                }
            }
            if command.cleans_staging() {
                state
                    .job_settings
                    .get(job_id)
                    .map(|settings| settings.download_root.clone())
            } else {
                None
            }
        };
        let cleanup = match cleanup_root {
            Some(download_root) => {
                storage::staging_cleanup_plan(&connection, self.db.path(), job_id, &download_root)?
            }
            None => None,
        };
        // 공개 중인 작업은 위에서 시도가 끝나기를 기다리기로 정했으므로 여기서는
        // 진행 중이 아닌 작업에 남은 백업을 먼저 되돌린다. 되돌리지 못하면
        // 상태를 바꾸지 않고 오류를 돌려준다.
        if let Some(loaded) = storage::load_job_for_recovery(&connection, self.db.path(), job_id)? {
            if !loaded.backups.is_empty() {
                match rollback_replacement_for_job(&connection, self.db.path(), Some(self), job_id)?
                {
                    RollbackOutcome::Failed(error) => return Err(error),
                    RollbackOutcome::Restored { .. } | RollbackOutcome::NotNeeded => {}
                }
            }
        }

        let (target, claimed_jobs, old_running) = {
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
            target.output_archive = None;
            if command == JobCommand::StartOver {
                target.progress = JobProgress::default();
                target.metadata = None;
            }
            let old_running = state.running.get(job_id).cloned();
            let mut claimed_jobs = plan_claims(
                &state,
                Some((
                    target_index,
                    ClaimCandidate {
                        status: target.status,
                        article_id: target.article_id,
                        running: state.running.contains_key(job_id),
                    },
                )),
            );
            if let Some(position) = claimed_jobs.iter().position(|job| job.id == job_id) {
                target.status = JobStatus::Resolving;
                target.error = None;
                claimed_jobs[position] = target.clone();
            }
            (target, claimed_jobs, old_running)
        };
        storage::persist_job_transition(
            &mut connection,
            self.db.path(),
            &target,
            &claimed_jobs,
            command == JobCommand::StartOver,
        )?;

        let started = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            if let Some(current) = state.jobs.iter_mut().find(|job| job.id == job_id) {
                current.status = target.status;
                current.error = target.error.clone();
                current.output_folder = None;
                current.output_archive = None;
                if command == JobCommand::StartOver {
                    current.progress = JobProgress::default();
                    current.metadata = None;
                }
            }
            if command.stops_attempt() {
                if let Some(running) = &old_running {
                    running.cancel();
                }
            }
            let started = Self::apply_claims_locked(&mut state, &claimed_jobs);
            self.publish_locked(&mut state);
            started
        };
        let wait_for = if command.stops_attempt() {
            old_running
        } else {
            None
        };
        Ok(Some(ControlPlan {
            started,
            wait_for,
            cleanup,
        }))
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

    /// 호출자가 DB 연결 잠금을 쥔 채 작업 하나를 목록에서 없앤다.
    /// 상태가 맞지 않거나 없는 작업은 아무것도 바꾸지 않는다.
    fn remove_job_with_connection(
        &self,
        conn: &Connection,
        db_path: &Path,
        job_id: &str,
        memory_status: Option<JobStatus>,
    ) -> Result<EngineSnapshot, EngineError> {
        let Some(loaded) = storage::load_job_for_recovery(conn, db_path, job_id)? else {
            return Ok(self.snapshot());
        };
        let effective_status = memory_status
            .filter(|status| status.is_terminal())
            .unwrap_or(loaded.job.status);
        match effective_status {
            JobStatus::Completed => {
                Self::remove_completed_job_with_connection(conn, db_path, &loaded)?;
            }
            JobStatus::Failed | JobStatus::Cancelled => {
                match rollback_replacement_for_job(conn, db_path, Some(self), job_id)? {
                    RollbackOutcome::Failed(error) => {
                        return Err(match error.code {
                            ErrorCode::ReplacementBackupRemaining | ErrorCode::IoError => error,
                            _ => {
                                let mut mapped =
                                    EngineError::new(ErrorCode::IoError, error.message);
                                mapped.path = error.path;
                                mapped
                            }
                        });
                    }
                    RollbackOutcome::Restored { .. } | RollbackOutcome::NotNeeded => {}
                }
                cleanup_staging_for_job(conn, db_path, job_id, &loaded.settings.download_root)?;
                storage::delete_job_row(conn, db_path, job_id)?;
            }
            _ => return Ok(self.snapshot()),
        }
        Ok(self.forget_jobs_and_publish(&[job_id.to_string()]))
    }

    /// 호출자가 DB 연결 잠금을 쥔 채 완료 작업 하나를 목록에서 없앤다.
    /// 완료 작업의 백업은 `pending_cleanup`이 따로 맡으므로 staging만 정리한 뒤
    /// 행을 삭제한다.
    fn remove_completed_job_with_connection(
        conn: &Connection,
        db_path: &Path,
        loaded: &LoadedJob,
    ) -> Result<(), EngineError> {
        cleanup_staging_for_job(
            conn,
            db_path,
            &loaded.job.id,
            &loaded.settings.download_root,
        )?;
        storage::delete_job_row(conn, db_path, &loaded.job.id)
    }

    /// 호출자가 DB 연결 잠금을 쥔 채 완료된 작업을 모두 정리할 수 있는지 본다.
    /// 뒤처리 중인 worker가 있으면 아무것도 바꾸지 않고 그 신호를 돌려준다.
    fn clear_completed_jobs_attempt(
        &self,
        connection: &Connection,
    ) -> Result<ClearCompletedAttempt, EngineError> {
        let completed = storage::load_jobs(connection, self.db.path())?
            .into_iter()
            .filter(|loaded| loaded.job.status == JobStatus::Completed)
            .collect::<Vec<_>>();
        if completed.is_empty() {
            return Ok(ClearCompletedAttempt::Done(Ok(self.snapshot())));
        }
        let waiting = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            completed
                .iter()
                .filter_map(|loaded| {
                    state
                        .post_processing
                        .get(&loaded.job.id)
                        .map(watch::Sender::subscribe)
                })
                .collect::<Vec<_>>()
        };
        if !waiting.is_empty() {
            return Ok(ClearCompletedAttempt::Wait(waiting));
        }
        Ok(ClearCompletedAttempt::Done(
            self.clear_completed_jobs_with_connection(connection, completed),
        ))
    }

    /// 호출자가 DB 연결 잠금을 쥔 채 완료된 작업을 모두 정리한다.
    fn clear_completed_jobs_with_connection(
        &self,
        connection: &Connection,
        completed: Vec<LoadedJob>,
    ) -> Result<EngineSnapshot, EngineError> {
        let mut removed = Vec::new();
        let mut first_error = None;
        for loaded in completed {
            let result =
                Self::remove_completed_job_with_connection(connection, self.db.path(), &loaded);
            match result {
                Ok(()) => removed.push(loaded.job.id),
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        let snapshot = (!removed.is_empty()).then(|| self.forget_jobs_and_publish(&removed));
        match (first_error, snapshot) {
            (Some(error), _) => Err(error),
            (None, Some(snapshot)) => Ok(snapshot),
            (None, None) => Ok(self.snapshot()),
        }
    }

    /// 목록에서 사라진 작업을 메모리 상태에서 지우고 스냅샷을 한 번 발행한다.
    fn forget_jobs_and_publish(&self, removed: &[String]) -> EngineSnapshot {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        state
            .jobs
            .retain(|job| !removed.iter().any(|id| id == &job.id));
        for job_id in removed {
            state.job_settings.remove(job_id);
            state.running.remove(job_id);
            state.post_processing.remove(job_id);
        }
        self.publish_snapshot_locked(&mut state)
    }

    /// 휴지통으로 보낸(또는 이미 없던) 결과물 종류의 저장 위치를 DB와 메모리에서
    /// 비우고 새 스냅샷을 발행한다.
    async fn clear_output_path_and_publish(
        self: &Arc<Self>,
        job_id: &str,
        part: DeletePathPart,
    ) -> Result<EngineSnapshot, EngineError> {
        let job_id_owned = job_id.to_string();
        self.run_db_op(move |inner| {
            let connection = inner.db.lock();
            storage::clear_job_output_field(
                &connection,
                inner.db.path(),
                &job_id_owned,
                matches!(part, DeletePathPart::Folder),
            )?;
            let mut state = inner.state.lock().expect("engine state mutex poisoned");
            if let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id_owned) {
                match part {
                    DeletePathPart::Folder => job.output_folder = None,
                    DeletePathPart::Archive => job.output_archive = None,
                }
            }
            Ok(inner.publish_snapshot_locked(&mut state))
        })
        .await
    }

    /// 검증 기록이 커밋된 **Slide** 수로 진행률을 갱신한다.
    ///
    /// 호출자는 DB 연결 잠금을 쥐고 있어야 한다. 진행률은 커밋된 검증 기록과
    /// 같은 SQLite 트랜잭션 뒤에 메모리 상태에 적용해, 그 사이에 들어온
    /// 일시정지 전이가 뒤처진 진행률을 저장하지 않게 한다. 받아 둔 **Slide**가
    /// 없던 작업에 처음으로 **Slide**가 생기면 화면이 다음 진행률 간격을
    /// 기다리지 않고 알 수 있도록 상태 변경과 같은 전체 Snapshot을 즉시
    /// 발행한다. 그 뒤 증가는 단일 진행률 발행기가 간격을 지켜 발행한다.
    fn update_progress_locked(&self, job_id: &str, completed: u32) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
            return;
        };
        let first_verified_slide = job.progress.completed == 0 && completed > 0;
        job.progress.completed = completed;
        if first_verified_slide {
            self.publish_locked(&mut state);
        }
    }

    /// 복구한 작업이 이어서 내려받기 시작함을 표시한다.
    ///
    /// 검증된 **Slide** 수에서 이어지는 진행률과 상태만 메모리에 적용한다.
    /// 복구 경로에서는 이 시점에 추가 DB 쓰기를 하지 않아 끝나지 않은 작업의
    /// 기록을 불필요하게 막지 않는다.
    /// 일시정지·취소가 먼저 받아들여졌으면 상태가 이미 `paused`·`cancelled`라
    /// 아래 상태 확인에서 빠진다.
    fn mark_downloading(&self, job_id: &str, completed: u32, total: u32) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
            return;
        };
        if !matches!(job.status, JobStatus::Resolving | JobStatus::Downloading) {
            return;
        }
        job.status = JobStatus::Downloading;
        job.error = None;
        job.output_folder = None;
        job.output_archive = None;
        job.progress = JobProgress {
            completed,
            total: Some(total),
            bytes_per_second: None,
        };
        self.publish_locked(&mut state);
    }

    /// 받는 중인 작업의 속도만 다시 계산해 상태에 반영한다. 보류 중이거나 받는
    /// 중이 아닌 작업의 속도는 지우고 추적기도 버린다.
    fn refresh_speeds_locked(&self, state: &mut State, now: StdInstant) {
        let hold_active = state.hold.is_some();
        let State { jobs, speed, .. } = state;
        for job in jobs.iter_mut() {
            if hold_active || job.status != JobStatus::Downloading {
                job.progress.bytes_per_second = None;
            } else {
                job.progress.bytes_per_second = speed
                    .get_mut(job.id.as_str())
                    .and_then(|tracker| tracker.bytes_per_second(now));
            }
        }
        if hold_active {
            speed.clear();
        } else {
            speed.retain(|id, _| {
                jobs.iter()
                    .any(|job| job.id == *id && job.status == JobStatus::Downloading)
            });
        }
    }

    /// 현재 상태의 완전한 스냅샷을 만든다. revision은 올리지 않으므로 발행하지
    /// 않고 읽기만 하는 `snapshot()`과 명령 응답이 쓴다.
    fn snapshot_locked(&self, state: &mut State) -> EngineSnapshot {
        self.refresh_speeds_locked(state, StdInstant::now());
        EngineSnapshot {
            revision: state.revision,
            jobs: state.jobs.clone(),
            hold: state.hold.map(|hold| hold.kind),
            rate_limit: state.rate_limit.clone(),
        }
    }

    /// 전송 계층이 추적하는 요청 제한 대기 상태를 화면용 값으로 바꾼다.
    fn current_rate_limit(&self) -> Option<RateLimitState> {
        let waits = self.transport.rate_limit_waits();
        if waits.is_empty() {
            return None;
        }
        let mut jobs = Vec::new();
        let mut listings = Vec::new();
        for wait in waits {
            match wait.waiter {
                RateLimitWaiter::Job(job_id) => jobs.push(RateLimitJobWait {
                    job_id,
                    resume_at: safe_resume_at(wait.resume_at),
                }),
                RateLimitWaiter::Listing(request_id) => listings.push(RateLimitListingWait {
                    request_id,
                    resume_at: safe_resume_at(wait.resume_at),
                }),
            }
        }
        if jobs.is_empty() && listings.is_empty() {
            return None;
        }
        jobs.sort_by(|left, right| left.job_id.cmp(&right.job_id));
        listings.sort_by(|left, right| left.request_id.cmp(&right.request_id));
        Some(RateLimitState { jobs, listings })
    }

    /// 저장된 대기 상태를 지금 전송 계층의 대기 목록과 맞춘다. 값이 바뀌었으면
    /// `true`다. 호출자는 상태 잠금을 쥐고 있어야 한다.
    fn sync_rate_limit_locked(&self, state: &mut State) -> bool {
        let current = self.current_rate_limit();
        if state.rate_limit == current {
            false
        } else {
            state.rate_limit = current;
            true
        }
    }

    /// 상태 변경 전체 스냅샷을 즉시 발행한다. 상태 잠금을 쥔 채 호출해야 하며
    /// 잠금은 발행이 끝날 때까지 유지해 revision 순서와 최신 상태 일치를
    /// 보장한다.
    fn publish_full_locked(&self, state: &mut State, now: StdInstant) -> EngineSnapshot {
        self.sync_rate_limit_locked(state);
        self.refresh_speeds_locked(state, now);
        state.revision += 1;
        let snapshot = EngineSnapshot {
            revision: state.revision,
            jobs: state.jobs.clone(),
            hold: state.hold.map(|hold| hold.kind),
            rate_limit: state.rate_limit.clone(),
        };
        state.published_progress = snapshot
            .jobs
            .iter()
            .map(|job| (job.id.clone(), job.progress))
            .collect();
        let _ = self
            .updates_tx
            .send(EngineUpdate::Snapshot(snapshot.clone()));
        self.snapshot_tx.send_replace(snapshot.clone());
        snapshot
    }

    fn publish_locked(&self, state: &mut State) {
        let _ = self.publish_full_locked(state, StdInstant::now());
    }

    /// Publishes like [`Self::publish_locked`] and returns the snapshot to a
    /// caller that needs it.
    fn publish_snapshot_locked(&self, state: &mut State) -> EngineSnapshot {
        self.publish_full_locked(state, StdInstant::now())
    }

    /// 진행률과 속도만 바뀐 작업이 있으면 다음 revision으로 진행률 갱신을
    /// 발행한다. 상태 변경 전체 스냅샷은 이 간격을 기다리지 않고 따로 발행되므로
    /// 이 갱신의 `base_revision` 뒤에는 진행률·속도 말고 다른 변경이 없다.
    fn flush_progress_tick(&self, now: StdInstant) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        self.refresh_speeds_locked(&mut state, now);
        let changed = {
            let State {
                jobs,
                published_progress,
                ..
            } = &mut *state;
            let mut changed = Vec::new();
            for job in jobs.iter() {
                if published_progress.get(&job.id) != Some(&job.progress) {
                    changed.push(JobProgressEntry {
                        id: job.id.clone(),
                        progress: job.progress,
                    });
                }
            }
            changed
        };
        if changed.is_empty() {
            return;
        }
        state.revision += 1;
        let revision = state.revision;
        for entry in &changed {
            state
                .published_progress
                .insert(entry.id.clone(), entry.progress);
        }
        let update = JobProgressUpdate {
            base_revision: revision - 1,
            revision,
            jobs: changed,
        };
        let _ = self.updates_tx.send(EngineUpdate::Progress(update));
    }

    /// **Slide** 본문에서 실제로 받은 바이트를 그 작업의 현재 시도에 더한다.
    ///
    /// 일시정지·취소됐거나, 작업 상태가 받는 중이 아니거나 보류 중이면 버린다.
    /// 문서 요청은 호출자가 이 함수를 부르지 않는다.
    fn record_received_bytes(&self, attempt: &Arc<Attempt>, bytes: u64) {
        if attempt.is_cancelled() {
            return;
        }
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if state.hold.is_some() {
            return;
        }
        let downloading = state
            .jobs
            .iter()
            .any(|job| job.id == attempt.job_id && job.status == JobStatus::Downloading);
        if !downloading {
            return;
        }
        state
            .speed
            .entry(attempt.job_id.clone())
            .or_default()
            .record(StdInstant::now(), bytes);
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

    /// 보류가 바뀌면 스냅샷을 발행하고 기다리는 작업에 알린다.
    /// 호출자는 상태 잠금을 쥐고 있어야 한다.
    fn publish_hold_locked(&self, state: &mut State) {
        // 보류가 걸리거나 풀릴 때 이전 다운로드 기간의 속도 추적을 버린다.
        state.speed.clear();
        self.hold_tx.send_replace(state.hold);
        self.hold_present_tx.send_replace(state.hold.is_some());
        self.publish_locked(state);
    }

    /// 새 보류를 계획한다. 이미 보류가 있으면 `None`을 돌려주며, 부른 쪽은
    /// 그 보류에 합류해 함께 기다린다. 호출자는 상태 잠금을 쥐고 있어야 한다.
    fn start_hold_locked(&self, state: &mut State, kind: QueueHold) -> Option<ActiveHold> {
        if state.hold.is_some() {
            return None;
        }
        state.next_hold_serial += 1;
        let hold = ActiveHold {
            serial: state.next_hold_serial,
            kind,
            next_probe_at: Instant::now() + self.transport.connection_probe_interval(),
            probing: false,
        };
        state.hold = Some(hold);
        Some(hold)
    }

    /// 사이트 출처의 챌린지로 Clearance 보류를 건다. 이미 보류가 있으면 합류한다.
    ///
    /// `generation`은 요청을 보낼 때의 세션 세대다. 상태 잠금 안에서 지금 세대가
    /// 더 크면 그 사이 새 세션이 설치된 것이므로 보류를 걸지 않고 돌아간다.
    /// 새 보류를 걸었으면 세션 세대가 바뀔 때 보류를 풀 감시자를 띄우고, 셸에
    /// 알려 인증 창을 저절로 한 번 열게 한다(`rejected`면 열지 않는다). 상태
    /// 잠금 안에서 확인한 뒤 취소된 시도는 보류·스냅샷·인증 흐름 없이
    /// [`JobError::Stopped`]로 끝난다.
    async fn report_challenge(
        self: &Arc<Self>,
        attempt: &Attempt,
        challenged_url: Url,
        rejected: bool,
        generation: u64,
    ) -> Result<(), JobError> {
        let created = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            if attempt.is_cancelled() {
                return Err(JobError::Stopped);
            }
            if self.transport.session_generation() > generation {
                return Ok(());
            }
            let hold =
                self.start_hold_locked(&mut state, QueueHold::ClearanceRequired { rejected });
            if hold.is_some() {
                self.publish_hold_locked(&mut state);
            }
            hold
        };
        let Some(hold) = created else {
            return Ok(());
        };
        self.spawn_clearance_watcher(hold.serial, generation);
        Arc::clone(&self.clearance)
            .challenge_received(challenged_url, rejected)
            .await;
        Ok(())
    }

    /// 호스트의 연결 수립 예산이 바닥났을 때 Network 보류를 건다.
    ///
    /// 상태 잠금 안에서 확인한 뒤 취소된 시도는 보류와 스냅샷을 남기지 않고
    /// [`JobError::Stopped`]로 끝난다.
    fn report_connection_exhausted(&self, attempt: &Attempt) -> Result<(), JobError> {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        if self
            .start_hold_locked(&mut state, QueueHold::NetworkBlocked)
            .is_some()
        {
            self.publish_hold_locked(&mut state);
        }
        Ok(())
    }

    /// 이 번호의 보류를 푼다. 보류가 이미 다른 것으로 바뀌었으면 아무것도 하지 않는다.
    fn finish_hold(&self, serial: u64) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if state.hold.as_ref().map(|hold| hold.serial) != Some(serial) {
            return;
        }
        state.hold = None;
        self.publish_hold_locked(&mut state);
    }

    /// 이 세대로 요청이 하나라도 성공했는지.
    fn session_succeeded(&self, generation: u64) -> bool {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .succeeded_generation
            >= generation
    }

    /// 지금 세대로 성공한 요청이 있음을 기록한다. 세대가 바뀐 뒤 도착한 늦은
    /// 성공은 새 세대의 성공으로 치지 않는다.
    fn record_session_success(&self, generation: u64) {
        if generation != self.transport.session_generation() {
            return;
        }
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        state.succeeded_generation = state.succeeded_generation.max(generation);
    }

    fn spawn_clearance_watcher(self: &Arc<Self>, serial: u64, generation: u64) {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return;
        }
        let handle = tokio::runtime::Handle::current().spawn(watch_clearance_hold(
            Arc::clone(self),
            serial,
            generation,
        ));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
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

    /// 상태 잠금을 쥔 채 새 시도와 완료 신호 수신자를 등록한다. 반환된 값은
    /// worker로 넘긴다.
    fn register_attempt_locked(state: &mut State, job_id: &str) -> StartedAttempt {
        let (attempt, worker_done) = Attempt::new(job_id, false);
        state
            .running
            .insert(job_id.to_string(), Arc::clone(&attempt));
        (attempt, worker_done)
    }

    fn spawn_attempt(
        self: &Arc<Self>,
        attempt: Arc<Attempt>,
        worker_done: watch::Receiver<()>,
    ) -> bool {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return false;
        }
        let handle = tokio::runtime::Handle::current().spawn(run_job(
            Arc::clone(self),
            attempt,
            worker_done,
        ));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
        true
    }

    /// `spawn_attempt`가 이미 종료 중이면 `false`를 돌려주므로, 시작을 한
    /// 곳에서 끊고 반복문마다 종료 깃발을 다시 확인하지 않는다. 시작하지 못한
    /// 시도의 완료 신호 수신자는 시도 목록을 버릴 때 함께 닫힌다.
    fn spawn_attempts(self: &Arc<Self>, attempts: impl IntoIterator<Item = StartedAttempt>) {
        for (attempt, worker_done) in attempts {
            if !self.spawn_attempt(attempt, worker_done) {
                break;
            }
        }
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

    /// 완료·취소된 작업이 남긴 staging 정리를 백그라운드에서 시작한다.
    ///
    /// `open`은 이 작업을 기다리지 않는다. 작업 목록에 등록하므로 shutdown이
    /// 중단하고, 파일 작업은 [`Self::run_file_op`]으로 추적되어 종료가 끝까지
    /// 기다린다.
    fn spawn_staging_cleanup(self: &Arc<Self>) -> bool {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return false;
        }
        let handle =
            tokio::runtime::Handle::current().spawn(cleanup_terminal_staging(Arc::clone(self)));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
        true
    }

    fn begin_shutdown(&self) -> Vec<JoinHandle<()>> {
        // 종료 표시를 먼저 세워 새 제출·클레임·시작을 막고, 그다음 진행 중인
        // 파일 작업(특히 `.cbz` 만들기·검증)이 취소 깃발을 보고 곧바로
        // 멈추도록 모든 활성 시도를 취소한다.
        self.shutdown_requested.store(true, Ordering::SeqCst);
        self.shutting_down.store(true, Ordering::SeqCst);
        self.covers.begin_shutdown();
        self.cancel_listing_requests();
        {
            let state = self.state.lock().expect("engine state mutex poisoned");
            for attempt in state.running.values() {
                attempt.cancel();
            }
        }
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        std::mem::take(&mut *tasks)
    }

    fn cancel_listing_requests(&self) {
        let attempts = self
            .listing_requests
            .lock()
            .expect("listing requests mutex poisoned")
            .cancel_all();
        let _state = self.state.lock().expect("engine state mutex poisoned");
        for attempt in attempts {
            attempt.cancel();
        }
    }
}

/// 앱 전체에 하나뿐인 진행률·속도 발행기.
///
/// 매번 깨어난 시각에서 [`PROGRESS_INTERVAL`] 뒤를 다음 시각으로 잡아 간격이
/// 짧아지지 않게 한다(밀린 tick을 몰아서 보내지 않는다). 값이 바뀐 작업이 없으면
/// 아무것도 발행하지 않는다.
async fn progress_ticker(inner: Arc<Inner>) {
    let mut next = tokio::time::Instant::now() + PROGRESS_INTERVAL;
    loop {
        tokio::time::sleep_until(next).await;
        next = tokio::time::Instant::now() + PROGRESS_INTERVAL;
        if inner.shutting_down.load(Ordering::SeqCst) {
            break;
        }
        inner.flush_progress_tick(StdInstant::now());
    }
}

/// 요청 제한 대기 상태가 바뀔 때만 전체 스냅샷을 발행한다.
///
/// 남은 시간이 줄어드는 것은 값이 아니므로(재개 시각만 싣는다) 여기서 발행하지
/// 않는다. 표지만 대기하는 변경은 추적 목록에 없으므로 값이 같아 발행하지 않는다.
async fn publish_rate_limit_changes(inner: Arc<Inner>, mut changes: watch::Receiver<u64>) {
    loop {
        if changes.changed().await.is_err() {
            return;
        }
        if inner.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let mut state = inner.state.lock().expect("engine state mutex poisoned");
        if !inner.sync_rate_limit_locked(&mut state) {
            continue;
        }
        inner.publish_snapshot_locked(&mut state);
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
        output_mode: OutputMode::Folder,
    });
    recover_unfinished_replacements_at_startup(&connection, database_path)?;
    let loaded = storage::load_and_recover_jobs(&mut connection, database_path)?;
    let mut jobs = Vec::with_capacity(loaded.len());
    let mut job_settings = HashMap::with_capacity(loaded.len());
    for LoadedJob {
        job,
        settings: captured,
        backups: _,
        final_folder: _,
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

struct RollbackInput {
    target: PathBuf,
    backups: ReplacementBackups,
    mode: OutputMode,
    staging: Option<OwnedStagingFolder>,
    slides: Vec<SlideRecord>,
    sidecars: Vec<(String, Vec<u8>)>,
    archive_entries: Vec<ArchiveEntry>,
}

/// 실패·취소·일시정지 상태로 남은 교체 작업의 되돌리기에 필요한 새 결과물
/// 기대값을 읽는다. 새 결과물이 아직 staging에 남아 있으면 기록에서, 이미
/// 놓였다면 최종 경로 검증에서 **Slide**를 가져온다.
fn prepare_rollback_input(
    conn: &Connection,
    db_path: &Path,
    loaded: &LoadedJob,
    target: PathBuf,
) -> Result<RollbackInput, EngineError> {
    let download_root = &loaded.settings.download_root;
    let (sequence_staging, slides, slide_count) = match storage::load_stored_record(
        conn,
        db_path,
        &loaded.job.id,
        download_root,
        &loaded.settings.output_template,
        loaded.job.metadata.as_ref(),
    )? {
        storage::StoredRecord::Valid(sequence) => {
            let total = sequence.total();
            let (staging, _, slides) = sequence.into_parts();
            (Some(staging), slides, total)
        }
        storage::StoredRecord::Absent | storage::StoredRecord::Invalid(_) => (None, Vec::new(), 0),
    };
    let staging = match sequence_staging {
        Some(staging) => Some(staging),
        None => storage::load_owned_staging_folder(conn, db_path, &loaded.job.id, download_root)?,
    };
    let sidecars = loaded
        .settings
        .metadata_sidecars
        .then(|| {
            loaded.job.metadata.as_ref().map(|metadata| {
                sidecar::metadata_sidecars(metadata, &loaded.job.source_url, slide_count)
            })
        })
        .flatten()
        .unwrap_or_default();
    let archive_entries = if !slides.is_empty() && slides.iter().all(SlideRecord::is_verified) {
        archive_entries(&slides, &sidecars)
    } else {
        Vec::new()
    };
    Ok(RollbackInput {
        target,
        backups: loaded.backups.clone(),
        mode: loaded.settings.output_mode,
        staging,
        slides,
        sidecars,
        archive_entries,
    })
}

fn replacement_backup_remaining_error(
    failure: &replacement::BackupOperationFailure,
) -> EngineError {
    let mut message = String::from(
        "The completed files could not be replaced and the previous files could not be restored.",
    );
    if !failure.leftovers.is_empty() {
        let locations = failure
            .leftovers
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        message.push_str(&format!(
            " The previous files remain intact at the recorded backup location: {locations}."
        ));
    }
    if !failure.detail.is_empty() {
        message.push(' ');
        message.push_str(&failure.detail);
    }
    let error = EngineError::new(ErrorCode::ReplacementBackupRemaining, message);
    match failure.leftovers.first() {
        Some(path) => error.with_path(path.to_string_lossy()),
        None => error,
    }
}

fn replacement_failed_error(original: EngineError, target: Option<&Path>) -> EngineError {
    let path = original
        .path
        .or_else(|| target.map(|target| target.to_string_lossy().into_owned()));
    let error = EngineError::new(
        ErrorCode::ReplacementFailed,
        format!(
            "Could not replace the completed files; the previous files remain in their original location. {}",
            original.message
        ),
    );
    match path {
        Some(path) => error.with_path(path),
        None => error,
    }
}

fn replacement_restored_error() -> EngineError {
    EngineError::new(
        ErrorCode::ReplacementFailed,
        "The replacement could not be completed. The previous files were restored to their original location.",
    )
}

/// 작업 하나의 교체 되돌리기 결과.
enum RollbackOutcome {
    /// 백업 기록이 없다.
    NotNeeded,
    /// 이전 결과물을 원래 자리로 되돌리고 기록을 비웠다.
    Restored { target: PathBuf },
    /// 되돌리지 못했다. 남은 백업이 있으면 `replacement_backup_remaining`,
    /// 없으면 `replacement_failed`다.
    Failed(EngineError),
}

/// 시도가 끝난 교체 작업의 되돌리기 결과로 사용자에게 보여 줄 최종 오류를 정한다.
fn ended_replacement_error(
    job_id: &str,
    original: EngineError,
    rollback: Result<RollbackOutcome, EngineError>,
) -> EngineError {
    match rollback {
        Ok(RollbackOutcome::Restored { target }) => {
            replacement_failed_error(original, Some(&target))
        }
        Ok(RollbackOutcome::Failed(error))
            if error.code == ErrorCode::ReplacementBackupRemaining =>
        {
            error
        }
        Ok(RollbackOutcome::Failed(error)) => {
            eprintln!(
                "HentaiPaw Downloader: replacement rollback of Download Job {job_id} did not finish cleanly: {}",
                error.message
            );
            replacement_failed_error(original, None)
        }
        Ok(RollbackOutcome::NotNeeded) => original,
        Err(error) => {
            eprintln!(
                "HentaiPaw Downloader: could not roll back the replacement Download Job {job_id}: {error}"
            );
            original
        }
    }
}

/// 작업 하나의 백업 기록을 읽고, 이전 결과물을 되돌린 뒤 기록을 비우고,
/// 실패한 작업의 오류를 실제 상태에 맞춰 DB·메모리·스냅샷에 반영한다.
///
/// 백업 기록이 없는 작업은 교체를 시작하지 않은 작업이므로 결과물을 지우지
/// 않는다. 백업 기록은 있는데 복원 대상이 없으면 `NotNeeded`가 아니라
/// `replacement_backup_remaining`으로 실패한다. 호출자는 DB 연결 잠금을 쥐고
/// 있어야 하며, `inner`가 있으면 오류 갱신을 메모리와 스냅샷에도 반영한다.
fn rollback_replacement_for_job(
    conn: &Connection,
    db_path: &Path,
    inner: Option<&Inner>,
    job_id: &str,
) -> Result<RollbackOutcome, EngineError> {
    let Some(loaded) = storage::load_job_for_recovery(conn, db_path, job_id)? else {
        return Ok(RollbackOutcome::NotNeeded);
    };
    if loaded.backups.is_empty() {
        return Ok(RollbackOutcome::NotNeeded);
    }
    let download_root = loaded.settings.download_root.clone();
    staging::ensure_download_root_accessible(&download_root)?;
    let outcome = rollback_loaded_replacement(conn, db_path, job_id, &loaded, &download_root)?;

    // 되돌리기 결과에 맞춰 실패 작업의 오류를 DB와 메모리·스냅샷에 반영한다.
    // 성공 시에는 남은 백업 오류를, 남은 백업 실패 시에는 저장된 오류 종류와
    // 관계없이 새 결과를 쓴다.
    let refreshed = match &outcome {
        RollbackOutcome::Restored { .. } => {
            let Some(current) = storage::load_job_for_recovery(conn, db_path, job_id)? else {
                return Ok(outcome);
            };
            if current.job.status == JobStatus::Failed
                && current
                    .job
                    .error
                    .as_ref()
                    .is_some_and(|error| error.code == ErrorCode::ReplacementBackupRemaining)
            {
                let restored = replacement_restored_error();
                storage::replace_failed_job_error(conn, db_path, job_id, &restored)?;
                Some(restored)
            } else {
                None
            }
        }
        RollbackOutcome::Failed(error) if error.code == ErrorCode::ReplacementBackupRemaining => {
            let Some(current) = storage::load_job_for_recovery(conn, db_path, job_id)? else {
                return Ok(outcome);
            };
            if current.job.status == JobStatus::Failed {
                storage::replace_failed_job_error(conn, db_path, job_id, error)?;
                Some(error.clone())
            } else {
                None
            }
        }
        _ => None,
    };
    if let Some(inner) = inner {
        let mut state = inner.state.lock().expect("engine state mutex poisoned");
        let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
            return Ok(outcome);
        };
        let mut changed = false;
        if let Some(error) = refreshed {
            job.error = Some(error);
            changed = true;
        } else if matches!(&outcome, RollbackOutcome::Restored { .. })
            && job.status == JobStatus::Failed
            && job
                .error
                .as_ref()
                .is_some_and(|error| error.code == ErrorCode::ReplacementBackupRemaining)
        {
            job.error = Some(replacement_restored_error());
            changed = true;
        }
        if changed {
            inner.publish_locked(&mut state);
        }
    }
    Ok(outcome)
}

/// 다운로드 루트 접근성 확인을 마친 작업의 백업을 실제로 되돌린다.
fn rollback_loaded_replacement(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    loaded: &LoadedJob,
    download_root: &Path,
) -> Result<RollbackOutcome, EngineError> {
    let Some(raw_target) = loaded.final_folder.clone() else {
        let failure = replacement::backup_remaining_failure(
            &loaded.backups,
            format!(
                "Download Job {job_id} has recorded replacement backups but no recorded target."
            ),
        );
        return Ok(RollbackOutcome::Failed(replacement_backup_remaining_error(
            &failure,
        )));
    };
    let Some(metadata) = loaded.job.metadata.as_ref() else {
        let failure = replacement::backup_remaining_failure(
            &loaded.backups,
            format!(
                "Download Job {job_id} has recorded replacement backups but no Article metadata for its target."
            ),
        );
        return Ok(RollbackOutcome::Failed(replacement_backup_remaining_error(
            &failure,
        )));
    };
    let target_by_name = match staging::recover_final_folder(
        download_root,
        &loaded.settings.output_template,
        metadata,
        &raw_target,
    ) {
        Ok(target) => target.path().to_path_buf(),
        Err(detail) => {
            let failure = replacement::backup_remaining_failure(
                &loaded.backups,
                format!(
                    "Download Job {job_id} has recorded replacement backups but its recorded target is not an owned output name: {detail}"
                ),
            );
            return Ok(RollbackOutcome::Failed(replacement_backup_remaining_error(
                &failure,
            )));
        }
    };
    let input = prepare_rollback_input(conn, db_path, loaded, target_by_name)?;
    let context = replacement::RollbackContext {
        download_root,
        job_id,
        target: &input.target,
        mode: input.mode,
        staging: input.staging.as_ref(),
        slides: &input.slides,
        sidecars: &input.sidecars,
        archive_entries: &input.archive_entries,
    };
    let outcome = match replacement::rollback_replacement(&context, &input.backups) {
        Ok(()) => {
            storage::clear_replacement_after_rollback(conn, db_path, job_id)?;
            RollbackOutcome::Restored {
                target: input.target,
            }
        }
        Err(failure) if failure.leftovers.is_empty() => RollbackOutcome::Failed(EngineError::new(
            ErrorCode::ReplacementFailed,
            format!(
                "The replacement could not be restored cleanly: {}",
                failure.detail
            ),
        )),
        Err(failure) => RollbackOutcome::Failed(replacement_backup_remaining_error(&failure)),
    };
    let _ = staging::remove_staging_parent_if_empty(download_root);
    Ok(outcome)
}

/// [`rollback_replacement_for_job`]을 blocking thread에서 실행한다. 되돌리기와
/// 오류 갱신, 기록 비우기는 DB 연결 잠금 아래에서 한 번에 끝난다.
async fn roll_back_replacement(
    inner: &Arc<Inner>,
    job_id: &str,
) -> Result<RollbackOutcome, EngineError> {
    let job_id_owned = job_id.to_string();
    inner
        .run_db_op(move |inner| {
            let conn = inner.db.lock();
            rollback_replacement_for_job(&conn, inner.db.path(), Some(inner), &job_id_owned)
        })
        .await
}

/// 시작 때 완료되지 않은 교체 작업의 백업을 상태·최신 여부와 관계없이 먼저
/// 되돌린다. 되돌리지 못한 작업은 `replacement_backup_remaining`으로 실패하고
/// 백업 기록과 최종 이름 예약을 남긴다. 대기열의 작업은 staging에서 이어서
/// 완료한다.
fn recover_unfinished_replacements_at_startup(
    conn: &Connection,
    db_path: &Path,
) -> Result<(), EngineError> {
    for loaded_job in storage::load_jobs(conn, db_path)? {
        if loaded_job.backups.is_empty() {
            continue;
        }
        let job_id = &loaded_job.job.id;
        if loaded_job.job.status == JobStatus::Completed {
            // 완료된 작업 행에는 백업 기록이 남지 않는다.
            continue;
        }
        let outcome = match rollback_replacement_for_job(conn, db_path, None, job_id) {
            Ok(outcome) => outcome,
            Err(error) if error.code == ErrorCode::IoError => {
                eprintln!(
                    "HentaiPaw Downloader: could not restore the previous files of Download Job {} on startup: {}",
                    job_id, error.message
                );
                if loaded_job.job.status == JobStatus::Failed {
                    // 이미 실패한 작업에 저장된 오류는 이 io_error로 덮어쓰지 않는다.
                    continue;
                }
                RollbackOutcome::Failed(error)
            }
            Err(error) => return Err(error),
        };
        match outcome {
            RollbackOutcome::Restored { .. } => {}
            RollbackOutcome::Failed(error) => {
                eprintln!(
                    "HentaiPaw Downloader: could not restore the previous files of Download Job {} on startup: {}",
                    job_id, error.message
                );
                let mut failed = loaded_job.job.clone();
                failed.status = JobStatus::Failed;
                failed.error = Some(error);
                failed.output_folder = None;
                failed.output_archive = None;
                storage::update_job_row(conn, db_path, &failed)?;
            }
            RollbackOutcome::NotNeeded => {}
        }
    }
    Ok(())
}

/// `pending_cleanup`에 기록된 경로 하나를 실제로 지운다.
fn cleanup_pending_row(row: &storage::PendingCleanup) -> Result<(), EngineError> {
    staging::ensure_download_root_accessible(&row.download_root)?;
    match row.kind {
        storage::PendingCleanupKind::BackupFolder => {
            replacement::cleanup_recorded_backup(&row.download_root, &row.job_id, &row.path, true)
        }
        storage::PendingCleanupKind::BackupArchive => {
            replacement::cleanup_recorded_backup(&row.download_root, &row.job_id, &row.path, false)
        }
        storage::PendingCleanupKind::StagingFolder => {
            let staging =
                staging::recover_staging_folder(&row.download_root, &row.job_id, &row.path)
                    .map_err(|detail| io_error(detail).with_path(row.path.to_string_lossy()))?;
            staging.remove_app_created_files()
        }
    }
}

/// 시작 때 `pending_cleanup`을 지운다. 읽기·기록은 DB 잠금 안에서, 파일 삭제는
/// DB 연결 잠금 밖에서 하나씩 한다. 지우지 못한 경로는 표에 남겨 다음 시작에
/// 다시 시도한다.
fn cleanup_pending_at_startup(database: &Database, db_path: &Path) -> Result<(), EngineError> {
    let pending = {
        let conn = database.lock();
        storage::read_pending_cleanup(&conn, db_path)?
    };
    for row in pending {
        match cleanup_pending_row(&row) {
            Ok(()) => {
                let conn = database.lock();
                storage::remove_pending_cleanup_path(&conn, db_path, &row.path)?;
            }
            Err(error) => {
                eprintln!(
                    "HentaiPaw Downloader: could not clean pending path {} (will retry next start): {}",
                    row.path.display(),
                    error.message
                );
            }
        }
    }
    Ok(())
}

/// 완료 worker가 DB 연결 잠금 밖에서 `pending_cleanup`을 지운다.
async fn cleanup_pending_leftovers(inner: &Arc<Inner>) {
    let pending = match inner
        .run_db_op(|inner| {
            let conn = inner.db.lock();
            storage::read_pending_cleanup(&conn, inner.db.path())
        })
        .await
    {
        Ok(pending) => pending,
        Err(error) => {
            eprintln!("HentaiPaw Downloader: could not read pending cleanup paths: {error}");
            return;
        }
    };
    for row in pending {
        let path = row.path.clone();
        let result = inner.run_file_op(move || cleanup_pending_row(&row)).await;
        match result {
            Ok(()) => {
                let path_for_db = path.clone();
                let removed = inner
                    .run_db_op(move |inner| {
                        let conn = inner.db.lock();
                        storage::remove_pending_cleanup_path(&conn, inner.db.path(), &path_for_db)
                    })
                    .await;
                if let Err(error) = removed {
                    eprintln!(
                        "HentaiPaw Downloader: could not remove cleaned path {} from pending cleanup: {error}",
                        path.display()
                    );
                }
            }
            Err(error) => {
                eprintln!(
                    "HentaiPaw Downloader: could not clean pending path {} (will retry next start): {}",
                    path.display(),
                    error.message
                );
            }
        }
    }
}

/// 결과물 경로 중 어느 쪽을 옮길지 정하는 파일 삭제 계획.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeletePathPart {
    Folder,
    Archive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeletePathAction {
    /// 휴지통 경계로 보낸다.
    Move,
    /// 이미 없는 파일이다. 저장 위치만 비운다.
    Missing,
    /// 다른 작업이 그 경로를 차지했다. 새 결과물을 휴지통으로 보내지 않도록
    /// 저장 위치만 비운다.
    Taken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeletePathPlan {
    path: PathBuf,
    action: DeletePathAction,
}

struct DeleteReady {
    job_id: String,
    folder: Option<DeletePathPlan>,
    archive: Option<DeletePathPlan>,
}

/// `clear_completed_jobs` 한 번의 시도. 정리할 완료 작업의 worker 뒤처리가
/// 아직 끝나지 않았으면 기다릴 신호를 돌려주고, 호출자가 기다린 뒤 다시 시도한다.
enum ClearCompletedAttempt {
    Done(Result<EngineSnapshot, EngineError>),
    Wait(Vec<watch::Receiver<()>>),
}

/// 삭제 예약을 들고 있다가 성공·오류·취소 어느 경로로 끝나도 푼다.
struct DeletingOutputsGuard {
    inner: Arc<Inner>,
    keys: HashSet<String>,
}

impl Drop for DeletingOutputsGuard {
    fn drop(&mut self) {
        self.inner.release_deleting_outputs(&self.keys);
    }
}

/// 이 작업이 지금 최종 결과물로 차지하고 있는 경로. 완료 전이면 기록된 최종
/// 이름과 모드로 나올 결과물까지 포함한다.
fn job_claimed_output_paths(loaded: &LoadedJob) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(folder) = &loaded.job.output_folder {
        paths.push(folder.clone());
    }
    if let Some(archive) = &loaded.job.output_archive {
        paths.push(archive.clone());
    }
    if loaded.job.status != JobStatus::Completed {
        if let Some(final_folder) = &loaded.final_folder {
            match loaded.settings.output_mode {
                OutputMode::Folder => paths.push(final_folder.clone()),
                OutputMode::Cbz => paths.push(naming::archive_path(final_folder)),
                OutputMode::FolderAndCbz => {
                    paths.push(final_folder.clone());
                    paths.push(naming::archive_path(final_folder));
                }
            }
        }
    }
    paths
}

/// 이 교체 작업이 아직 그 경로(또는 같은 Article의 이전 결과물)를 다루는 중인지.
fn replacement_is_using(other: &LoadedJob, target_job: &DownloadJob, path_key: &str) -> bool {
    if !other.job.is_replacement || other.job.id == target_job.id {
        return false;
    }
    let active = !other.job.status.is_terminal();
    let pending_target = other.job.status != JobStatus::Completed
        && (!other.backups.is_empty() || other.final_folder.is_some());
    if active && other.job.article_id == target_job.article_id {
        return true;
    }
    if active || pending_target {
        if job_claimed_output_paths(other)
            .iter()
            .any(|candidate| naming::path_key(candidate) == path_key)
        {
            return true;
        }
        if pending_target
            && !other.backups.is_empty()
            && other.job.article_id == target_job.article_id
        {
            return true;
        }
    }
    false
}

fn other_job_owns_path(other: &LoadedJob, target_job_id: &str, path_key: &str) -> bool {
    other.job.id != target_job_id
        && job_claimed_output_paths(other)
            .iter()
            .any(|candidate| naming::path_key(candidate) == path_key)
}

fn deletion_refusal(code: ErrorCode, path: &Path, message: String) -> EngineError {
    EngineError::new(code, message).with_path(path.to_string_lossy())
}

/// 파일 삭제 중 다른 작업이 같은 이름을 차지하지 못하게 예약할 기준 경로 키.
///
/// 결과물 폴더가 있으면 그 경로를, `.cbz`가 있으면 `.cbz` 경로와 그 이름의
/// 기준 경로를 함께 예약한다. 이름 후보는 항상 기준 경로로 비교하므로
/// `.cbz`만 지우는 동안에도 같은 이름의 새 작업이 결과물을 놓지 않는다.
fn deletion_reserved_keys(job: &DownloadJob) -> HashSet<String> {
    let mut keys = HashSet::new();
    if let Some(folder) = &job.output_folder {
        keys.insert(naming::path_key(folder));
    }
    if let Some(archive) = &job.output_archive {
        keys.insert(naming::path_key(archive));
        let text = archive.to_string_lossy();
        if let Some(base) = text.strip_suffix(".cbz") {
            keys.insert(naming::path_key(Path::new(base)));
        }
    }
    keys
}

/// 호출자가 DB 연결 잠금을 쥔 채 이미 읽은 완료 작업의 파일 삭제를 확인한다.
///
/// 두 경로를 모두 확인하고 거부 사유가 하나라도 있으면 아무것도 바꾸지 않고
/// 오류를 돌려준다. 호출자는 작업이 완료 상태이고 저장 위치가 하나 이상 있는지
/// 먼저 확인한다.
fn plan_job_file_deletion(
    conn: &Connection,
    db_path: &Path,
    loaded: &LoadedJob,
) -> Result<DeleteReady, EngineError> {
    let history = storage::read_completed_history(conn, db_path)?;
    let all_jobs = storage::load_jobs(conn, db_path)?;
    let targets = [
        (DeletePathPart::Folder, loaded.job.output_folder.clone()),
        (DeletePathPart::Archive, loaded.job.output_archive.clone()),
    ]
    .into_iter()
    .filter_map(|(part, path)| path.map(|path| (part, path)))
    .collect::<Vec<_>>();

    for (_, path) in &targets {
        let key = naming::path_key(path);
        if all_jobs
            .iter()
            .any(|other| replacement_is_using(other, &loaded.job, &key))
        {
            return Err(deletion_refusal(
                ErrorCode::OutputInUseByReplacement,
                path,
                format!(
                    "A replacement Download Job is handling {}, so its files cannot be deleted now.",
                    path.display()
                ),
            ));
        }
    }

    for (_, path) in &targets {
        let key = naming::path_key(path);
        let shared = history.iter().any(|record| {
            record.article_id != loaded.job.article_id
                && [
                    record.output_folder.as_deref(),
                    record.output_archive.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|recorded| naming::path_key(recorded) == key)
        });
        if shared {
            return Err(deletion_refusal(
                ErrorCode::SharedOutputPath,
                path,
                format!(
                    "Another Article's Completed History also points to {}, so it was not deleted.",
                    path.display()
                ),
            ));
        }
    }

    let mut folder = None;
    let mut archive = None;
    for (part, path) in targets {
        let key = naming::path_key(&path);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(deletion_refusal(
                    ErrorCode::IoError,
                    &path,
                    format!(
                        "Could not inspect {} before deleting it: {error}",
                        path.display()
                    ),
                ));
            }
        };
        let action = if let Some(metadata) = metadata {
            if metadata.file_type().is_symlink() {
                return Err(deletion_refusal(
                    ErrorCode::OutputPathIsLink,
                    &path,
                    format!(
                        "{} is a symbolic link or junction, so it was not deleted.",
                        path.display()
                    ),
                ));
            }
            if all_jobs
                .iter()
                .any(|other| other_job_owns_path(other, &loaded.job.id, &key))
            {
                DeletePathAction::Taken
            } else {
                DeletePathAction::Move
            }
        } else {
            DeletePathAction::Missing
        };
        let path_plan = DeletePathPlan { path, action };
        match part {
            DeletePathPart::Folder => folder = Some(path_plan),
            DeletePathPart::Archive => archive = Some(path_plan),
        }
    }
    Ok(DeleteReady {
        job_id: loaded.job.id.clone(),
        folder,
        archive,
    })
}

/// 소유가 확인된 staging 계획 하나를 파일로 정리한다.
fn remove_staging_files(plan: &storage::StagingCleanupPlan) -> Result<(), EngineError> {
    plan.staging
        .remove_owned_files(&plan.slide_filenames)
        .and_then(|()| plan.staging.remove_parent_if_empty())
}

/// 호출자가 DB 연결 잠금을 쥔 채 작업 하나의 staging 파일을 정리한다.
fn cleanup_staging_for_job(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    download_root: &Path,
) -> Result<(), EngineError> {
    let Some(plan) = storage::staging_cleanup_plan(conn, db_path, job_id, download_root)? else {
        return Ok(());
    };
    remove_staging_files(&plan)
}

/// 취소·처음부터 다시 받기로 버리기로 한 staging 파일만 정리한다.
///
/// 정리는 이미 커밋된 제어 명령의 뒤처리이므로 실패해도 기록만 남기고 명령은
/// 성공으로 끝난다.
async fn cleanup_staging(inner: &Arc<Inner>, cleanup: storage::StagingCleanupPlan) {
    let result = inner
        .run_file_op(move || remove_staging_files(&cleanup))
        .await;
    if let Err(error) = result {
        eprintln!("HentaiPaw Downloader: could not remove temporary staging files: {error}");
    }
}

/// 완료·취소된 작업이 남긴 staging을 저장 폴더별로 정리한다.
///
/// `open`은 이 작업을 기다리지 않는다. 저장 폴더마다 `.hentaipaw-staging`의
/// 존재를 한 번만 확인하고, 없으면 그 저장 폴더의 작업은 건너뛴다. 각 파일
/// 작업은 [`Inner::run_file_op`]으로 추적되므로 shutdown이 끝을 기다린다.
async fn cleanup_terminal_staging(inner: Arc<Inner>) {
    let cleanups = match inner
        .run_db_op(|inner| {
            let connection = inner.db.lock();
            storage::terminal_staging_cleanups(&connection, inner.db.path())
        })
        .await
    {
        Ok(cleanups) => cleanups,
        Err(error) => {
            eprintln!(
                "HentaiPaw Downloader: could not read staging left by finished Download Jobs: {error}"
            );
            return;
        }
    };
    for cleanup in cleanups {
        let root = cleanup.download_root;
        let plans = cleanup.plans;
        let result = inner
            .run_file_op(move || {
                if !staging::staging_parent(&root).exists() {
                    return Ok(());
                }
                for plan in plans {
                    let stage = plan.staging.path().to_path_buf();
                    if let Err(error) = plan.staging.remove_owned_files(&plan.slide_filenames) {
                        eprintln!(
                            "HentaiPaw Downloader: could not remove staging left by a finished Download Job at {}: {error}",
                            stage.display()
                        );
                    }
                }
                staging::remove_staging_parent_if_empty(&root)
            })
            .await;
        if let Err(error) = result {
            eprintln!(
                "HentaiPaw Downloader: the staging cleanup of finished Download Jobs did not finish: {error}"
            );
        }
    }
}

fn shutting_down_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The download engine is shutting down.",
    )
}

fn listing_cancelled_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The Listing request was cancelled.",
    )
}

fn listing_url_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The requested URL is not a supported Listing URL on the configured site.",
    )
}

fn listing_fetch_error(error: JobError) -> EngineError {
    match error {
        JobError::Stopped => listing_cancelled_error(),
        JobError::Failed(error) => error,
    }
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
            inner.spawn_attempts(claimed);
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
    outputs: CompletedOutputs,
    staging_folder: OwnedStagingFolder,
    slide_filenames: Vec<String>,
}

async fn run_job(inner: Arc<Inner>, attempt: Arc<Attempt>, _worker_done: watch::Receiver<()>) {
    let job_id = attempt.job_id.clone();
    if let Err(error) = roll_back_replacement_before_attempt(&inner, &job_id).await {
        eprintln!(
            "HentaiPaw Downloader: could not roll back the unfinished replacement Download Job {job_id} before starting it: {}",
            error.message
        );
        inner
            .finish_job(attempt, Some(JobEnding::Failed(error)))
            .await;
        return;
    }
    match execute_job(&inner, &attempt).await {
        Ok(completed) => {
            // 종료 기록이 보이기 전에 표시를 세워, 방금 끝난 작업을 정리하려는
            // 명령이 worker의 백업·staging 정리와 겹치지 않게 한다.
            let _post_processing = inner.begin_post_processing(&job_id);
            inner
                .finish_job(
                    Arc::clone(&attempt),
                    Some(JobEnding::Completed(completed.outputs)),
                )
                .await;
            // 완료 기록이 실제로 저장된 경우에만 staging 파일과 빈 부모를 지운다.
            // `.cbz`만 만든 작업은 staging이 아직 Slide를 갖고 있고, 폴더를 옮긴
            // 작업은 기록된 경로에 파일이 없다.
            let Some(final_job) = inner.job(&job_id) else {
                return;
            };
            if final_job.status == JobStatus::Completed {
                cleanup_pending_leftovers(&inner).await;
                let staging = completed.staging_folder;
                let slide_filenames = completed.slide_filenames;
                let _ = inner
                    .run_file_op(move || {
                        if let Err(error) = staging
                            .remove_owned_files(&slide_filenames)
                            .and_then(|()| staging.remove_parent_if_empty())
                        {
                            eprintln!(
                                "HentaiPaw Downloader: could not remove staging after completion: {error}"
                            );
                        }
                        Ok(())
                    })
                    .await;
            }
        }
        Err(JobError::Stopped) => {
            if inner.job(&job_id).is_some_and(|job| job.is_replacement) {
                match roll_back_replacement(&inner, &job_id).await {
                    Ok(RollbackOutcome::Failed(error)) => eprintln!(
                        "HentaiPaw Downloader: could not roll back a stopped replacement Download Job {job_id}: {}",
                        error.message
                    ),
                    Err(error) => eprintln!(
                        "HentaiPaw Downloader: could not roll back a stopped replacement Download Job {job_id}: {error}"
                    ),
                    _ => {}
                }
            }
            inner.finish_job(attempt, None).await;
        }
        Err(JobError::Failed(error)) => {
            let job_is_replacement = inner.job(&job_id).is_some_and(|job| job.is_replacement);
            let error = if job_is_replacement {
                let rollback = roll_back_replacement(&inner, &job_id).await;
                ended_replacement_error(&job_id, error, rollback)
            } else {
                error
            };
            inner
                .finish_job(attempt, Some(JobEnding::Failed(error)))
                .await;
        }
    }
}

/// 시도가 시작되기 전에 남아 있는 교체 백업을 먼저 되돌린다. 되돌리지 못하면
/// 그 작업을 시작하지 않고 오류로 실패시킨다.
async fn roll_back_replacement_before_attempt(
    inner: &Arc<Inner>,
    job_id: &str,
) -> Result<(), EngineError> {
    let job_id_owned = job_id.to_string();
    inner
        .run_db_op(move |inner| {
            let conn = inner.db.lock();
            let outcome =
                rollback_replacement_for_job(&conn, inner.db.path(), Some(inner), &job_id_owned)?;
            match outcome {
                RollbackOutcome::Restored { .. } => Ok(()),
                RollbackOutcome::Failed(error) => Err(error),
                RollbackOutcome::NotNeeded => Ok(()),
            }
        })
        .await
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
    /// 이 모드의 결과물이 이미 모두 제자리에 있고 내용도 기록과 맞아
    /// 네트워크 요청 없이 완료만 기록하면 되는 경우.
    AlreadyPublished {
        outputs: CompletedOutputs,
        staging_folder: OwnedStagingFolder,
        slide_filenames: Vec<String>,
    },
}

/// 요청 대기와 DB 쓰기의 취소 확인은 각 도우미가 맡고, 폴더를 옮기기 직전의
/// 공개 시작만 여기서 따로 확인한다. 그 밖의 파일 작업 중 취소되면 다음
/// 도우미나 공개 시작 확인에서 `Stopped`가 되고, worker가 끝난 뒤 정리된다.
async fn execute_job(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
) -> Result<CompletedDownload, JobError> {
    let job_id = attempt.job_id.as_str();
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
    let mode = captured.output_mode;
    let is_replacement = current.is_replacement;
    let stored_source_url = current.source_url.clone();
    let stored_metadata = current.metadata.clone();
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
    let prepared = match record {
        storage::StoredRecord::Absent => {
            prepare_fresh_download(inner, job_id, current, article_id, &download_root, attempt)
                .await?
        }
        storage::StoredRecord::Valid(sequence) => {
            prepare_resumed_download(
                inner,
                job_id,
                article_id,
                &download_root,
                sequence,
                attempt,
                ResumedOutputContext {
                    captured: &captured,
                    metadata: stored_metadata.as_ref(),
                    source_url: &stored_source_url,
                },
            )
            .await?
        }
        storage::StoredRecord::Invalid(error) => return Err(error.into()),
    };
    let (staging_folder, mut slides, verified, mut recorded_final) = match prepared {
        PreparedDownload::AlreadyPublished {
            outputs,
            staging_folder,
            slide_filenames,
        } => {
            inner.begin_publishing(attempt).await?;
            return Ok(CompletedDownload {
                outputs,
                staging_folder,
                slide_filenames,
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
        let label = format!("Slide {index} ({url})");
        let response = fetch_with_clearance(
            inner,
            SiteRequest::slide(url.clone()),
            &label,
            Some(index),
            attempt,
            RateLimitWaiter::Job(attempt.job_id.clone()),
        )
        .await?;
        accept_slide_body(index, &url, &response.bytes)?;
        let staging_for_write = staging_folder.clone();
        let bytes = response.bytes;
        // 파일 쓰기·sync·이름 바꾸기는 DB 연결 잠금이나 상태 잠금 없이
        // blocking thread에서 끝낸다.
        let written = inner
            .run_file_op(move || staging_for_write.write_slide(index, &filename, &bytes))
            .await?;
        record_verified_slide_for_attempt(inner, job_id, index, written, attempt).await?;
        // DB 기록이 커밋된 뒤에만 메모리의 Slide 기록을 맞춘다.
        slides[position].byte_count = Some(written.byte_count);
        slides[position].crc32 = Some(written.crc32);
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
        return Err(
            report_slide_mismatch(inner, job_id, &staging_folder, mismatch, attempt)
                .await?
                .into(),
        );
    }

    // 모든 Slide 검증을 마쳤다. Metadata Sidecar와 `.cbz`는 작업을 추가할 때
    // 캡처한 설정대로 만들고, Sidecar 바이트는 `.cbz`와 폴더가 함께 쓴다.
    let Some(job) = inner.job(job_id) else {
        return Err(EngineError::new(
            ErrorCode::InternalError,
            format!("Download Job {job_id} disappeared before its Metadata Sidecars were written."),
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
    let sidecars = if captured.metadata_sidecars {
        sidecar::metadata_sidecars(&metadata, &source_url, slide_count)
    } else {
        Vec::new()
    };
    if !sidecars.is_empty() {
        let staging_for_sidecars = staging_folder.clone();
        let sidecars_for_write = sidecars.clone();
        inner
            .run_file_op(move || staging_for_sidecars.write_metadata_sidecars(&sidecars_for_write))
            .await?;
    }

    let slide_filenames = slides
        .iter()
        .map(|slide| slide.filename.clone())
        .collect::<Vec<_>>();
    let expected_entries = mode
        .writes_archive()
        .then(|| archive_entries(&slides, &sidecars));
    // `.cbz` 만들기·검증은 앱 전체에서 한 번에 하나만 한다. 차례를 기다리는
    // 동안에도 일시정지·취소는 즉시 통한다. 다른 작업의 Slide 다운로드는 이
    // 차례를 기다리지 않는다.
    if let Some(expected) = &expected_entries {
        let turn = wait_unless_cancelled(attempt, inner.archive_turn.lock()).await?;
        let mut archive_restored = false;
        if let Some(recorded) = &recorded_final {
            let final_archive = naming::archive_path(recorded.path());
            let path_for_check = final_archive.clone();
            let expected_for_check = expected.clone();
            let attempt_for_cancel = Arc::clone(attempt);
            let matches = inner
                .run_file_op(move || {
                    archive::matches(&path_for_check, &expected_for_check, &|| {
                        attempt_for_cancel.is_cancelled()
                    })
                })
                .await?;
            match matches {
                ArchiveMatch::Matches if mode == OutputMode::Cbz => {
                    // `.cbz`를 놓은 뒤 완료 기록을 커밋하기 전에 멈춘 작업이다.
                    // staging이 남아 있어도 결과물은 이미 제자리에 있다.
                    let outputs = CompletedOutputs::for_mode(mode, recorded.path());
                    drop(turn);
                    inner.begin_publishing(attempt).await?;
                    return Ok(CompletedDownload {
                        outputs,
                        staging_folder,
                        slide_filenames,
                    });
                }
                ArchiveMatch::Matches => {
                    // `folderAndCbz`에서 staging이 남아 있다는 것은 폴더를 아직
                    // 옮기지 않았다는 뜻이다. 폴더 공개는 staging의 이름 바꾸기라서
                    // staging이 남은 채 폴더까지 일치할 수는 없다. `.cbz`만 먼저
                    // 놓인 채 앱이 종료된 경우이므로 staging으로 되돌린다.
                    let staging_for_restore = staging_folder.clone();
                    let source = final_archive.clone();
                    inner
                        .run_file_op(move || staging_for_restore.restore_archive_from(&source))
                        .await?;
                    archive_restored = true;
                }
                ArchiveMatch::Differs => {}
                ArchiveMatch::Cancelled => {
                    drop(turn);
                    return Err(JobError::Stopped);
                }
            }
        }
        if !archive_restored {
            let staging_for_build = staging_folder.clone();
            let slides_for_build = slides.clone();
            let sidecars_for_build = sidecars.clone();
            let attempt_for_cancel = Arc::clone(attempt);
            let outcome = inner
                .run_file_op(move || {
                    Ok(staging_for_build.build_archive(
                        &slides_for_build,
                        &sidecars_for_build,
                        &|| attempt_for_cancel.is_cancelled(),
                    ))
                })
                .await?;
            drop(turn);
            match outcome {
                Ok(()) => {}
                Err(ArchiveError::Cancelled) => return Err(JobError::Stopped),
                Err(ArchiveError::SlideMismatch {
                    index,
                    filename,
                    detail,
                }) => {
                    let mismatch = SlideMismatch {
                        index,
                        path: staging_folder.path().join(filename),
                        detail,
                    };
                    return Err(report_slide_mismatch(
                        inner,
                        job_id,
                        &staging_folder,
                        mismatch,
                        attempt,
                    )
                    .await?
                    .into());
                }
                Err(ArchiveError::Mismatch(detail)) => {
                    let part = staging_folder.archive_part_path();
                    return Err(io_error(format!(
                        "The archive {} failed verification: {detail}",
                        part.display()
                    ))
                    .with_path(part.to_string_lossy())
                    .into());
                }
                Err(ArchiveError::Io(error)) => return Err(error.into()),
            }
        } else {
            drop(turn);
        }
    }

    // 교체 작업은 파일 삭제의 확인~휴지통 이동이 끝날 때까지 최종 이름 계획과
    // 공개를 시작하지 않는다. 일반 작업은 삭제 중인 이름만 예약 집합에 더해
    // 피하고, 다른 이름을 향한 이름 경합은 기존 DB 예약 그대로 둔다.
    let _deletion_turn = if is_replacement {
        Some(wait_unless_cancelled(attempt, inner.deletion_gate.lock()).await?)
    } else {
        None
    };
    let template = captured.output_template.clone();
    // 교체 작업이면 새 설정의 기본 이름이 이전 결과물과 겹치는지 먼저 계획하고,
    // 예약과 공개 시작을 한 트랜잭션에서 정한다. 이 트랜잭션 전에는 이전
    // 결과물을 건드리지 않으므로 일시정지·취소는 그대로 이전 결과물을 남긴다.
    if is_replacement && recorded_final.is_none() {
        let history = inner
            .run_db_op(|inner| {
                let connection = inner.db.lock();
                storage::read_completed_history(&connection, inner.db.path())
            })
            .await?;
        let target_for_competitors = {
            let root_for_target = download_root.clone();
            let template_for_target = template.clone();
            let metadata_for_target = metadata.clone();
            let history_for_target = history.clone();
            inner
                .run_file_op(move || {
                    replacement::replacement_target(
                        &root_for_target,
                        &template_for_target,
                        &metadata_for_target,
                        mode,
                        &history_for_target,
                    )
                })
                .await?
        };
        if let Some(target) = target_for_competitors.as_deref() {
            roll_back_competing_replacements(inner, article_id, job_id, target).await?;
        }
        let root_for_plan = download_root.clone();
        let template_for_plan = template.clone();
        let metadata_for_plan = metadata.clone();
        let job_id_for_plan = job_id.to_string();
        let plan = inner
            .run_file_op(move || {
                replacement::plan_replacement(
                    &root_for_plan,
                    &template_for_plan,
                    &metadata_for_plan,
                    mode,
                    &job_id_for_plan,
                    &history,
                )
            })
            .await?;
        if let Some(plan) = plan {
            let target_for_claim = plan.target.clone();
            let backups_for_claim = plan.backups.clone();
            let job_id_owned = job_id.to_string();
            let attempt_for_publish = Arc::clone(attempt);
            let claimed = loop {
                let outcome = inner
                    .run_db_for_attempt(attempt, {
                        let target_for_claim = target_for_claim.clone();
                        let backups_for_claim = backups_for_claim.clone();
                        let job_id_owned = job_id_owned.clone();
                        let attempt_for_publish = Arc::clone(&attempt_for_publish);
                        move |inner, connection| {
                            let claim = storage::begin_replacement_publishing(
                                connection,
                                inner.db.path(),
                                &job_id_owned,
                                &target_for_claim,
                                mode,
                                &backups_for_claim,
                            )?;
                            if matches!(&claim, storage::FinalFolderClaim::Claimed) {
                                attempt_for_publish.publishing.store(true, Ordering::SeqCst);
                            }
                            Ok(claim)
                        }
                    })
                    .await?;
                match outcome {
                    storage::FinalFolderClaim::Claimed => break true,
                    storage::FinalFolderClaim::Taken => break false,
                    storage::FinalFolderClaim::Blocked(blockers) => {
                        settle_backup_ancestors(inner, attempt, &blockers).await?;
                    }
                }
            };
            if claimed {
                let target = staging::recover_final_folder(
                    &download_root,
                    &template,
                    &metadata,
                    &plan.target,
                )
                .map_err(|detail| io_error(detail).with_path(plan.target.to_string_lossy()))?;
                return publish_replacement_target(
                    inner,
                    attempt,
                    job_id,
                    ReplacementPublish {
                        download_root: &download_root,
                        staging: &staging_folder,
                        target,
                        backups: &plan.backups,
                        old_folder_slide_count: plan.old_folder_slide_count,
                        slides: &slides,
                        mode,
                    },
                )
                .await;
            }
        }
    }
    // 최종 경로를 기록한 뒤 결과물을 공개한다. 그 사이 대상이 생겼거나 다른
    // 작업이 같은 이름을 먼저 기록했으면 다음 이름을 골라 다시 기록한다.
    // 예약 재확인과 기록은 같은 DB 트랜잭션이며 파일 작업 동안 잠금을 잡지 않는다.
    loop {
        let mut reserved = {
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
        reserved.extend(inner.deleting_output_keys());
        let root_for_choice = download_root.clone();
        let template_for_choice = template.clone();
        let metadata_for_choice = metadata.clone();
        let candidate = inner
            .run_file_op(move || {
                staging::next_free_final_folder(
                    &root_for_choice,
                    &template_for_choice,
                    &metadata_for_choice,
                    mode,
                    &reserved,
                )
            })
            .await?;
        let candidate_path = candidate.path().to_path_buf();
        let claimed =
            if recorded_final.as_ref().map(OwnedFinalFolder::path) == Some(candidate.path()) {
                // 이미 기록된 최종 경로는 다시 쓰지 않는다. 같은 상위 백업 확인만
                // 거치며, 확인 뒤 다른 작업이 이 경로 위로 교체를 시작하는 것은
                // 이미 기록된 최종 경로 예약이 막는다.
                loop {
                    let candidate_for_check = candidate_path.clone();
                    let job_id_owned = job_id.to_string();
                    let blockers = inner
                        .run_db_for_attempt(attempt, move |inner, connection| {
                            storage::backup_folder_ancestors(
                                connection,
                                inner.db.path(),
                                &job_id_owned,
                                &candidate_for_check,
                            )
                        })
                        .await?;
                    if blockers.is_empty() {
                        break true;
                    }
                    settle_backup_ancestors(inner, attempt, &blockers).await?;
                }
            } else {
                loop {
                    let candidate_for_claim_path = candidate_path.clone();
                    let job_id_owned = job_id.to_string();
                    let outcome = inner
                        .run_db_for_attempt(attempt, move |inner, connection| {
                            if inner.is_output_path_deleting(&candidate_for_claim_path) {
                                return Ok(storage::FinalFolderClaim::Taken);
                            }
                            storage::claim_final_folder(
                                connection,
                                inner.db.path(),
                                &job_id_owned,
                                &candidate_for_claim_path,
                                mode,
                            )
                        })
                        .await?;
                    match outcome {
                        storage::FinalFolderClaim::Claimed => break true,
                        storage::FinalFolderClaim::Taken => break false,
                        storage::FinalFolderClaim::Blocked(blockers) => {
                            settle_backup_ancestors(inner, attempt, &blockers).await?;
                        }
                    }
                }
            };
        if !claimed {
            continue;
        }
        // 이번 반복에서 기록한 최종 경로가 DB의 마지막 기록이다. 다음 반복에서
        // 이름이 다시 바뀌지 않았다면 이 값을 기준으로 이미 기록된 경로인지 본다.
        recorded_final = Some(candidate.clone());
        // 결과물을 놓기 직전에 DB 연결 잠금 안에서 취소되지 않았음을 확인하고
        // 공개를 시작한다. 공개가 시작된 뒤의 일시정지·취소는 상태를 바꾸지 않고
        // 이 시도가 끝나기를 기다린다.
        inner.begin_publishing(attempt).await?;
        // `.cbz`를 만드는 모드면 먼저 `.cbz`를 놓는다. 폴더를 옮기지 못하면
        // 이 결과물을 staging으로 되돌린다.
        let mut placed_archive: Option<PathBuf> = None;
        if mode.writes_archive() {
            let staging_for_archive = staging_folder.clone();
            let target_for_archive = candidate.clone();
            let outcome = inner
                .run_file_op(move || {
                    Ok(staging_for_archive.publish_archive(&target_for_archive, mode))
                })
                .await?;
            match outcome {
                ArchiveMove::Moved => {
                    placed_archive = Some(naming::archive_path(candidate.path()));
                }
                ArchiveMove::TargetExists => continue,
                ArchiveMove::Failed(error) => return Err(error.into()),
            }
        }
        if !mode.writes_folder() {
            return Ok(CompletedDownload {
                outputs: CompletedOutputs::for_mode(mode, candidate.path()),
                staging_folder,
                slide_filenames,
            });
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
                    outputs: CompletedOutputs::for_mode(mode, candidate.path()),
                    staging_folder,
                    slide_filenames,
                });
            }
            FolderMove::TargetExists => {
                // 폴더 이름이 그 사이 겹쳤다. 먼저 놓은 `.cbz`를 옛 이름에 남기지
                // 않고 staging으로 되돌린 뒤 둘 다 새 이름으로 간다.
                if let Some(archive) = &placed_archive {
                    restore_published_archive(inner, &staging_folder, archive).await?;
                }
                continue;
            }
            FolderMove::Mismatch(mismatch) => {
                if let Some(archive) = &placed_archive {
                    if let Err(error) =
                        restore_published_archive(inner, &staging_folder, archive).await
                    {
                        eprintln!(
                            "HentaiPaw Downloader: could not restore the archive after a Slide mismatch: {error}"
                        );
                    }
                }
                return Err(report_slide_mismatch(
                    inner,
                    job_id,
                    &staging_folder,
                    mismatch,
                    attempt,
                )
                .await?
                .into());
            }
            FolderMove::Failed(error) => {
                if let Some(archive) = &placed_archive {
                    if let Err(restore_error) =
                        restore_published_archive(inner, &staging_folder, archive).await
                    {
                        eprintln!(
                            "HentaiPaw Downloader: could not restore the archive after a folder publish failure: {restore_error}"
                        );
                    }
                }
                return Err(error.into());
            }
        }
    }
}

/// 폴더 공개가 끝나지 않아 먼저 놓은 `.cbz`를 staging의 `.cbz.part`로 되돌린다.
async fn restore_published_archive(
    inner: &Arc<Inner>,
    staging_folder: &OwnedStagingFolder,
    archive: &Path,
) -> Result<(), EngineError> {
    let staging_for_restore = staging_folder.clone();
    let source = archive.to_path_buf();
    inner
        .run_file_op(move || staging_for_restore.restore_archive_from(&source))
        .await
}

/// 이미 시작된 교체 작업의 나머지 공개 단계를 이어서 한다.
///
/// 먼저 이전 결과물을 백업으로 옮기고(이미 옮긴 쪽은 건너뜀), `.cbz`를 만드는
/// 모드면 새 `.cbz`를, 폴더를 만드는 모드면 새 폴더를 최종 이름에 놓는다.
/// 여기서 실패하면 호출자가 공개를 되돌리고 `replacement_failed` 또는
/// `replacement_backup_remaining`으로 끝낸다.
struct ReplacementPublish<'a> {
    download_root: &'a Path,
    staging: &'a OwnedStagingFolder,
    target: OwnedFinalFolder,
    backups: &'a ReplacementBackups,
    old_folder_slide_count: Option<u32>,
    slides: &'a [SlideRecord],
    mode: OutputMode,
}

async fn publish_replacement_target(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
    job_id: &str,
    publication: ReplacementPublish<'_>,
) -> Result<CompletedDownload, JobError> {
    let ReplacementPublish {
        download_root,
        staging,
        target,
        backups,
        old_folder_slide_count,
        slides,
        mode,
    } = publication;
    let target_for_backup = target.clone();
    let backups_for_move = backups.clone();
    let job_id_for_backup = job_id.to_string();
    let download_root_for_backup = download_root.to_path_buf();
    inner
        .run_file_op(move || {
            replacement::take_old_outputs(
                &download_root_for_backup,
                target_for_backup.path(),
                &job_id_for_backup,
                &backups_for_move,
                old_folder_slide_count,
            )
        })
        .await?;
    if mode.writes_archive() {
        let staging_for_archive = staging.clone();
        let target_for_archive = target.clone();
        let outcome = inner
            .run_file_op(move || Ok(staging_for_archive.publish_archive(&target_for_archive, mode)))
            .await?;
        match outcome {
            ArchiveMove::Moved => {}
            ArchiveMove::TargetExists => {
                return Err(io_error(format!(
                    "Could not place the replacement archive {} because the path appeared.",
                    naming::archive_path(target.path()).display()
                ))
                .with_path(naming::archive_path(target.path()).to_string_lossy())
                .into());
            }
            ArchiveMove::Failed(error) => return Err(error.into()),
        }
    }
    if mode.writes_folder() {
        let staging_for_move = staging.clone();
        let target_for_move = target.clone();
        let slides_for_move = slides.to_vec();
        let outcome = inner
            .run_file_op(move || Ok(staging_for_move.publish(&target_for_move, &slides_for_move)))
            .await?;
        match outcome {
            FolderMove::Moved => {}
            FolderMove::TargetExists => {
                return Err(io_error(format!(
                    "Could not place the replacement folder {} because the path appeared.",
                    target.path().display()
                ))
                .with_path(target.path().to_string_lossy())
                .into());
            }
            FolderMove::Mismatch(mismatch) => {
                return Err(
                    report_slide_mismatch(inner, job_id, staging, mismatch, attempt)
                        .await?
                        .into(),
                );
            }
            FolderMove::Failed(error) => return Err(error.into()),
        }
    }
    Ok(CompletedDownload {
        outputs: CompletedOutputs::for_mode(mode, target.path()),
        staging_folder: staging.clone(),
        slide_filenames: slides.iter().map(|slide| slide.filename.clone()).collect(),
    })
}

/// 같은 Article의 다른 교체 작업이 같은 최종 이름을 예약한 채 백업을 남기고
/// 있으면, 이 작업이 이름을 정하기 전에 그 백업을 먼저 되돌린다. 되돌리지
/// 못한 작업은 건드리지 않으며, 그 최종 이름은 예약으로 남아 다음 이름을 쓴다.
async fn roll_back_competing_replacements(
    inner: &Arc<Inner>,
    article_id: u64,
    current_job_id: &str,
    target: &Path,
) -> Result<(), EngineError> {
    let target_key = naming::path_key(target);
    let current_job_id = current_job_id.to_string();
    let candidates = inner
        .run_db_op(move |inner| {
            let connection = inner.db.lock();
            let loaded = storage::load_jobs(&connection, inner.db.path())?;
            Ok(loaded
                .into_iter()
                .filter(|other| {
                    other.job.id != current_job_id
                        && other.job.article_id == article_id
                        && other.job.status != JobStatus::Completed
                        && !other.backups.is_empty()
                        && other
                            .final_folder
                            .as_ref()
                            .is_some_and(|path| naming::path_key(path) == target_key)
                })
                .map(|other| other.job.id)
                .collect::<Vec<_>>())
        })
        .await?;
    for competing_id in candidates {
        inner
            .run_db_op(move |inner| {
                let connection = inner.db.lock();
                rollback_replacement_for_job(
                    &connection,
                    inner.db.path(),
                    Some(inner),
                    &competing_id,
                )?;
                Ok(())
            })
            .await?;
    }
    Ok(())
}

/// 백업 기록이 사라진 상위 작업을 끝없이 기다리지 않기 위해 한 번에 기다리는
/// 최대 시간.
const BACKUP_ANCESTOR_WAIT_SLICE: std::time::Duration = std::time::Duration::from_millis(200);

/// 최종 폴더 후보 위에 폴더 백업이 남은 작업을 정리한다.
///
/// 그 작업이 교체를 공개하는 중이면 한 번에 [`BACKUP_ANCESTOR_WAIT_SLICE`]만
/// 기다리고 돌아가, 호출자가 DB의 백업 기록을 다시 확인하게 한다. 실행 중이
/// 아니면 먼저 되돌려 본다. 되돌리지 못하면 후보를 기록하지 않고
/// `io_error`(`path`는 그 작업의 최종 폴더)로 실패시킨다. 성공하면 호출자가
/// 같은 후보로 확인과 기록을 다시 시도한다.
async fn settle_backup_ancestors(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
    blockers: &[storage::BackupAncestor],
) -> Result<(), JobError> {
    let Some(blocker) = blockers.first() else {
        return Ok(());
    };
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    let running = {
        let state = inner.state.lock().expect("engine state mutex poisoned");
        state.running.get(&blocker.job_id).cloned()
    };
    if let Some(running) = running {
        // 기다리는 동안에도 이 작업의 일시정지·취소는 바로 받는다.
        if let Ok(result) = tokio::time::timeout(
            BACKUP_ANCESTOR_WAIT_SLICE,
            wait_unless_cancelled(attempt, running.wait_finished()),
        )
        .await
        {
            result?;
        }
        return Ok(());
    }
    match roll_back_replacement(inner, &blocker.job_id).await {
        Ok(RollbackOutcome::Restored { .. }) | Ok(RollbackOutcome::NotNeeded) => Ok(()),
        Ok(RollbackOutcome::Failed(error)) => {
            Err(ancestor_rollback_error(&blocker.final_folder, &error).into())
        }
        Err(error) => Err(ancestor_rollback_error(&blocker.final_folder, &error).into()),
    }
}

/// 상위 폴더 백업 작업을 되돌리지 못해 다른 작업을 실패시킬 때 쓰는 `io_error`.
fn ancestor_rollback_error(final_folder: &Path, error: &EngineError) -> EngineError {
    EngineError::new(
        ErrorCode::IoError,
        format!(
            "Could not save the output under {} because the previous replacement could not be restored: {}",
            final_folder.display(),
            error.message
        ),
    )
    .with_path(final_folder.to_string_lossy())
}

/// 검증된 **Slide**와 **Metadata Sidecar**에서 `.cbz`가 가져야 할 항목 목록을
/// 순서대로 만든다. **Slide**는 **Slide Sequence** 순서, 그 뒤에 Sidecar 순서다.
fn archive_entries(slides: &[SlideRecord], sidecars: &[(String, Vec<u8>)]) -> Vec<ArchiveEntry> {
    let mut entries = Vec::with_capacity(slides.len() + sidecars.len());
    for slide in slides {
        entries.push(ArchiveEntry {
            name: slide.filename.clone(),
            byte_count: slide
                .byte_count
                .expect("every Slide is verified before an archive entry is expected"),
            crc32: slide
                .crc32
                .expect("every Slide is verified before an archive entry is expected"),
        });
    }
    for (name, bytes) in sidecars {
        entries.push(ArchiveEntry::from_bytes(name, bytes));
    }
    entries
}

/// **Slide** 하나의 검증 기록을 커밋하고 진행률을 같은 DB 잠금 안에서 맞춘다.
///
/// 일시정지·취소가 먼저 받아들여졌으면 [`JobError::Stopped`]이고 아무것도 쓰지 않는다.
async fn record_verified_slide_for_attempt(
    inner: &Arc<Inner>,
    job_id: &str,
    slide_index: u32,
    written: WrittenSlide,
    attempt: &Arc<Attempt>,
) -> Result<(), JobError> {
    let job_id_owned = job_id.to_string();
    inner
        .run_db_for_attempt(attempt, move |inner, connection| {
            let verified = storage::record_verified_slide(
                connection,
                inner.db.path(),
                &job_id_owned,
                slide_index,
                written.byte_count,
                written.crc32,
            )?;
            // DB 기록이 커밋된 뒤에만 메모리의 Slide 기록을 맞춘다.
            inner.update_progress_locked(&job_id_owned, verified);
            Ok(())
        })
        .await
}

/// 검증 기록을 지우고 그 결과를 메모리 진행률과 스냅샷에 바로 반영한다.
///
/// DB의 검증 기록과 `progress_completed`, 메모리 진행률과 스냅샷을 한 번에
/// 맞춘다. 이 함수 뒤에 이어지는 파일 정리나 폴더 생성이 실패해도 두 값은
/// 실제 검증된 **Slide** 수와 같다. 일시정지·취소가 먼저 받아들여졌으면
/// [`JobError::Stopped`]다.
async fn clear_slide_verifications_and_progress(
    inner: &Arc<Inner>,
    job_id: &str,
    slide_indices: &[u32],
    attempt: &Arc<Attempt>,
) -> Result<u32, JobError> {
    let job_id_owned = job_id.to_string();
    let indices = slide_indices.to_vec();
    inner
        .run_db_for_attempt(attempt, move |inner, connection| {
            let verified_count = storage::clear_slide_verifications(
                connection,
                inner.db.path(),
                &job_id_owned,
                &indices,
            )?;
            inner.update_progress_locked(&job_id_owned, verified_count);
            Ok(verified_count)
        })
        .await
}

/// staging이 사라진 작업을 새 staging에서 다시 받도록 기록을 비우고 메모리
/// 진행률을 0으로 맞춘다. 일시정지·취소가 먼저 받아들여졌으면
/// [`JobError::Stopped`]다.
async fn reset_for_new_staging_and_progress(
    inner: &Arc<Inner>,
    job_id: &str,
    staging_folder: &Path,
    attempt: &Arc<Attempt>,
) -> Result<(), JobError> {
    let job_id_owned = job_id.to_string();
    let staging_for_db = staging_folder.to_path_buf();
    inner
        .run_db_for_attempt(attempt, move |inner, connection| {
            storage::reset_for_new_staging(
                connection,
                inner.db.path(),
                &job_id_owned,
                &staging_for_db,
            )?;
            inner.update_progress_locked(&job_id_owned, 0);
            Ok(())
        })
        .await
}

fn slide_mismatch_error(staging_folder: &Path, mismatch: &SlideMismatch) -> EngineError {
    io_error(format!(
        "Slide {} in the staging folder {} is missing or does not match its verification record: {}.",
        mismatch.index,
        staging_folder.display(),
        mismatch.detail
    ))
    .with_path(mismatch.path.to_string_lossy())
    .with_slide_index(mismatch.index)
}

/// 불일치한 **Slide**의 검증 기록을 지우고 메모리 진행률을 맞춘 뒤
/// `io_error`를 만든다. 기록 정리 중 취소되면 `Stopped`, 저장소 오류면 그
/// 오류를 돌려준다.
async fn report_slide_mismatch(
    inner: &Arc<Inner>,
    job_id: &str,
    staging_folder: &OwnedStagingFolder,
    mismatch: SlideMismatch,
    attempt: &Arc<Attempt>,
) -> Result<EngineError, JobError> {
    let error = slide_mismatch_error(staging_folder.path(), &mismatch);
    clear_slide_verifications_and_progress(inner, job_id, &[mismatch.index], attempt).await?;
    Ok(error)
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
    attempt: &Arc<Attempt>,
) -> Result<PreparedDownload, JobError> {
    current.status = JobStatus::Resolving;
    current.error = None;
    current.output_folder = None;
    current.output_archive = None;

    let article_url = inner.article_url(article_id).map_err(configuration_error)?;
    let article_response = fetch_with_clearance(
        inner,
        SiteRequest::document(article_url),
        "Article page",
        None,
        attempt,
        RateLimitWaiter::Job(attempt.job_id.clone()),
    )
    .await?;
    let article_html = decode_html(&article_response.bytes, "Article page")?;
    let metadata = parse_article_metadata(&article_html, article_id, &article_response.final_url)
        .map_err(site_layout_job_error)?;
    current.metadata = Some(metadata);
    inner
        .commit_job_for_attempt(current.clone(), attempt)
        .await?;

    let slide_urls = fetch_viewer_slide_sequence(inner, article_id, attempt).await?;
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
        bytes_per_second: None,
    };
    current.output_folder = None;
    current.output_archive = None;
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
    inner
        .save_sequence_for_attempt(
            current.clone(),
            staging_folder.path().to_path_buf(),
            plan.clone(),
            attempt,
        )
        .await?;
    // staging 경로는 폴더를 만들기 전에 이미 DB에 기록됐다.
    let staging_for_create = staging_folder.clone();
    inner
        .run_file_op(move || staging_for_create.create())
        .await?;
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

async fn fetch_viewer_slide_sequence(
    inner: &Arc<Inner>,
    article_id: u64,
    attempt: &Arc<Attempt>,
) -> Result<Vec<Url>, JobError> {
    let viewer_url = inner.viewer_url(article_id).map_err(configuration_error)?;
    let viewer_response = fetch_with_clearance(
        inner,
        SiteRequest::document(viewer_url),
        "viewer document",
        None,
        attempt,
        RateLimitWaiter::Job(attempt.job_id.clone()),
    )
    .await?;
    let viewer_html = decode_html(&viewer_response.bytes, "viewer document")?;
    let slide_urls =
        parse_slide_sequence(&viewer_html, article_id).map_err(site_layout_job_error)?;
    Ok(slide_urls)
}

/// viewer를 다시 읽어 저장된 **Slide Sequence**와 비교하고 새 URL 목록을 돌려준다.
///
/// 개수와 순서, 각 **Slide** URL의 경로만 본다. 출처·쿼리·조각은 보지 않는다.
/// 다르면 어느 부분이 달라졌는지 계산해 `article_changed`로 끝난다.
async fn reread_saved_slide_sequence(
    inner: &Arc<Inner>,
    article_id: u64,
    saved: &[SlideRecord],
    attempt: &Arc<Attempt>,
) -> Result<Vec<Url>, JobError> {
    let fresh = fetch_viewer_slide_sequence(inner, article_id, attempt).await?;
    let mismatch = if saved.len() != fresh.len() {
        Some(format!(
            "{} Slides were saved but the viewer now lists {}",
            saved.len(),
            fresh.len()
        ))
    } else {
        saved
            .iter()
            .zip(&fresh)
            .position(|(saved, fresh)| saved.url.path() != fresh.path())
            .map(|position| format!("Slide {} is no longer at the saved position", position + 1))
    };
    let Some(detail) = mismatch else {
        return Ok(fresh);
    };
    Err(EngineError::new(
        ErrorCode::ArticleChanged,
        format!(
            "The Article's Slide Sequence changed since this download started: {detail}. Choose Start over to download the current revision."
        ),
    )
    .into())
}

/// 저장된 **Slide Sequence**가 있는 작업의 복구 표를 적용한다.
///
/// 받을 **Slide**가 남아 있으면 기록을 바꾸기 전에 viewer를 다시 읽어
/// **Slide Sequence**를 비교한다. 다르면 `article_changed`로 끝나며 받아 둔
/// 파일과 기록은 그대로 남는다. 같으면 새로 읽은 URL로 남은 **Slide**를 받는다.
struct ResumedOutputContext<'a> {
    captured: &'a Settings,
    metadata: Option<&'a ArticleMetadata>,
    source_url: &'a Url,
}

async fn prepare_resumed_download(
    inner: &Arc<Inner>,
    job_id: &str,
    article_id: u64,
    download_root: &Path,
    stored: storage::ValidSequence,
    attempt: &Arc<Attempt>,
    output: ResumedOutputContext<'_>,
) -> Result<PreparedDownload, JobError> {
    let ResumedOutputContext {
        captured,
        metadata,
        source_url,
    } = output;
    let total = stored.total();
    let (old_staging, recorded_final, stored_slides) = stored.into_parts();
    // download root 자체에 접근할 수 없으면 staging이 없는 것으로 보지 않는다.
    // 검증 기록을 지우지 않고 io_error(path)로 실패한다.
    let root_for_check = download_root.to_path_buf();
    inner
        .run_file_op(move || staging::ensure_download_root_accessible(&root_for_check))
        .await?;

    let staging_present = {
        let staging_for_check = old_staging.clone();
        inner
            .run_file_op(move || staging_for_check.exists())
            .await?
    };
    if !staging_present {
        // [최종 경로 있음 | staging 없음] 이 모드가 만들 결과물이 모두 기록과
        // 맞으면 네트워크 요청 없이 완료만 기록한다. `.cbz`는 기록된 최종 기본
        // 경로의 `.cbz`가 이 작업의 내용과 모두 맞을 때만 이 작업이 놓은 것으로
        // 본다.
        if let Some(final_folder) = recorded_final.clone() {
            let mode = captured.output_mode;
            let folder_matches = if mode.writes_folder() {
                let folder_for_check = final_folder.clone();
                let slides_for_check = stored_slides.clone();
                inner
                    .run_file_op(move || folder_for_check.matches(&slides_for_check))
                    .await?
            } else {
                true
            };
            let complete = if folder_matches && mode.writes_archive() {
                if stored_slides.iter().all(SlideRecord::is_verified) {
                    let metadata = metadata.ok_or_else(|| {
                        EngineError::new(
                            ErrorCode::InternalError,
                            format!(
                                "Download Job {job_id} has no stored Article metadata for its archive."
                            ),
                        )
                    })?;
                    let slide_count = u32::try_from(stored_slides.len()).unwrap_or(u32::MAX);
                    let sidecars = if captured.metadata_sidecars {
                        sidecar::metadata_sidecars(metadata, source_url, slide_count)
                    } else {
                        Vec::new()
                    };
                    let expected = archive_entries(&stored_slides, &sidecars);
                    let archive_path = naming::archive_path(final_folder.path());
                    archive_matches_for_attempt(inner, attempt, &archive_path, &expected).await?
                } else {
                    false
                }
            } else {
                folder_matches
            };
            if complete {
                return Ok(PreparedDownload::AlreadyPublished {
                    outputs: CompletedOutputs::for_mode(mode, final_folder.path()),
                    staging_folder: old_staging,
                    slide_filenames: stored_slides
                        .iter()
                        .map(|slide| slide.filename.clone())
                        .collect(),
                });
            }
        }

        // [그 밖에 staging이 없는 경우] 받을 Slide가 남아 있으므로 viewer를 다시
        // 읽어 저장된 Slide Sequence와 비교한다. 기록은 비교가 끝나기 전까지
        // 바꾸지 않는다.
        let fresh_urls =
            reread_saved_slide_sequence(inner, article_id, &stored_slides, attempt).await?;
        let new_staging = staging::allocate_staging_folder(download_root, job_id);
        reset_for_new_staging_and_progress(inner, job_id, new_staging.path(), attempt).await?;
        let staging_for_create = new_staging.clone();
        inner
            .run_file_op(move || staging_for_create.create())
            .await?;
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
        inner.mark_downloading(job_id, 0, total);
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
    let verified = validation.verified.iter().copied().collect::<HashSet<_>>();
    let all_verified = verified.len() as u32 == total;
    let fresh_urls = if all_verified {
        None
    } else {
        // 받을 Slide가 남아 있으면 먼저 viewer를 다시 읽어 Slide Sequence를 비교한다.
        Some(reread_saved_slide_sequence(inner, article_id, &stored_slides, attempt).await?)
    };
    let verified_count = if validation.rejected.is_empty() {
        u32::try_from(verified.len()).unwrap_or(u32::MAX)
    } else {
        clear_slide_verifications_and_progress(inner, job_id, &validation.rejected, attempt).await?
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
    // 복구한 작업의 진행률은 검증된 Slide 수에서 이어진다.
    inner.mark_downloading(job_id, verified_count, total);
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

/// 기록된 최종 `.cbz`가 이 작업의 내용과 모두 맞는지 검사한다.
///
/// `.cbz` 만들기·검증과 같은 앱 전체 차례 잠금을 지키고, 차례를 기다리는
/// 동안에도 취소를 즉시 받는다.
async fn archive_matches_for_attempt(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
    path: &Path,
    expected: &[ArchiveEntry],
) -> Result<bool, JobError> {
    let _turn = wait_unless_cancelled(attempt, inner.archive_turn.lock()).await?;
    let path = path.to_path_buf();
    let expected = expected.to_vec();
    let attempt_for_cancel = Arc::clone(attempt);
    let outcome = inner
        .run_file_op(move || {
            archive::matches(&path, &expected, &|| attempt_for_cancel.is_cancelled())
        })
        .await?;
    match outcome {
        ArchiveMatch::Matches => Ok(true),
        ArchiveMatch::Differs => Ok(false),
        ArchiveMatch::Cancelled => Err(JobError::Stopped),
    }
}

/// 이 시도가 취소되면 기다리던 `future`를 버리고 [`JobError::Stopped`]로 끝난다.
async fn wait_unless_cancelled<F, T>(attempt: &Attempt, future: F) -> Result<T, JobError>
where
    F: std::future::Future<Output = T>,
{
    tokio::select! {
        biased;
        _ = attempt.cancelled() => Err(JobError::Stopped),
        value = future => Ok(value),
    }
}

/// 새 세션이 적용될 때까지 기다렸다가 이 번호의 Clearance 보류를 푼다.
/// 보류가 다른 것으로 바뀌었거나 사라졌으면 아무것도 하지 않는다.
async fn watch_clearance_hold(inner: Arc<Inner>, serial: u64, generation: u64) {
    let mut changes = inner.transport.session_changes();
    loop {
        if *changes.borrow_and_update() > generation {
            inner.finish_hold(serial);
            return;
        }
        let still_current = inner
            .state
            .lock()
            .expect("engine state mutex poisoned")
            .hold
            .as_ref()
            .is_some_and(|hold| hold.serial == serial);
        if !still_current {
            return;
        }
        if changes.changed().await.is_err() {
            return;
        }
    }
}

/// 연결 확인 차례를 쥔 동안의 정리 책임.
///
/// 확인이 끝나면 `probing`을 풀어 다음 차례를 알린다. 확인하던 작업이 멈춰
/// 차례를 놓으면 기다리는 다른 작업이 바로 이어서 확인할 수 있게 다음 확인
/// 시각을 앞당긴다.
struct ProbeTurn<'a> {
    inner: &'a Arc<Inner>,
    serial: u64,
    abandoned: bool,
}

impl Drop for ProbeTurn<'_> {
    fn drop(&mut self) {
        let mut state = self
            .inner
            .state
            .lock()
            .expect("engine state mutex poisoned");
        let Some(hold) = state.hold.as_mut() else {
            return;
        };
        if hold.serial != self.serial || !hold.probing {
            return;
        }
        hold.probing = false;
        if self.abandoned {
            hold.next_probe_at = Instant::now();
        }
        let hold = *hold;
        self.inner.hold_tx.send_replace(Some(hold));
    }
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending::<()>().await,
    }
}

/// 보류가 풀릴 때까지 기다린다.
///
/// 네트워크 보류 중에는 기다리는 작업 하나가 차례를 맡아 `request`로 연결을
/// 한 번 확인한다. 연결되면 보류를 풀고 돌아간다. 확인하던 작업이 멈추면
/// 차례를 놓아 다른 기다리는 작업이 이어서 확인한다.
async fn wait_for_hold_clear(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
    request: &SiteRequest,
    waiter: &RateLimitWaiter,
) -> Result<(), JobError> {
    enum Turn {
        Cleared,
        Probe(u64),
        Wait(Option<Instant>),
    }

    let mut hold_rx = inner.hold_tx.subscribe();
    loop {
        if attempt.is_cancelled() {
            return Err(JobError::Stopped);
        }
        let _ = hold_rx.borrow_and_update();
        let turn = {
            let mut state = inner.state.lock().expect("engine state mutex poisoned");
            match state.hold {
                None => Turn::Cleared,
                Some(hold) => match hold.kind {
                    QueueHold::NetworkBlocked
                        if !hold.probing && Instant::now() >= hold.next_probe_at =>
                    {
                        let mut hold = hold;
                        hold.probing = true;
                        hold.next_probe_at =
                            Instant::now() + inner.transport.connection_probe_interval();
                        state.hold = Some(hold);
                        inner.hold_tx.send_replace(Some(hold));
                        Turn::Probe(hold.serial)
                    }
                    QueueHold::NetworkBlocked if hold.probing => Turn::Wait(None),
                    QueueHold::NetworkBlocked => Turn::Wait(Some(hold.next_probe_at)),
                    QueueHold::ClearanceRequired { .. } => Turn::Wait(None),
                },
            }
        };
        match turn {
            Turn::Cleared => return Ok(()),
            Turn::Probe(serial) => {
                let mut turn_guard = ProbeTurn {
                    inner,
                    serial,
                    abandoned: false,
                };
                let probe_tracking = RequestTracking {
                    waiter: Some(waiter.clone()),
                    hold_gated: false,
                    rate_limit_response_index: 0,
                    response_retry_index: 0,
                    rate_limit_waited: None,
                };
                let connected = tokio::select! {
                    biased;
                    _ = attempt.cancelled() => {
                        turn_guard.abandoned = true;
                        return Err(JobError::Stopped);
                    }
                    connected = with_request_tracking(
                        probe_tracking,
                        inner.transport.probe(request.clone()),
                    ) => connected,
                };
                if connected {
                    inner.finish_hold(serial);
                    return Ok(());
                }
                // 연결되지 않았다. 차례를 놓고 다음 확인 시각까지 기다린다.
            }
            Turn::Wait(deadline) => {
                tokio::select! {
                    biased;
                    _ = attempt.cancelled() => return Err(JobError::Stopped),
                    changed = hold_rx.changed() => {
                        if changed.is_err() {
                            return Ok(());
                        }
                    }
                    _ = wait_until(deadline) => {}
                }
            }
        }
    }
}

/// 요청 하나를 보류 규칙과 함께 수행한다.
///
/// 보류 중에는 새 요청을 보내지 않고 보류가 풀릴 때까지 기다린다. 이미 보낸
/// 요청이 설정된 사이트 출처의 챌린지나 연결 수립 예산 소진으로 끝나면 작업을
/// 실패시키지 않고 보류를 건 뒤(또는 이미 걸린 보류에 합류한 뒤) 보류가 풀리면
/// 같은 요청을 다시 보낸다.
///
/// 챌린지를 받은 URL(리다이렉트 홉이면 그 홉)이 설정된 사이트 출처 밖이면 인증
/// 창으로 풀 수 없으므로 보류를 걸지 않고 지금처럼
/// [`ErrorCode::ChallengeRequired`]로 실패시킨다.
///
/// 이전 세대로 보낸 요청이 늦게 챌린지를 받으면 새 인증을 시작하지 않고 지금
/// 세션으로 다시 보낸다. 같은 세대의 챌린지는 이 요청이 더 이전 세대에서 챌린지를
/// 받은 적이 있거나 지금 세대로 성공한 요청이 없으면(세대 0 제외)
/// `rejected: true` 보류다.
///
/// 응답 시간 초과·`5xx`·`429`는 전송이 정한 대기 시간만큼 기다린 뒤 이 루프가
/// 다시 보낸다. 대기 횟수는 보류를 거쳐도 이어지고, 대기는 취소로 바로 끝난다.
/// 대기가 끝나면 루프 맨 위에서 보류가 풀렸는지 먼저 확인한다.
///
/// 응답 대기·보류 대기·확인 중에 일시정지·취소가 받아들여지면 그 요청을 즉시
/// 버리고 [`JobError::Stopped`]로 끝난다.
async fn fetch_with_clearance(
    inner: &Arc<Inner>,
    request: SiteRequest,
    label: &str,
    slide_index: Option<u32>,
    attempt: &Arc<Attempt>,
    waiter: RateLimitWaiter,
) -> Result<SiteResponse, JobError> {
    // 이 요청이 마지막으로 챌린지를 받은 세대.
    let mut challenged_generation: Option<u64> = None;
    // 응답 자동 재시도를 이미 몇 번 했는지. 보류를 거쳐도 유지한다.
    let mut response_retries = 0usize;
    // 이 요청이 받은 429 응답 횟수. `Retry-After`가 없는 429의 10·20·40초
    // 대기 단계에 쓴다.
    let mut rate_limit_responses = 0u32;
    loop {
        wait_for_hold_clear(inner, attempt, &request, &waiter).await?;
        let tracking = RequestTracking {
            waiter: Some(waiter.clone()),
            hold_gated: true,
            rate_limit_response_index: rate_limit_responses,
            response_retry_index: response_retries,
            rate_limit_waited: None,
        };
        let fetched = wait_unless_cancelled(
            attempt,
            with_request_tracking(tracking, async {
                match request.kind {
                    ResourceKind::Slide => {
                        let inner_for_bytes = Arc::clone(inner);
                        let attempt_for_bytes = Arc::clone(attempt);
                        let on_body_bytes = move |bytes: u64| {
                            inner_for_bytes.record_received_bytes(&attempt_for_bytes, bytes);
                        };
                        inner
                            .transport
                            .fetch_with_progress(request.clone(), &on_body_bytes)
                            .await
                    }
                    // 사이트 문서 요청은 속도에 넣지 않는다.
                    ResourceKind::Document => inner.transport.fetch(request.clone()).await,
                }
            }),
        )
        .await?;
        let generation = fetched.generation;
        match fetched.result {
            Ok(response) => {
                inner.record_session_success(generation);
                return Ok(response);
            }
            Err(TransportError::ChallengeRequired(challenged_url)) => {
                if !inner.site_origin.matches(&challenged_url) {
                    return Err(transport_engine_error(
                        TransportError::ChallengeRequired(challenged_url),
                        label,
                        slide_index,
                    )
                    .into());
                }
                let current = inner.transport.session_generation();
                if generation < current {
                    // 이전 세대로 보낸 요청이 늦게 받은 챌린지다. 지금 세션으로
                    // 다시 보낸다.
                    challenged_generation = Some(generation);
                    continue;
                }
                let rejected = challenged_generation.is_some_and(|challenged| challenged < current)
                    || (current > 0 && !inner.session_succeeded(current));
                challenged_generation = Some(generation);
                inner
                    .report_challenge(attempt, challenged_url, rejected, generation)
                    .await?;
                continue;
            }
            Err(TransportError::ConnectionResetExhausted) => {
                // 연결 수립 예산을 다 썼다. 네트워크 보류를 건다.
                inner.report_connection_exhausted(attempt)?;
                continue;
            }
            Err(TransportError::HoldBlocked) => {
                // 새 전송 직전에 보류가 걸렸다. 루프 맨 위에서 보류를 기다린
                // 뒤 같은 요청을 다시 보낸다. 응답 재시도 횟수는 늘지 않는다.
                continue;
            }
            Err(error) => {
                let Some(delay) = inner
                    .transport
                    .response_retry_delay(response_retries, &error)
                else {
                    return Err(transport_engine_error(error, label, slide_index).into());
                };
                response_retries += 1;
                if matches!(error, TransportError::RateLimited { .. }) {
                    // 서버 대기는 429 응답을 받은 전송이 이미 기록했다. 루프
                    // 맨 위에서 같은 서버 대기와 보류가 모두 풀린 뒤 다시 보낸다.
                    rate_limit_responses = rate_limit_responses.saturating_add(1);
                    continue;
                }
                wait_unless_cancelled(attempt, tokio::time::sleep(delay)).await?;
                continue;
            }
        }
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

/// 스냅샷과 IPC의 RFC 3339 표현이 감당할 수 있는 범위로 재개 시각을 제한한다.
/// 매우 큰 `Retry-After`가 와도 직렬화가 패닉하거나 실패하지 않게 한다.
fn safe_resume_at(time: SystemTime) -> OffsetDateTime {
    // 9999-12-31T23:59:59Z를 정수 초로 자른 상한.
    const MAX_RFC3339_NANOS: i128 = 253_402_300_799 * 1_000_000_000;
    let unix_nanos = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|elapsed| i128::try_from(elapsed.as_nanos()).unwrap_or(MAX_RFC3339_NANOS))
        .unwrap_or(0)
        .min(MAX_RFC3339_NANOS);
    OffsetDateTime::from_unix_timestamp_nanos(unix_nanos).unwrap_or(OffsetDateTime::UNIX_EPOCH)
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

    use async_trait::async_trait;

    use super::*;

    struct UnusedTransport;

    #[async_trait]
    impl SiteTransport for UnusedTransport {
        async fn fetch(&self, _request: SiteRequest) -> crate::transport::FetchOutcome {
            unreachable!("unit test does not fetch")
        }

        fn response_retry_delay(
            &self,
            _retry_index: usize,
            _error: &TransportError,
        ) -> Option<Duration> {
            None
        }

        fn session_generation(&self) -> u64 {
            0
        }

        fn session_changes(&self) -> watch::Receiver<u64> {
            let (_sender, receiver) = watch::channel(0);
            receiver
        }

        fn connection_probe_interval(&self) -> Duration {
            Duration::from_secs(1)
        }

        async fn probe(&self, _request: SiteRequest) -> bool {
            false
        }
    }

    struct UnusedClearance;

    #[async_trait]
    impl ClearanceProvider for UnusedClearance {
        async fn challenge_received(self: Arc<Self>, _challenged_url: Url, _rejected: bool) {}
    }

    struct UnusedTrash;

    impl TrashBin for UnusedTrash {
        fn recycle(&self, _path: &Path) -> Result<(), EngineError> {
            unreachable!("unit test does not recycle")
        }
    }

    async fn test_inner_with_running(
        running: HashMap<String, Arc<Attempt>>,
    ) -> (Arc<Inner>, tempfile::TempDir) {
        let temp = tempfile::tempdir().expect("create test temp dir");
        let download_root = temp.path().join("downloads");
        let data_root = temp.path().join("data");
        let config = EngineConfig::new(
            Url::parse("http://127.0.0.1:1").expect("parse test site URL"),
            download_root.clone(),
        )
        .expect("create test engine config");
        let site_origin =
            SiteOrigin::from_url(config.site_base_url()).expect("create test site origin");
        let cover_root = data_root.clone();
        let database = tokio::task::spawn_blocking(move || Database::open(&data_root))
            .await
            .expect("join database open")
            .expect("open test database");
        let settings = Settings {
            download_root,
            metadata_sidecars: true,
            output_template: DEFAULT_OUTPUT_TEMPLATE.to_string(),
            output_mode: OutputMode::Folder,
        };
        let (snapshot_tx, _snapshot_rx) = watch::channel(EngineSnapshot {
            revision: 0,
            jobs: Vec::new(),
            hold: None,
            rate_limit: None,
        });
        let (updates_tx, _) = broadcast::channel(UPDATE_CHANNEL_CAPACITY);
        let (hold_tx, _hold_rx) = watch::channel(None);
        let (hold_present_tx, _hold_present_rx) = watch::channel(false);
        let file_ops = ActiveDbOps::new();
        let inner = Arc::new(Inner {
            config,
            site_origin,
            db: Arc::new(database),
            transport: Arc::new(UnusedTransport),
            clearance: Arc::new(UnusedClearance),
            covers: CoverService::new(
                &cover_root,
                Arc::clone(&file_ops),
                Arc::new(UnusedTransport),
            ),
            state: Mutex::new(State {
                revision: 0,
                jobs: Vec::new(),
                job_settings: HashMap::new(),
                settings,
                running,
                hold: None,
                rate_limit: None,
                next_hold_serial: 0,
                succeeded_generation: 0,
                deleting_outputs: HashSet::new(),
                post_processing: HashMap::new(),
                speed: HashMap::new(),
                published_progress: HashMap::new(),
                listing_covers: HashMap::new(),
            }),
            snapshot_tx,
            updates_tx,
            hold_tx,
            hold_present_tx,
            tasks: Mutex::new(Vec::new()),
            listing_requests: Mutex::new(ListingRequests::default()),
            lifecycle: Arc::new(tokio::sync::RwLock::new(())),
            db_ops: ActiveDbOps::new(),
            file_ops,
            archive_turn: tokio::sync::Mutex::new(()),
            cleanup_turn: tokio::sync::Mutex::new(()),
            deletion_gate: tokio::sync::Mutex::new(()),
            trash: Arc::new(UnusedTrash),
            handles: AtomicUsize::new(1),
            shutdown_requested: AtomicBool::new(false),
            shutting_down: AtomicBool::new(false),
        });
        (inner, temp)
    }

    #[tokio::test]
    async fn settle_backup_ancestors_returns_so_the_caller_can_recheck_a_cleared_backup() {
        let (blocker_attempt, _blocker_finished) = Attempt::new("job-a", false);
        let mut running = HashMap::new();
        running.insert("job-a".to_string(), blocker_attempt);
        let (inner, _temp) = test_inner_with_running(running).await;
        let (attempt, _attempt_done) = Attempt::new("job-b", false);
        let blockers = [storage::BackupAncestor {
            job_id: "job-a".to_string(),
            final_folder: PathBuf::from("C:\\downloads\\job-a"),
        }];
        let started = tokio::time::Instant::now();
        let outcome = tokio::time::timeout(
            Duration::from_secs(1),
            settle_backup_ancestors(&inner, &attempt, &blockers),
        )
        .await;
        assert!(
            outcome.is_ok(),
            "a running ancestor whose backup is already gone must not be awaited forever"
        );
        assert!(outcome.expect("returned").is_ok());
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(_blocker_finished);
    }

    #[test]
    fn listing_requests_keep_cancellations_bounded_and_only_remove_their_own_attempt() {
        let mut requests = ListingRequests::default();

        // 등록 전에 온 취소는 소비될 때까지 기억하고, 소비한 뒤의 새 등록은 막지 않는다.
        assert!(requests.cancel("early").is_none());
        let (early, _early_done) = Attempt::new("early", false);
        assert!(matches!(
            requests.register("early", Arc::clone(&early)),
            ListingRegistration::Cancelled
        ));
        assert!(requests.cancelled.is_empty());
        assert!(!requests.active.contains_key("early"));
        let (first, _first_done) = Attempt::new("early", false);
        assert!(matches!(
            requests.register("early", Arc::clone(&first)),
            ListingRegistration::Registered(None)
        ));

        // 같은 ID의 새 요청은 이전 요청을 취소하고, 이전 요청의 해제는 새 요청을 지우지 않는다.
        let (replacement, _replacement_done) = Attempt::new("early", false);
        let previous = match requests.register("early", Arc::clone(&replacement)) {
            ListingRegistration::Registered(Some(previous)) => previous,
            _ => panic!("expected a replaced listing request"),
        };
        previous.cancel();
        assert!(previous.is_cancelled());
        requests.finish("early", &first);
        assert!(requests
            .active
            .get("early")
            .is_some_and(|current| Arc::ptr_eq(current, &replacement)));
        requests.finish("early", &replacement);
        assert!(!requests.active.contains_key("early"));

        // 활성 요청 취소는 취소 기록을 남기지 않는다.
        let (active, _active_done) = Attempt::new("active", false);
        assert!(matches!(
            requests.register("active", Arc::clone(&active)),
            ListingRegistration::Registered(None)
        ));
        let cancelled = requests
            .cancel("active")
            .expect("an active request is returned for cancellation");
        cancelled.cancel();
        assert!(active.is_cancelled());
        assert!(requests.active.is_empty());
        assert!(requests.cancelled.is_empty());

        // 알 수 없는 ID 취소는 상한 안에서만 기억하고 오래된 것부터 잊는다.
        for index in 0..(MAX_REMEMBERED_LISTING_CANCELLATIONS * 2) {
            assert!(requests.cancel(&format!("missing-{index}")).is_none());
        }
        assert_eq!(
            requests.cancelled.len(),
            MAX_REMEMBERED_LISTING_CANCELLATIONS
        );
        assert!(!requests.cancelled.iter().any(|id| id == "missing-0"));
        let oldest_kept = format!("missing-{MAX_REMEMBERED_LISTING_CANCELLATIONS}");
        assert_eq!(
            requests.cancelled.front().map(String::as_str),
            Some(oldest_kept.as_str())
        );
        let newest = format!("missing-{}", MAX_REMEMBERED_LISTING_CANCELLATIONS * 2 - 1);
        assert_eq!(
            requests.cancelled.back().map(String::as_str),
            Some(newest.as_str())
        );

        // 종료는 활성 요청과 취소 기록을 모두 비운다.
        let (last, _last_done) = Attempt::new("last", false);
        assert!(matches!(
            requests.register("last", Arc::clone(&last)),
            ListingRegistration::Registered(None)
        ));
        let attempts = requests.cancel_all();
        assert_eq!(attempts.len(), 1);
        attempts[0].cancel();
        assert!(last.is_cancelled());
        assert!(requests.active.is_empty());
        assert!(requests.cancelled.is_empty());
    }

    struct ListingRaceTransport {
        fetched: Arc<AtomicBool>,
        release: Arc<tokio::sync::Notify>,
        article_id: u64,
    }

    #[async_trait]
    impl SiteTransport for ListingRaceTransport {
        async fn fetch(&self, request: SiteRequest) -> crate::transport::FetchOutcome {
            self.fetched.store(true, Ordering::SeqCst);
            self.release.notified().await;
            let html = format!(
                concat!(
                    "<!DOCTYPE html><html><head><meta charset=\"utf-8\"></head><body><main>",
                    "<div class=\"container\"><h1>Race Listing</h1>",
                    "<div class=\"grid\"><a href=\"/articles/{id}\">",
                    "<div class=\"line-clamp-2\">{title}</div></a></div>",
                    "</div></main></body></html>"
                ),
                id = self.article_id,
                title = "Race Article",
            );
            crate::transport::FetchOutcome {
                // `record_session_success`가 상태 잠금을 잡지 않도록 현재 세대와 다른
                // 세대를 싣는다. 이 시험은 완료 기록 읽기와 상태 읽기 사이만 다룬다.
                generation: 0,
                result: Ok(SiteResponse {
                    bytes: html.into_bytes(),
                    final_url: request.url,
                }),
            }
        }

        fn response_retry_delay(
            &self,
            _retry_index: usize,
            _error: &TransportError,
        ) -> Option<Duration> {
            None
        }

        fn session_generation(&self) -> u64 {
            1
        }

        fn session_changes(&self) -> watch::Receiver<u64> {
            let (_sender, receiver) = watch::channel(0);
            receiver
        }

        fn connection_probe_interval(&self) -> Duration {
            Duration::from_secs(1)
        }

        async fn probe(&self, _request: SiteRequest) -> bool {
            false
        }
    }

    /// 완료 기록을 읽고 상태 잠금을 잡는 사이에 완료 커밋이 끼어들면, 목록 결과가
    /// 완료된 작품을 새 작품(completed=false, active=false)으로 돌려준다.
    ///
    /// 바깥에서 이 순서를 만들 수 없어 엔진 내부 시험으로 상태 잠금을 쥔 채 목록의
    /// 완료 기록 읽기를 끝내고, 실제 완료 영속화 함수를 그 틈에 실행한다. 잠금
    /// 순서를 고친 뒤에는 목록이 DB 잠금을 쥔 채 상태 잠금을 기다리므로 커밋이
    /// 끼어들지 못하고, 목록은 아직 활성인 작업을 active=true로 돌려준다.
    #[test]
    fn listing_reads_cannot_miss_a_completion_committed_between_history_and_state() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("multi-thread runtime");
        let temp = tempfile::tempdir().expect("tempdir");
        let site_url = Url::parse("http://127.0.0.1:1/").expect("site URL");
        let config =
            EngineConfig::new(site_url, temp.path().join("downloads")).expect("engine config");
        let fetched = Arc::new(AtomicBool::new(false));
        let release = Arc::new(tokio::sync::Notify::new());
        let article_id = 9_999_001u64;
        let transport: Arc<dyn SiteTransport> = Arc::new(ListingRaceTransport {
            fetched: Arc::clone(&fetched),
            release: Arc::clone(&release),
            article_id,
        });
        let engine = rt
            .block_on(DownloaderEngine::open_with_trash(
                config,
                temp.path().join("data"),
                transport,
                Arc::new(UnusedClearance),
                Arc::new(UnusedTrash),
            ))
            .expect("open engine");
        let inner = Arc::clone(&engine.inner);
        let article_url =
            Url::parse(&format!("http://127.0.0.1:1/articles/{article_id}")).expect("article URL");
        let settings = inner
            .state
            .lock()
            .expect("engine state mutex poisoned")
            .settings
            .clone();
        let mut connection = inner.db.lock();
        let created = storage::persist_submission_jobs(
            &mut connection,
            inner.db.path(),
            &settings,
            &[],
            &[storage::NewJobSpec {
                article_id,
                source_url: article_url.clone(),
                status: JobStatus::Downloading,
                is_replacement: false,
            }],
        )
        .expect("seed an active Download Job");
        drop(connection);
        let created_job = created.into_iter().next().expect("seeded job");
        let job_id = created_job.id.clone();
        let ending = DownloadJob {
            id: job_id.clone(),
            article_id,
            source_url: article_url,
            status: JobStatus::Completed,
            progress: JobProgress {
                completed: 1,
                total: Some(1),
                bytes_per_second: None,
            },
            metadata: Some(ArticleMetadata {
                article_id,
                title: "Race Article".to_string(),
                artists: Vec::new(),
                groups: Vec::new(),
                parodies: Vec::new(),
                characters: Vec::new(),
                tags: Vec::new(),
                language: crate::model::Language::Missing,
                category: None,
                cover_url: Url::parse("http://127.0.0.1:1/cover.webp").expect("cover URL"),
            }),
            output_folder: Some(temp.path().join("downloads").join(article_id.to_string())),
            output_archive: None,
            error: None,
            is_replacement: false,
        };

        let listing_url = "http://127.0.0.1:1/artists/100001?page=2";
        let engine_for_listing = engine.clone();
        let listing_task = rt.spawn(async move {
            engine_for_listing
                .load_listing(listing_url, "completion-race")
                .await
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !fetched.load(Ordering::SeqCst) {
            assert!(
                std::time::Instant::now() < deadline,
                "the listing fetch did not start"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut state = inner.state.lock().expect("engine state mutex poisoned");
        state.jobs.push(created_job);
        // 상태 잠금을 쥔 채 응답을 돌려주어, 목록이 완료 기록을 읽은 뒤 상태
        // 잠금을 기다리도록 만든다.
        release.notify_one();
        std::thread::sleep(Duration::from_millis(100));

        let stop = Arc::new(AtomicBool::new(false));
        let (injected_tx, injected_rx) = std::sync::mpsc::channel();
        let injector = {
            let inner = Arc::clone(&inner);
            let stop = Arc::clone(&stop);
            let ending = ending.clone();
            std::thread::spawn(move || {
                let mut connection = inner.db.lock();
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                let persistence = storage::persist_ending_with_fallback(
                    &mut connection,
                    inner.db.path(),
                    &ending,
                    &[],
                    time::OffsetDateTime::now_utc(),
                );
                assert_eq!(
                    persistence.outcome,
                    EndingOutcome::EndingAndClaims,
                    "the injected completion must commit"
                );
                let _ = injected_tx.send(());
            })
        };
        let injected = injected_rx.recv_timeout(Duration::from_millis(250)).is_ok();
        if injected {
            // 완료 커밋이 성공한 경우에는 메모리 상태에도 같은 종료를 반영한다.
            let job = state
                .jobs
                .iter_mut()
                .find(|job| job.id == job_id)
                .expect("seeded job in memory");
            job.status = ending.status;
            job.progress = ending.progress;
            job.metadata = ending.metadata.clone();
            job.output_folder = ending.output_folder.clone();
            job.output_archive = ending.output_archive.clone();
            job.error = ending.error.clone();
        } else {
            stop.store(true, Ordering::SeqCst);
        }
        drop(state);

        let page = rt
            .block_on(listing_task)
            .expect("join listing task")
            .expect("listing result");
        injector.join().expect("join completion injector");
        rt.block_on(engine.shutdown());
        assert_eq!(page.candidates.len(), 1);
        let candidate = &page.candidates[0];
        assert_eq!(candidate.article_id, article_id);
        if injected {
            assert!(
                candidate.completed,
                "a completion committed before the state read must be reported as completed"
            );
            assert!(
                !candidate.active,
                "a completed Download Job must not be reported as active"
            );
        } else {
            assert!(
                candidate.active,
                "a Download Job that was still active must remain active in the listing"
            );
            assert!(!candidate.completed);
            assert_eq!(
                page.snapshot.revision, 0,
                "load_listing must not publish a snapshot or bump the revision"
            );
            let snapshotted = page
                .snapshot
                .jobs
                .iter()
                .find(|job| job.id == job_id)
                .expect("the listing snapshot contains the active job");
            assert_eq!(snapshotted.status, JobStatus::Downloading);
        }
    }

    #[test]
    fn speed_tracker_drops_bytes_older_than_the_window_and_reports_zero_when_quiet() {
        let start = StdInstant::now();
        let mut tracker = SpeedTracker::default();
        assert_eq!(
            tracker.bytes_per_second(start),
            None,
            "아직 바이트를 받지 않았으면 속도가 없다"
        );

        tracker.record(start, 6000);
        assert_eq!(
            tracker.bytes_per_second(start),
            Some(2000),
            "3초 창의 평균은 6000바이트 / 3초다"
        );

        tracker.record(start + Duration::from_secs(2), 3000);
        assert_eq!(
            tracker.bytes_per_second(start + Duration::from_secs(2)),
            Some(3000),
            "창 안의 모든 바이트를 합쳐 평균낸다"
        );

        assert_eq!(
            tracker.bytes_per_second(start + Duration::from_secs(4)),
            Some(1000),
            "3초보다 오래된 첫 표본은 평균에서 빠진다"
        );
        assert_eq!(
            tracker.bytes_per_second(start + Duration::from_secs(6)),
            Some(0),
            "새 수신이 없으면 창이 비어 속도가 0으로 내려간다"
        );
    }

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

    #[test]
    fn safe_resume_at_clamps_extreme_system_times_and_serializes_rfc3339() {
        let far = SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(253_402_300_799 + 86_400 * 365 * 100))
            .expect("representable far time");
        let clamped = safe_resume_at(far);
        assert_eq!(clamped.year(), 9999);
        let state = RateLimitState {
            jobs: vec![RateLimitJobWait {
                job_id: "job".to_string(),
                resume_at: clamped,
            }],
            listings: Vec::new(),
        };
        let json = serde_json::to_value(&state).expect("clamped RFC 3339 serializes");
        assert_eq!(json["jobs"][0]["resumeAt"], "9999-12-31T23:59:59Z");
        let huge_input = SystemTime::UNIX_EPOCH
            .checked_add(Duration::from_secs(u64::MAX / 2))
            .unwrap_or(far);
        let huge = safe_resume_at(huge_input);
        assert!(huge.year() <= 9999);
        let _ = serde_json::to_string(&huge).expect("year in range serializes");
    }
}
