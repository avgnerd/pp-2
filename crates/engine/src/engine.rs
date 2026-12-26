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
use crate::session::SiteOrigin;
use crate::storage::{self, Database, EndingOutcome, EndingPersistence, LoadedJob};
use crate::transport::{SiteRequest, SiteResponse, SiteTransport};
use crate::viewer::parse_slide_sequence;

const MAX_ACTIVE_JOBS: usize = 2;

/// 대기 중인 작업에 빈 활성 슬롯을 배정하는 유일한 판단 지점이다.
///
/// `jobs`는 대기 순서대로 `(status, article_id)`를 담는다. 활성 작업은
/// [`MAX_ACTIVE_JOBS`]개를 넘을 수 없고, 같은 Article에 이미 활성(또는 이번에
/// 배정하려는) 작업이 있으면 해당 대기 작업은 건너뛴다. 반환된 인덱스는 대기
/// 순서대로 클레임된다.
fn plan_claim_indices(jobs: &[(JobStatus, u64)]) -> Vec<usize> {
    let mut active_articles: HashSet<u64> = HashSet::new();
    let mut active = 0usize;
    for (status, article_id) in jobs {
        if matches!(status, JobStatus::Resolving | JobStatus::Downloading) {
            active += 1;
            active_articles.insert(*article_id);
        }
    }
    let mut claimed = Vec::new();
    for (index, (status, article_id)) in jobs.iter().enumerate() {
        if active >= MAX_ACTIVE_JOBS {
            break;
        }
        if *status == JobStatus::Queued && !active_articles.contains(article_id) {
            active += 1;
            active_articles.insert(*article_id);
            claimed.push(index);
        }
    }
    claimed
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
    /// Download root captured when each job was created. This is deliberately
    /// not part of `DownloadJob`'s UI contract.
    job_roots: HashMap<String, PathBuf>,
    settings: Settings,
}

struct SubmissionPlan {
    listings: Vec<Listing>,
    duplicates: Vec<DuplicateArticle>,
    new_specs: Vec<storage::NewJobSpec>,
    claimed_existing: Vec<DownloadJob>,
    download_root: PathBuf,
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
                job_roots,
                settings,
            }),
            snapshot_tx,
            tasks: Mutex::new(Vec::new()),
            lifecycle: Arc::new(tokio::sync::RwLock::new(())),
            db_ops: ActiveDbOps::new(),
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

    /// Validate and save Settings.
    ///
    /// Validation happens on a blocking thread and really uses the folder:
    /// a missing folder is created, then a small probe file is written,
    /// synced and removed. A rejected value leaves the previous setting
    /// untouched; a database failure leaves both the persisted and active
    /// setting untouched.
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
                let (result, claimed_ids) =
                    inner.add_submission_blocking(intake.listings, occurrences)?;
                // Drop은 lifecycle write를 기다리지 않고 shutdown 상태를 먼저
                // 세팅한다. 그래서 spawn_job이 false를 돌려줄 수 있으며, 이때
                // 커밋된 작업은 다음 open의 복구가 이어받는다.
                for job_id in claimed_ids {
                    if !inner.spawn_job(job_id) {
                        break;
                    }
                }
                Ok(result)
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
    ) -> Result<(SubmissionResult, Vec<String>), EngineError> {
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
            let mut candidates: Vec<(JobStatus, u64)> = state
                .jobs
                .iter()
                .map(|job| (job.status, job.article_id))
                .collect();
            candidates.extend(
                new_articles
                    .iter()
                    .map(|(article_id, _)| (JobStatus::Queued, *article_id)),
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
                download_root: state.settings.download_root.clone(),
            }
        };

        let created = storage::persist_submission_jobs(
            &mut connection,
            self.db.path(),
            &plan.download_root,
            &plan.claimed_existing,
            &plan.new_specs,
        )?;

        // 트랜잭션이 커밋되었다. SQLite를 기다리는 동안 들어온 진행률 갱신을
        // 보존하도록 현재 항목에 작업 id별로 적용하고 스냅샷을 정확히 한 번
        // 발행한다.
        let snapshot = {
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
                    .job_roots
                    .insert(job.id.clone(), plan.download_root.clone());
            }
            state.jobs.extend(created.iter().cloned());
            self.publish_snapshot_locked(&mut state)
        };

        let added = created
            .iter()
            .map(|job| AddedJob {
                job_id: job.id.clone(),
                article_id: job.article_id,
            })
            .collect();
        let mut claimed_ids = plan
            .claimed_existing
            .iter()
            .map(|job| job.id.clone())
            .collect::<Vec<_>>();
        claimed_ids.extend(
            created
                .iter()
                .filter(|job| job.status == JobStatus::Resolving)
                .map(|job| job.id.clone()),
        );
        Ok((
            SubmissionResult {
                snapshot,
                added,
                duplicates: plan.duplicates,
                listings: plan.listings,
            },
            claimed_ids,
        ))
    }

    /// `queued`로 복원된 작업에 빈 활성 슬롯을 최대한 클레임한다.
    ///
    /// `open`이 초기 스냅샷을 발행한 뒤 한 번 예약하는 복구 패스에서 호출한다.
    /// 이 패스는 호출자가 `snapshot()`을 처음 읽기 전에 실행을 마칠 수 있어,
    /// 호출자의 첫 조회가 모두 `queued`인 revision 0이거나 이 패스가 클레임을
    /// 발행한 더 뒤의 스냅샷일 수 있다. 어느 경우에도 활성 슬롯과 Article당
    /// 하나 제한을 지키며 제출 순서대로 최대 두 개만 클레임한다.
    fn claim_recovered_blocking(&self) -> Vec<String> {
        let mut connection = self.db.lock();
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return Vec::new();
        }
        let claimed = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let candidates: Vec<(JobStatus, u64)> = state
                .jobs
                .iter()
                .map(|job| (job.status, job.article_id))
                .collect();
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
        {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            for claimed_job in &claimed {
                if let Some(job) = state.jobs.iter_mut().find(|job| job.id == claimed_job.id) {
                    job.status = JobStatus::Resolving;
                    job.error = None;
                }
            }
            self.publish_locked(&mut state);
        }
        claimed.into_iter().map(|job| job.id).collect()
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

    /// Finish one job and claim whatever waiting jobs can use the freed slot.
    /// The lifecycle read gate makes this whole sequence mutually exclusive
    /// with shutdown; the database-before-state lock order makes it exclusive
    /// with submissions and other job endings.
    async fn finish_job(self: &Arc<Self>, job_id: String, error: Option<EngineError>) {
        let lifecycle = Arc::clone(&self.lifecycle).read_owned().await;
        match self
            .run_db_op(move |inner| {
                let _lifecycle = lifecycle;
                let claimed = inner.finish_job_blocking(job_id, error);
                for job_id in claimed {
                    if inner.shutdown_requested.load(Ordering::SeqCst)
                        || inner.shutting_down.load(Ordering::SeqCst)
                    {
                        break;
                    }
                    if !inner.spawn_job(job_id) {
                        break;
                    }
                }
                Ok(())
            })
            .await
        {
            Ok(()) => {}
            Err(join_failure) => {
                eprintln!(
                    "HentaiPaw Downloader: could not finish a Download Job after its worker stopped: {join_failure}"
                );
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
    fn finish_job_blocking(&self, job_id: String, error: Option<EngineError>) -> Vec<String> {
        let mut connection = self.db.lock();
        let allow_claims = !self.shutdown_requested.load(Ordering::SeqCst)
            && !self.shutting_down.load(Ordering::SeqCst);
        let (requested_ending, claimed) = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let Some(index) = state.jobs.iter().position(|job| job.id == job_id) else {
                return Vec::new();
            };
            if state.jobs[index].status.is_terminal() {
                return Vec::new();
            }
            let mut ending = state.jobs[index].clone();
            match &error {
                Some(failure) => {
                    ending.status = JobStatus::Failed;
                    ending.error = Some(failure.clone());
                }
                None => {
                    let total = ending.progress.total.unwrap_or(ending.progress.completed);
                    ending.status = JobStatus::Completed;
                    ending.progress.completed = total;
                    ending.progress.total = Some(total);
                    ending.error = None;
                }
            }
            let claimed = if allow_claims {
                let mut candidates: Vec<(JobStatus, u64)> = state
                    .jobs
                    .iter()
                    .map(|job| (job.status, job.article_id))
                    .collect();
                candidates[index] = (ending.status, ending.article_id);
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
        {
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
                if final_ending.output_folder.is_some() {
                    current.output_folder = final_ending.output_folder;
                }
            }
            for claimed_job in &claimed {
                if let Some(current) = state.jobs.iter_mut().find(|job| job.id == claimed_job.id) {
                    current.status = JobStatus::Resolving;
                    current.error = None;
                }
            }
            self.publish_locked(&mut state);
        }
        claimed.into_iter().map(|job| job.id).collect()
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
        let handle = tokio::runtime::Handle::current().spawn(run_job(Arc::clone(self), job_id));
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
    job_roots: HashMap<String, PathBuf>,
    settings: Settings,
}

fn load_startup_state(
    database: &Database,
    database_path: &Path,
    fallback_download_root: PathBuf,
) -> Result<StartupState, EngineError> {
    let mut connection = database.lock();
    let saved_download_root = storage::load_download_root(&connection, database_path)?;
    let loaded = storage::load_and_recover_jobs(&mut connection, database_path)?;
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
            for job_id in claimed {
                if inner.shutdown_requested.load(Ordering::SeqCst)
                    || inner.shutting_down.load(Ordering::SeqCst)
                {
                    break;
                }
                if !inner.spawn_job(job_id) {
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

async fn run_job(inner: Arc<Inner>, job_id: String) {
    let error = execute_job(&inner, &job_id).await.err();
    inner.finish_job(job_id, error).await;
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

    // The terminal Completed state and its Completed History record are
    // committed together, with the freed-slot claims, by `finish_job`.
    Ok(())
}

/// 요청 하나를 수행하고, 챌린지를 받으면 설정된 사이트 출처일 때만
/// [`ClearanceProvider`]에 묻는다.
///
/// 챌린지를 받은 URL(리다이렉트 홉이면 그 홉)이 설정된 사이트 출처 밖이면 인증
/// 창으로 풀 수 없으므로 provider를 부르지 않고 바로
/// [`ErrorCode::ChallengeRequired`]로 실패시킨다. 같은 출처의 챌린지에
/// `Renewed`를 받으면 정확히 한 번 다시 시도하며, 그 재시도가 어느 출처에서든
/// 다시 챌린지를 받으면 provider를 다시 부르지 않고 `ChallengeRequired`로 끝낸다.
async fn fetch_with_clearance(
    inner: &Inner,
    request: SiteRequest,
    label: &str,
    slide_index: Option<u32>,
) -> Result<SiteResponse, EngineError> {
    match inner.transport.fetch(request.clone()).await {
        Ok(response) => Ok(response),
        Err(TransportError::ChallengeRequired(challenged_url)) => {
            if !inner.site_origin.matches(&challenged_url) {
                return Err(transport_engine_error(
                    TransportError::ChallengeRequired(challenged_url),
                    label,
                    slide_index,
                ));
            }
            match inner.clearance.provide_clearance(challenged_url).await {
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
            }
        }
        Err(error) => Err(transport_engine_error(error, label, slide_index)),
    }
}

fn transport_engine_error(
    error: TransportError,
    label: &str,
    slide_index: Option<u32>,
) -> EngineError {
    let error = match error {
        TransportError::ChallengeRequired(_) => EngineError::new(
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
