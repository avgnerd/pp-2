mod cleanup;
mod listing_requests;
mod queue;
mod requests;
mod rollback;
mod slides;
mod updates;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use url::Url;

use self::cleanup::{cleanup_pending_at_startup, cleanup_pending_leftovers};
use self::listing_requests::ListingRequests;
use self::requests::{fetch_with_clearance, ActiveHold};
use self::rollback::{
    ended_replacement_error, recover_unfinished_replacements_at_startup,
    roll_back_competing_replacements, roll_back_replacement, roll_back_replacement_before_attempt,
    settle_backup_ancestors, RollbackOutcome,
};
use self::slides::{
    accept_slide_body, archive_entries, prepare_fresh_download, prepare_resumed_download,
    record_verified_slide_for_attempt, report_slide_mismatch, PreparedDownload,
    ResumedOutputContext,
};
use self::updates::{progress_ticker, publish_rate_limit_changes, SpeedTracker};
use crate::archive::{self, ArchiveError, ArchiveMatch};
use crate::clearance::ClearanceProvider;
use crate::cover::{CoverImage, CoverService};
use crate::error::{ConfigError, EngineError, ErrorCode, SiteLayoutError};
use crate::model::{
    CompletedHistoryRecord, DownloadJob, EngineSnapshot, EngineUpdate, JobProgress, JobStatus,
    OutputMode, RateLimitState, Settings,
};
use crate::naming::{self, DEFAULT_OUTPUT_TEMPLATE};
use crate::output::{self, OutputOpener};
use crate::replacement::{self, ReplacementBackups};
use crate::session::SiteOrigin;
use crate::sidecar;
use crate::staging::{
    self, ArchiveMove, FolderMove, OwnedFinalFolder, OwnedStagingFolder, SlideMismatch, SlideRecord,
};
use crate::storage::{self, Database, LoadedJob};
use crate::transport::{RateLimitWaiter, SiteRequest, SiteTransport};
use crate::trash::{TrashBin, WindowsTrashBin};

/// 진행률을 포함한 모든 엔진 갱신을 구독자에게 전달하는 채널 용량.
const UPDATE_CHANNEL_CAPACITY: usize = 256;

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

fn shutting_down_error() -> EngineError {
    EngineError::new(
        ErrorCode::InternalError,
        "The download engine is shutting down.",
    )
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use async_trait::async_trait;

    use crate::error::TransportError;
    use crate::model::ArticleMetadata;
    use crate::storage::EndingOutcome;
    use crate::transport::SiteResponse;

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
}
