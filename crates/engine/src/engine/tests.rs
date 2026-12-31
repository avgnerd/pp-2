use std::time::Duration;

use async_trait::async_trait;

use crate::error::TransportError;
use crate::model::ArticleMetadata;
use crate::request_slots::FirstRequestOrder;
use crate::storage::EndingOutcome;
use crate::transport::{SiteRequest, SiteResponse};

use super::rollback::settle_backup_ancestors;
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
        max_concurrent_jobs: 2,
        max_concurrent_slides_per_job: 4,
        max_concurrent_requests: 8,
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
    let (slide_limit_tx, _slide_limit_rx) = watch::channel(settings.max_concurrent_slides_per_job);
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
            first_requests: FirstRequestOrder::new(),
        }),
        snapshot_tx,
        updates_tx,
        hold_tx,
        slide_limit_tx,
        hold_present_tx,
        tasks: Mutex::new(Vec::new()),
        listing_requests: Mutex::new(ListingRequests::default()),
        lifecycle: Arc::new(tokio::sync::RwLock::new(())),
        db_ops: ActiveDbOps::new(),
        file_ops,
        slide_tasks: ActiveDbOps::new(),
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
    let config = EngineConfig::new(site_url, temp.path().join("downloads")).expect("engine config");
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
        &crate::model::JobSettings {
            download_root: settings.download_root.clone(),
            metadata_sidecars: settings.metadata_sidecars,
            output_template: settings.output_template.clone(),
            output_mode: settings.output_mode,
        },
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
