mod article_cache;
mod cleanup;
mod language_resolve;
mod listing_requests;
mod pending_requests;
mod queue;
mod requests;
mod rollback;
mod slides;
mod updates;
mod worker;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::Connection;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use url::Url;

use self::article_cache::ArticleMetadataCache;
use self::cleanup::cleanup_pending_at_startup;
use self::pending_requests::PendingRequests;
use self::requests::ActiveHold;
use self::rollback::recover_unfinished_replacements_at_startup;
use self::updates::{progress_ticker, publish_rate_limit_changes, SpeedTracker};
use crate::clearance::ClearanceProvider;
use crate::cover::{CoverImage, CoverService};
use crate::error::{ConfigError, EngineError, ErrorCode, SiteLayoutError};
use crate::model::{
    CompletedHistoryRecord, DownloadJob, EngineSnapshot, EngineUpdate, JobProgress, JobSettings,
    JobStatus, OutputMode, RateLimitState, Settings,
};
use crate::naming::{self, DEFAULT_OUTPUT_TEMPLATE};
use crate::output::{self, OutputOpener};
use crate::proxy::{read_system_proxy_settings, ProxyMode, ProxySettings, SystemProxySettings};
use crate::request_slots::{FirstRequestGuard, FirstRequestOrder};
use crate::session::SiteOrigin;
use crate::storage::{self, Database, LoadedJob};
use crate::transport::SiteTransport;
use crate::trash::{TrashBin, WindowsTrashBin};

/// 진행률을 포함한 모든 엔진 갱신을 구독자에게 전달하는 채널 용량.
const UPDATE_CHANNEL_CAPACITY: usize = 256;

/// Windows 수동 프록시 설정을 다시 읽는 간격. 계약의 10초 안에 전환되도록 1초다.
const SYSTEM_PROXY_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// 한 작업 시도. 상태와 worker가 같은 `Arc`를 공유한다.
///
/// 일시정지·취소는 `cancelled`를 켠다. 시도를 등록할 때 돌려준 완료 신호
/// 수신자를 worker가 끝까지 쥐므로, worker가 끝나거나 abort되어도
/// `finished.closed()`를 기다리는 쪽이 깨어난다. 시작하지 못한 시도의 수신자는
/// 목록이 버려질 때 함께 닫힌다.
struct Attempt {
    job_id: String,
    cancelled: watch::Sender<bool>,
    /// 형제 **Slide**가 실패해 이 시도의 남은 요청을 멈추라는 신호. 일시정지·
    /// 취소와 달리 이미 시작한 파일 쓰기·검증 기록은 끝까지 마치게 둔다.
    halted: watch::Sender<bool>,
    finished: watch::Sender<()>,
    publishing: AtomicBool,
    /// 모두 재개로 돌아왔지만 이전 시도가 아직 멈추지 않아 자기 자리 하나를
    /// 맡아 둔 시도인지. 이 시도가 `state.running`에서 사라지면 표시도 함께
    /// 사라지므로 별도로 지울 필요가 없다.
    reserved: AtomicBool,
}

impl Attempt {
    fn new(job_id: &str, publishing: bool) -> (Arc<Self>, watch::Receiver<()>) {
        let (cancelled, _) = watch::channel(false);
        let (halted, _) = watch::channel(false);
        let (finished, worker_done) = watch::channel(());
        (
            Arc::new(Self {
                job_id: job_id.to_string(),
                cancelled,
                halted,
                finished,
                publishing: AtomicBool::new(publishing),
                reserved: AtomicBool::new(false),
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

    /// 형제 **Slide**의 실패로 남은 요청을 멈춘다.
    fn halt(&self) {
        self.halted.send_replace(true);
    }

    fn is_halted(&self) -> bool {
        *self.halted.borrow()
    }

    /// 일시정지·취소되었거나 형제 **Slide**의 실패로 중단된 시도인지.
    fn is_stopped(&self) -> bool {
        self.is_cancelled() || self.is_halted()
    }

    /// 일시정지·취소되거나 형제 **Slide**의 실패로 중단될 때까지 기다린다.
    async fn stopped(&self) {
        let mut cancelled = self.cancelled.subscribe();
        let mut halted = self.halted.subscribe();
        loop {
            if *cancelled.borrow_and_update() || *halted.borrow_and_update() {
                return;
            }
            tokio::select! {
                changed = cancelled.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                changed = halted.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
            }
        }
    }

    fn is_publishing(&self) -> bool {
        self.publishing.load(Ordering::SeqCst)
    }

    fn reserve_seat(&self) {
        self.reserved.store(true, Ordering::SeqCst);
    }

    fn release_seat(&self) {
        self.reserved.store(false, Ordering::SeqCst);
    }

    fn reserves_seat(&self) -> bool {
        self.reserved.load(Ordering::SeqCst)
    }

    async fn wait_finished(&self) {
        self.finished.closed().await;
    }
}

/// 새 시도와 worker가 끝까지 쥘 완료 신호 수신자, 아직 첫 요청 차례를 쥔 표.
/// worker로 넘기지 못하고 버리면 표도 함께 풀린다.
struct StartedAttempt {
    attempt: Arc<Attempt>,
    worker_done: watch::Receiver<()>,
    first_request: FirstRequestGuard,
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
/// 다음 다섯 곳에서 주며, 모두 현재 `max_concurrent_jobs` 한도 안에서 가장 먼저
/// 추가된 대기 작업부터 고른다.
///
/// - [`DownloaderEngine::open`]이 예약하는 복구 패스
/// - [`DownloaderEngine::submit_text`]. 새 작업뿐 아니라 복구된 작업을 포함한
///   기존 대기 작업도 시작할 수 있으며, 추가할 URL이 없는 호출도 마찬가지다.
/// - 제어 명령([`DownloaderEngine::pause_job`], [`DownloaderEngine::resume_job`],
///   [`DownloaderEngine::cancel_job`], [`DownloaderEngine::retry_job`],
///   [`DownloaderEngine::start_over_job`]). 빈 슬롯이나 재개·재시도한 작업을
///   이 호출의 런타임에서 시작할 수 있다.
/// - 작업의 종료. 다음 대기 작업은 끝난 worker의 런타임에서 이어진다.
/// - [`DownloaderEngine::update_settings`]. 값을 올려 저장하면 새 한도 안의
///   빈 슬롯에 맞춰 기다리던 작업을 이 호출의 런타임에서 시작할 수 있다.
///
/// 따라서 `open`, `submit_text`, 제어 명령, `update_settings`를 호출한 런타임은 모두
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
    /// 경로 적용 결정을 직렬화한다. 기본 잠금 획득 순서는
    /// `proxy_control → DB 연결 → 엔진 state → 전송 입장 → 전송 state → RateLimitGate state`
    /// 이다. 경로 적용은 `proxy_control`을 쥔 채 전송 입장의 배타 구간에서
    /// 전송 상태를 바꾸고, 입장을 놓은 뒤에 엔진 `state`의 이전 보류를 정리한다.
    /// 요청 future를 poll하는 동안에는 전송 입장의 공유 구간을 쥐고, 그 안에서
    /// 응답 본문 진행률 콜백이 엔진 `state`를 잡을 수 있다(전송 입장 → 엔진
    /// state). 엔진 `state`를 쥔 코드는 전송 입장을 기다리지 않으며,
    /// `report_challenge`·`record_session_success`는 엔진 `state` 안에서 전송
    /// 상태만 읽는다. DB를 쥔 코드는 `proxy_control`을 다시 잡지 않고, 엔진
    /// `state`를 쥔 코드는 DB나 `proxy_control`을 잡지 않는다.
    proxy_control: Mutex<ProxyControl>,
    system_proxy_reader: Arc<dyn Fn() -> Result<SystemProxySettings, String> + Send + Sync>,
    /// 상태 변경의 전체 스냅샷만 보내는 기존 구독 채널.
    snapshot_tx: watch::Sender<EngineSnapshot>,
    /// 전체 스냅샷과 진행률 갱신을 발행 순서대로 보내는 채널. 구독자는
    /// `snapshot()`으로 현재 상태를 먼저 읽고 이 채널의 갱신을 적용한다.
    updates_tx: broadcast::Sender<EngineUpdate>,
    /// 보류가 바뀌거나 확인 차례 같은 내부 상태가 바뀔 때마다 새 값을 보낸다.
    /// 기다리는 작업은 이 신호로 보류가 풀렸는지, 확인 차례가 되었는지 안다.
    hold_tx: watch::Sender<Option<ActiveHold>>,
    /// 한 작업이 동시에 받을 수 있는 **Slide** 수. 설정을 저장할 때마다 바뀌며
    /// 받고 있는 작업이 이 신호를 구독해 새 한도를 바로 적용한다.
    slide_limit_tx: watch::Sender<u32>,
    /// 전송 계층에 넘기는 보류 유무 신호. 보류 중에는 새 요청을 보내지 않는다.
    hold_present_tx: watch::Sender<bool>,
    tasks: Mutex<Vec<JoinHandle<()>>>,
    /// 진행 중이거나 보류를 기다리는 **Listing** 요청과 등록 전에 온 취소 기록.
    /// `cancel_listing`과 종료가 같은 깃발로 즉시 멈추게 한다.
    listing_requests: Mutex<PendingRequests>,
    /// 진행 중이거나 보류·요청 제한 대기를 기다리는 언어 알아보기 요청.
    language_requests: Mutex<PendingRequests>,
    /// 알아보기로 읽은 **Article** 메타데이터의 메모리 캐시.
    article_cache: ArticleMetadataCache,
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
    /// 작업 worker가 띄운 **Slide** 자식 태스크를 추적한다. 부모 worker가
    /// abort되면 `JoinSet`이 버려져 자식에게 중단 신호는 가지만, 자식 future가
    /// 실제로 사라졌는지는 별도로 기다려야 한다.
    slide_tasks: Arc<ActiveDbOps>,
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

struct ProxyControl {
    proxy: ProxySettings,
    system: SystemProxySettings,
    /// 저장이나 감시 적용이 경로 결정을 바꿀 때마다 올린다. 감시가 잠금 밖에서
    /// 읽은 시스템 값이 그 사이 저장과 겹쳤는지 판단한다.
    revision: u64,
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
    /// 이 엔진을 연 뒤 실제로 `Completed`가 적용된 완료 횟수.
    completed_count: u64,
    jobs: Vec<DownloadJob>,
    /// 작업을 추가할 때 캡처한 저장 설정 네 항목. `DownloadJob`의 UI 계약에는
    /// 넣지 않고 여기서만 추적한다. 앱 전체의 현재 동시 처리 한도는 여기에
    /// 넣지 않는다.
    job_settings: HashMap<String, JobSettings>,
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
    /// 새로 시작한 시도의 첫 요청 차례. 시도를 등록한 순서대로 티켓이 쌓인다.
    first_requests: Arc<FirstRequestOrder>,
    /// 모두 일시정지로 멈춘 작업 id. `status == Paused`인 작업에만 있을 수
    /// 있으며, 개별 재개·취소·종료나 모두 재개가 지운다.
    paused_by_all: HashSet<String>,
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
    /// 클레임된 더 뒤의 스냅샷을 볼 수 있다. 어느 경우에도 활성 작업 수는
    /// 저장된 `max_concurrent_jobs`를 넘지 않는다.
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
        Self::open_with_trash_and_proxy_reader(
            config,
            data_root,
            transport,
            clearance,
            trash,
            Arc::new(read_system_proxy_settings),
        )
        .await
    }

    /// [`Self::open_with_trash`]와 같지만 시스템 프록시 값을 읽는 곳을 바꿔 끼운다.
    /// 시험은 실제 Windows 설정 대신 결정적인 값을 읽게 한다.
    #[doc(hidden)]
    pub async fn open_with_trash_and_proxy_reader(
        config: EngineConfig,
        data_root: impl Into<PathBuf>,
        transport: Arc<dyn SiteTransport>,
        clearance: Arc<dyn ClearanceProvider>,
        trash: Arc<dyn TrashBin>,
        system_proxy_reader: Arc<dyn Fn() -> Result<SystemProxySettings, String> + Send + Sync>,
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
            paused_by_all,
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
        // 전송은 DB보다 먼저 만들어졌으므로, 복구 작업을 띄우기 전에 저장된
        // 설정을 지금 경로에 적용해야 다시 시작한 뒤 첫 요청부터 같은 경로를 쓴다.
        let saved_proxy = settings.proxy.clone();
        let initial_system = if saved_proxy.mode == ProxyMode::System {
            match system_proxy_reader() {
                Ok(system) => system,
                Err(error) => {
                    eprintln!(
                        "HentaiPaw Downloader: could not read Windows proxy settings at startup; using a direct connection until the next read succeeds: {error}"
                    );
                    SystemProxySettings::default()
                }
            }
        } else {
            SystemProxySettings::default()
        };
        transport.prepare_proxy_route(&saved_proxy, &initial_system)?;
        transport.apply_proxy_route();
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
        let (slide_limit_tx, _initial_slide_limit_receiver) =
            watch::channel(settings.max_concurrent_slides_per_job);
        let file_ops = ActiveDbOps::new();
        let covers = CoverService::new(&data_root, Arc::clone(&file_ops), Arc::clone(&transport));
        transport.set_hold_gate(hold_present_tx.subscribe());
        transport.set_request_limits(
            settings.max_concurrent_requests,
            settings.max_concurrent_slides_per_job,
        );
        let inner = Arc::new(Inner {
            config,
            site_origin,
            db: database,
            transport,
            clearance,
            covers,
            proxy_control: Mutex::new(ProxyControl {
                proxy: saved_proxy,
                system: initial_system,
                revision: 0,
            }),
            system_proxy_reader,
            state: Mutex::new(State {
                revision: 0,
                completed_count: 0,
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
                first_requests: FirstRequestOrder::new(),
                paused_by_all,
            }),
            snapshot_tx,
            updates_tx,
            hold_tx,
            slide_limit_tx,
            hold_present_tx,
            tasks: Mutex::new(Vec::new()),
            listing_requests: Mutex::new(PendingRequests::default()),
            language_requests: Mutex::new(PendingRequests::default()),
            article_cache: ArticleMetadataCache::new(),
            lifecycle: Arc::new(tokio::sync::RwLock::new(())),
            db_ops: ActiveDbOps::new(),
            file_ops,
            slide_tasks: ActiveDbOps::new(),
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
            tasks.push(
                tokio::runtime::Handle::current().spawn(watch_system_proxy(Arc::clone(&inner))),
            );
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
    ///
    /// 요청을 보내지 않고 그 서버의 `429` 대기를 기다려야 하면 기다리지 않고
    /// `rate_limited`로 바로 거부한다. 이 오류에는 `status`가 없고 남은 시간을
    /// 초로 올림한 `retryAfterSeconds`(1 이상)가 있다. 보내지 않은 요청은 받지
    /// 못한 표지로 세지 않으므로 대기가 끝난 뒤 다시 부르면 바로 받는다. 요청을
    /// 보낸 뒤 응답이 `429`이면 `status`가 429이고 받지 못한 표지로 센다.
    pub async fn cover(&self, article_id: u64, cover_url: &Url) -> Result<CoverImage, EngineError> {
        self.inner.covers.get(article_id, cover_url).await
    }

    /// 저장된 작업 메타데이터의 표지 주소로 그 작품의 표지를 읽거나 받는다.
    ///
    /// 받기와 `429` 처리 규칙은 [`Self::cover`]와 같다.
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

    /// 인증 프로필 정리에서 지워서는 안 되는 경로를 모은다.
    ///
    /// 지금 저장 폴더, 작업 목록과 완료 기록에 남은 결과물 경로, 끝나지 않은
    /// 작업의 staging 폴더를 돌려준다. 저장된 기록을 읽지 못하면 `Err`를
    /// 돌려주며, 호출자는 그때는 아무 프로필도 지우지 않아야 한다.
    pub fn clearance_cleanup_protected_paths(&self) -> Result<Vec<PathBuf>, EngineError> {
        let mut paths = {
            let state = self
                .inner
                .state
                .lock()
                .expect("engine state mutex poisoned");
            let mut paths = vec![state.settings.download_root.clone()];
            for job in &state.jobs {
                if let Some(folder) = &job.output_folder {
                    paths.push(folder.clone());
                }
                if let Some(archive) = &job.output_archive {
                    paths.push(archive.clone());
                }
            }
            paths
        };
        let connection = self.inner.db.lock();
        for record in storage::read_completed_history(&connection, self.inner.db.path())? {
            if let Some(folder) = record.output_folder {
                paths.push(folder);
            }
            if let Some(archive) = record.output_archive {
                paths.push(archive);
            }
        }
        paths.extend(storage::unfinished_staging_folders(
            &connection,
            self.inner.db.path(),
        )?);
        Ok(paths)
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

    /// Settings를 검사하고 저장한다.
    ///
    /// 템플릿 문법과 경로 길이 예산을 먼저 검사하고, 동시 처리 한도 세 값이나
    /// 한 묶음의 **Listing** 쪽 수가 범위를 벗어나면 저장하지 않는다. 통과한
    /// 뒤에만 blocking thread에서 저장 폴더를 만들거나 probe 파일을 쓰고
    /// 지운다. 거부한 값이나 저장에 실패한 값은 이전 설정과 작업 배정을 바꾸지
    /// 않는다.
    ///
    /// 저장에 성공하면 새 한도를 현재 대기열과 앱 전체 요청 자리에 바로
    /// 적용한다. 작업 수 한도가 늘어 빈 슬롯이 생기면 대기열 순서대로 기다리던
    /// 작업을 시작하고, 앱 전체 요청 수 한도가 늘면 자리를 기다리던 요청이 바로
    /// 나간다. 작업마다 동시에 받는 **Slide** 수 한도도 받고 있는 작업에 바로
    /// 적용해, 늘리면 다른 **Slide**가 끝나기를 기다리지 않고 새 **Slide**를
    /// 시작하고 내리면 진행 중인 **Slide**가 끝나면서 새 한도로 줄어든다.
    /// 한도를 낮춰도 실행 중인 작업과 이미 보낸 요청을 멈추거나 끊지 않고,
    /// 끝나면서 새 한도로 줄어든다. 저장 요청이 겹쳐도 마지막에 저장된 값이
    /// 적용된다. 이 호출은 설정 저장 결과만 돌려주며 시작한 작업의 진행을
    /// 기다리지 않는다. 시작한 worker의 런타임 계약은 [`DownloaderEngine`] 문서를
    /// 따르라.
    pub async fn update_settings(&self, settings: Settings) -> Result<Settings, EngineError> {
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
                let (settings, started) = inner.update_settings_blocking(settings)?;
                inner.spawn_attempts(started);
                Ok(settings)
            })
            .await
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

    /// 이 엔진을 연 뒤 실제로 `Completed`가 적용된 완료 횟수를 돌려준다.
    pub fn completed_count(&self) -> u64 {
        self.inner
            .state
            .lock()
            .expect("engine state mutex poisoned")
            .completed_count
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
        self.inner.cancel_language_requests();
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
        // 부모 worker가 사라지며 버린 `JoinSet`의 자식 태스크가 아직 실행
        // 중이면 그 안에서 새 파일·DB 작업이 시작될 수 있다. 자식이 모두
        // 사라진 뒤에만 아래의 작업 추적기를 기다려야 마지막 작업을 빠뜨리지
        // 않는다.
        self.inner.slide_tasks.wait_idle().await;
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

    fn update_settings_blocking(
        &self,
        settings: Settings,
    ) -> Result<(Settings, Vec<StartedAttempt>), EngineError> {
        crate::settings::validate_output_settings(&settings)?;
        crate::settings::validate_concurrency_settings(&settings)?;
        crate::settings::validate_listing_batch_pages(&settings)?;
        crate::proxy::validate_proxy_settings(&settings.proxy)?;
        crate::settings::validate_download_root(&settings.download_root)?;
        // 경로 적용은 저장·감시와 같은 잠금으로 직렬화한다. 준비(클라이언트
        // 생성)를 DB 저장 전에 끝내 실패한 설정이 저장되지 않게 한다.
        let mut control = self
            .proxy_control
            .lock()
            .expect("proxy control mutex poisoned");
        let system = if settings.proxy.mode == ProxyMode::System {
            match (self.system_proxy_reader)() {
                Ok(system) => system,
                Err(error) if control.proxy.mode != ProxyMode::System => {
                    return Err(EngineError::new(
                        ErrorCode::InternalError,
                        format!(
                            "Could not read Windows proxy settings while switching to the system proxy mode: {error}"
                        ),
                    ));
                }
                Err(error) => {
                    eprintln!(
                        "HentaiPaw Downloader: could not read Windows proxy settings; keeping the last route: {error}"
                    );
                    control.system.clone()
                }
            }
        } else {
            control.system.clone()
        };
        self.transport
            .prepare_proxy_route(&settings.proxy, &system)?;
        let mut connection = self.db.lock();
        storage::save_settings(&connection, self.db.path(), &settings)?;
        let claimed = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            state.settings = settings.clone();
            if self.shutdown_requested.load(Ordering::SeqCst)
                || self.shutting_down.load(Ordering::SeqCst)
            {
                Vec::new()
            } else {
                let max_active_jobs = state.settings.max_concurrent_jobs;
                self::queue::plan_claims(&state, &[], max_active_jobs)
            }
        };
        let started = self.persist_and_apply_claims(&mut connection, &claimed);
        drop(connection);
        let switched = self.transport.apply_proxy_route();
        control.proxy = settings.proxy.clone();
        control.system = system;
        control.revision += 1;
        if let Some(route_generation) = switched {
            self.on_network_switched(route_generation);
        }
        self.transport.set_request_limits(
            settings.max_concurrent_requests,
            settings.max_concurrent_slides_per_job,
        );
        self.slide_limit_tx
            .send_replace(settings.max_concurrent_slides_per_job);
        Ok((settings, started))
    }

    fn refresh_system_proxy(&self) {
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return;
        }
        loop {
            let revision = {
                let control = self
                    .proxy_control
                    .lock()
                    .expect("proxy control mutex poisoned");
                if control.proxy.mode != ProxyMode::System {
                    return;
                }
                control.revision
            };
            let system = match (self.system_proxy_reader)() {
                Ok(system) => system,
                Err(error) => {
                    eprintln!(
                        "HentaiPaw Downloader: could not read Windows proxy settings; keeping the last route: {error}"
                    );
                    return;
                }
            };
            let mut control = self
                .proxy_control
                .lock()
                .expect("proxy control mutex poisoned");
            if self.shutdown_requested.load(Ordering::SeqCst)
                || self.shutting_down.load(Ordering::SeqCst)
            {
                return;
            }
            if control.revision != revision {
                if control.proxy.mode != ProxyMode::System {
                    return;
                }
                // 읽는 사이 저장이 들어왔다. 새 저장 설정으로 다시 판단한다.
                continue;
            }
            if control.system == system {
                return;
            }
            if let Err(error) = self.transport.prepare_proxy_route(&control.proxy, &system) {
                eprintln!("HentaiPaw Downloader: could not apply Windows proxy settings: {error}");
                return;
            }
            let switched = self.transport.apply_proxy_route();
            control.system = system;
            control.revision += 1;
            if let Some(route_generation) = switched {
                self.on_network_switched(route_generation);
            }
            return;
        }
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

    fn job_settings(&self, job_id: &str) -> Option<JobSettings> {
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
        self.cancel_language_requests();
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

async fn watch_system_proxy(inner: Arc<Inner>) {
    let mut interval = tokio::time::interval(SYSTEM_PROXY_POLL_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // 첫 tick은 즉시 돌아오므로 초기 적용 뒤에는 한 주기 기다린다.
    interval.tick().await;
    loop {
        interval.tick().await;
        if inner.shutdown_requested.load(Ordering::SeqCst)
            || inner.shutting_down.load(Ordering::SeqCst)
        {
            return;
        }
        // 감시의 읽기와 경로 적용은 DB 저장과 같은 잠금을 기다릴 수 있으므로
        // Tokio 작업 스레드가 아니라 blocking 풀에서 실행한다.
        let refresh = Arc::clone(&inner);
        let _ = tokio::task::spawn_blocking(move || refresh.refresh_system_proxy()).await;
    }
}

struct StartupState {
    jobs: Vec<DownloadJob>,
    job_settings: HashMap<String, JobSettings>,
    settings: Settings,
    paused_by_all: HashSet<String>,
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
        max_concurrent_jobs: crate::settings::DEFAULT_MAX_CONCURRENT_JOBS,
        max_concurrent_slides_per_job: crate::settings::DEFAULT_MAX_CONCURRENT_SLIDES_PER_JOB,
        max_concurrent_requests: crate::settings::DEFAULT_MAX_CONCURRENT_REQUESTS,
        listing_batch_pages: crate::settings::DEFAULT_LISTING_BATCH_PAGES,
        proxy: Default::default(),
    });
    recover_unfinished_replacements_at_startup(&connection, database_path)?;
    let loaded = storage::load_and_recover_jobs(&mut connection, database_path)?;
    let mut jobs = Vec::with_capacity(loaded.len());
    let mut job_settings = HashMap::with_capacity(loaded.len());
    let mut paused_by_all = HashSet::new();
    for LoadedJob {
        job,
        settings: captured,
        backups: _,
        final_folder: _,
        paused_by_all: job_paused_by_all,
    } in loaded
    {
        if job_paused_by_all && job.status == JobStatus::Paused {
            paused_by_all.insert(job.id.clone());
        }
        job_settings.insert(job.id.clone(), captured);
        jobs.push(job);
    }
    Ok(StartupState {
        jobs,
        job_settings,
        settings,
        paused_by_all,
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

/// 이 시도가 취소되거나 형제 **Slide**의 실패로 중단되면 기다리던 `future`를
/// 버리고 [`JobError::Stopped`]로 끝난다.
async fn wait_unless_cancelled<F, T>(attempt: &Attempt, future: F) -> Result<T, JobError>
where
    F: std::future::Future<Output = T>,
{
    tokio::select! {
        biased;
        _ = attempt.stopped() => Err(JobError::Stopped),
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
mod tests;
