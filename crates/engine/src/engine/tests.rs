use std::time::Duration;

use async_trait::async_trait;

use crate::error::TransportError;
use crate::model::{ArticleMetadata, QueueHold};
use crate::request_slots::{FirstRequestGuard, FirstRequestOrder, FirstRequestTicket};
use crate::storage::EndingOutcome;
use crate::transport::tests::{
    scripted_tls_transport, start_scripted_tls_server_failing_connections, ScriptedTlsServer,
};
use crate::transport::{
    FetchOutcome, RateLimitWaiter, ResourceKind, RetryPolicy, SiteRequest, SiteResponse,
};

use super::requests::fetch_with_clearance;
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

/// 앞 요청의 보류 뒤 재시도를 시험자가 붙잡아 둘 수 있는 시험용 전송.
///
/// 첫 연결 시도는 실제 전송으로 보내 연결 예산을 소진시키고, 보류가 풀린 뒤
/// 다시 들어온 앞 요청은 시험자가 놓을 때까지 실제 전송으로 넘기지 않는다.
/// 연결 확인은 경로를 `/probe`로 바꿔 일반 요청의 서버 도착과 구분한다.
struct GatedFrontRetryTransport {
    inner: Arc<dyn SiteTransport>,
    front_path: &'static str,
    front_fetches: AtomicUsize,
    retries_entered: watch::Sender<usize>,
    release_retry: tokio::sync::Notify,
    proxy_block_first: bool,
}

impl GatedFrontRetryTransport {
    async fn gate_if_needed(&self, request: &SiteRequest) -> Option<FetchOutcome> {
        if request.url.path() != self.front_path {
            return None;
        }
        let call = self.front_fetches.fetch_add(1, Ordering::SeqCst);
        if call == 0 {
            if self.proxy_block_first {
                return Some(FetchOutcome {
                    generation: self.inner.generation_status().route_start_generation,
                    result: Err(TransportError::ProxyBlocked),
                });
            }
            return None;
        }
        self.retries_entered.send_replace(call);
        self.release_retry.notified().await;
        None
    }

    fn release_retry(&self) {
        self.release_retry.notify_one();
    }
}

#[async_trait]
impl SiteTransport for GatedFrontRetryTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        if let Some(outcome) = self.gate_if_needed(&request).await {
            return outcome;
        }
        self.inner.fetch(request).await
    }

    async fn fetch_with_progress(
        &self,
        request: SiteRequest,
        on_body_bytes: &(dyn Fn(u64) + Send + Sync),
    ) -> FetchOutcome {
        if let Some(outcome) = self.gate_if_needed(&request).await {
            return outcome;
        }
        self.inner.fetch_with_progress(request, on_body_bytes).await
    }

    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration> {
        self.inner.response_retry_delay(retry_index, error)
    }

    fn session_generation(&self) -> u64 {
        self.inner.session_generation()
    }

    fn generation_status(&self) -> crate::transport::TransportGeneration {
        self.inner.generation_status()
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.inner.session_changes()
    }

    fn connection_probe_interval(&self) -> Duration {
        self.inner.connection_probe_interval()
    }

    fn register_rate_limit_waiter(&self, waiter: &RateLimitWaiter, request: u64, url: &Url) {
        self.inner.register_rate_limit_waiter(waiter, request, url);
    }

    fn unregister_rate_limit_waiter(&self, waiter: &RateLimitWaiter, request: u64) {
        self.inner.unregister_rate_limit_waiter(waiter, request);
    }

    async fn probe(&self, mut request: SiteRequest) -> bool {
        request.url.set_path("/probe");
        self.inner.probe(request).await
    }

    fn prepare_proxy_route(
        &self,
        settings: &crate::proxy::ProxySettings,
        system: &crate::proxy::SystemProxySettings,
    ) -> Result<(), EngineError> {
        self.inner.prepare_proxy_route(settings, system)
    }

    fn apply_proxy_route(&self) -> Option<u64> {
        self.inner.apply_proxy_route()
    }
}

struct OrderedRequestHarness {
    server: ScriptedTlsServer,
    gated: Arc<GatedFrontRetryTransport>,
    inner: Arc<Inner>,
    origin: Url,
    front_attempt: Arc<Attempt>,
    _front_finished: watch::Receiver<()>,
    follower_attempt: Arc<Attempt>,
    _follower_finished: watch::Receiver<()>,
    _temp: tempfile::TempDir,
}

impl OrderedRequestHarness {
    async fn start(fail_connections: &[usize]) -> Self {
        Self::start_with_proxy_block(fail_connections, false).await
    }

    async fn start_proxy_blocked() -> Self {
        Self::start_with_proxy_block(&[], true).await
    }

    async fn start_with_proxy_block(fail_connections: &[usize], proxy_block_first: bool) -> Self {
        let server = start_scripted_tls_server_failing_connections(
            fail_connections,
            Duration::from_millis(170),
            Duration::ZERO,
            Duration::from_millis(20),
        )
        .await;
        let mut retry = RetryPolicy::new(
            Duration::from_millis(120),
            Duration::from_millis(15),
            Duration::from_millis(500),
        );
        retry.connection_probe_interval = Duration::from_millis(15);
        let real_transport: Arc<dyn SiteTransport> =
            Arc::new(scripted_tls_transport(&server, retry));
        let (retries_entered, _) = watch::channel(0);
        let gated = Arc::new(GatedFrontRetryTransport {
            inner: real_transport,
            front_path: "/front",
            front_fetches: AtomicUsize::new(0),
            retries_entered,
            release_retry: tokio::sync::Notify::new(),
            proxy_block_first,
        });
        let origin =
            Url::parse(&format!("https://127.0.0.1:{}/", server.port)).expect("valid TLS origin");
        let (front_attempt, front_finished) = Attempt::new("front-job", false);
        let (follower_attempt, follower_finished) = Attempt::new("follow-job", false);
        let mut running = HashMap::new();
        running.insert("front-job".to_string(), Arc::clone(&front_attempt));
        running.insert("follow-job".to_string(), Arc::clone(&follower_attempt));
        let (inner, temp) = test_inner_with_transport(gated.clone(), origin.clone(), running).await;
        Self {
            server,
            gated,
            inner,
            origin,
            front_attempt,
            _front_finished: front_finished,
            follower_attempt,
            _follower_finished: follower_finished,
            _temp: temp,
        }
    }

    fn request(&self, kind: ResourceKind, path: &str) -> SiteRequest {
        let url = self.origin.join(path).expect("valid local request URL");
        match kind {
            ResourceKind::Document => SiteRequest::document(url),
            ResourceKind::Slide => SiteRequest::slide(url),
        }
    }

    fn spawn_front(
        &self,
        kind: ResourceKind,
        ticket: Arc<FirstRequestTicket>,
    ) -> tokio::task::JoinHandle<Result<SiteResponse, JobError>> {
        let inner = Arc::clone(&self.inner);
        let attempt = Arc::clone(&self.front_attempt);
        let guard = FirstRequestGuard::new(Arc::clone(&ticket));
        let request = self.request(kind, "/front");
        tokio::spawn(async move {
            let _guard = guard;
            fetch_with_clearance(
                &inner,
                request,
                "front",
                None,
                &attempt,
                RateLimitWaiter::Job("front-job".to_string()),
                Some(ticket),
            )
            .await
        })
    }

    fn spawn_follower(
        &self,
        kind: ResourceKind,
        ticket: Arc<FirstRequestTicket>,
    ) -> tokio::task::JoinHandle<Result<SiteResponse, JobError>> {
        let inner = Arc::clone(&self.inner);
        let attempt = Arc::clone(&self.follower_attempt);
        let guard = FirstRequestGuard::new(Arc::clone(&ticket));
        let request = self.request(kind, "/follow");
        tokio::spawn(async move {
            let _guard = guard;
            fetch_with_clearance(
                &inner,
                request,
                "follow",
                None,
                &attempt,
                RateLimitWaiter::Job("follow-job".to_string()),
                Some(ticket),
            )
            .await
        })
    }

    fn non_probe_arrivals(&self) -> Vec<String> {
        self.server
            .arrivals()
            .into_iter()
            .map(|(path, _)| path)
            .filter(|path| path != "/probe")
            .collect()
    }

    fn probe_arrivals(&self) -> usize {
        self.server
            .arrivals()
            .into_iter()
            .filter(|(path, _)| path == "/probe")
            .count()
    }
}

async fn wait_for_network_hold(inner: &Arc<Inner>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let held = inner
                .state
                .lock()
                .expect("engine state mutex poisoned")
                .hold
                .is_some_and(|hold| hold.kind == QueueHold::NetworkBlocked);
            if held {
                return;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("the front request must enter a Network blocked hold");
}

async fn wait_for_front_retry(entered: &mut watch::Receiver<usize>, expected: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if *entered.borrow_and_update() >= expected {
                return;
            }
            entered
                .changed()
                .await
                .expect("the gated transport stays alive");
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for front retry {expected}"));
}

fn successful_response(result: Result<SiteResponse, JobError>, label: &str) -> SiteResponse {
    match result {
        Ok(response) => response,
        Err(_) => panic!("{label} must succeed"),
    }
}

/// 계약 8·10: 연결 예산 소진 보류가 여러 번 되풀이돼도 앞 요청이 차례를
/// 쥐고, 보류가 풀릴 때마다 뒤 요청은 앞 요청이 연결을 붙잡고 있는 동안
/// 서버에 도착하지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_network_blocked_holds_keep_the_front_first_request_turn() {
    for kind in [ResourceKind::Document, ResourceKind::Slide] {
        let harness = OrderedRequestHarness::start(&[1, 3]).await;
        let mut entered = harness.gated.retries_entered.subscribe();
        let order = FirstRequestOrder::new();
        let front_ticket = order.register();
        let follower_ticket = order.register();
        let front = harness.spawn_front(kind, Arc::clone(&front_ticket));
        wait_for_network_hold(&harness.inner).await;
        let follower = harness.spawn_follower(kind, Arc::clone(&follower_ticket));

        for round in 1..=2 {
            wait_for_front_retry(&mut entered, round).await;
            // 고치기 전에는 뒤 요청이 실패한 연결(170ms) 뒤 확인(15+20ms)과
            // 재연결(20ms)을 거쳐 약 225ms 안에 도착하므로, 그보다 넉넉한
            // 350ms 동안 지켜본다.
            tokio::time::sleep(Duration::from_millis(350)).await;
            let arrived = harness.non_probe_arrivals();
            assert!(
                arrived.is_empty(),
                "the follower {kind:?} request must not reach the server during hold round {round} while the front request still holds its turn: {arrived:?}"
            );
            harness.gated.release_retry();
        }

        let (front_result, follower_result) = tokio::time::timeout(Duration::from_secs(5), async {
            (
                front.await.expect("join front request"),
                follower.await.expect("join follower request"),
            )
        })
        .await
        .expect("both ordered requests must finish after the repeated holds clear");
        assert_eq!(
            successful_response(front_result, "the front request").bytes,
            b"cleared"
        );
        assert_eq!(
            successful_response(follower_result, "the follower request").bytes,
            b"cleared"
        );
        assert_eq!(
            harness.probe_arrivals(),
            2,
            "each of the two holds must be cleared by one connection check"
        );
        assert_eq!(
            harness.non_probe_arrivals(),
            vec!["/front", "/follow"],
            "the front {kind:?} request must reach the server before the follower after repeated holds"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn proxy_blocked_front_request_keeps_its_turn_until_the_retry_is_sent() {
    for kind in [ResourceKind::Document, ResourceKind::Slide] {
        let harness = OrderedRequestHarness::start_proxy_blocked().await;
        let mut entered = harness.gated.retries_entered.subscribe();
        let order = FirstRequestOrder::new();
        let front_ticket = order.register();
        let follower_ticket = order.register();
        let front = harness.spawn_front(kind, Arc::clone(&front_ticket));
        wait_for_network_hold(&harness.inner).await;
        let follower = harness.spawn_follower(kind, Arc::clone(&follower_ticket));
        wait_for_front_retry(&mut entered, 1).await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        let arrived = harness.non_probe_arrivals();
        assert!(
            arrived.is_empty(),
            "the follower {kind:?} must not reach the server while the proxy-blocked front request still holds its turn: {arrived:?}"
        );
        harness.gated.release_retry();
        let (front_result, follower_result) = tokio::time::timeout(Duration::from_secs(5), async {
            (
                front.await.expect("join front request"),
                follower.await.expect("join follower request"),
            )
        })
        .await
        .expect("both ordered requests must finish");
        assert_eq!(
            successful_response(front_result, "the front request").bytes,
            b"cleared"
        );
        assert_eq!(
            successful_response(follower_result, "the follower request").bytes,
            b"cleared"
        );
        assert_eq!(
            harness.non_probe_arrivals(),
            vec!["/front", "/follow"],
            "the proxy-blocked front {kind:?} request must reach the server before the follower"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stopped_proxy_blocked_front_request_releases_its_turn_for_the_follower() {
    for abandon in [false, true] {
        let harness = OrderedRequestHarness::start_proxy_blocked().await;
        let order = FirstRequestOrder::new();
        let front_ticket = order.register();
        let follower_ticket = order.register();
        let front = harness.spawn_front(ResourceKind::Slide, Arc::clone(&front_ticket));
        wait_for_network_hold(&harness.inner).await;
        let follower = harness.spawn_follower(ResourceKind::Slide, Arc::clone(&follower_ticket));
        if abandon {
            front.abort();
            match front.await {
                Err(join_error) => assert!(join_error.is_cancelled()),
                Ok(_) => panic!("the aborted front request must be cancelled"),
            }
        } else {
            harness.front_attempt.cancel();
            let stopped = tokio::time::timeout(Duration::from_secs(2), front)
                .await
                .expect("cancelling the front request during the hold is immediate")
                .expect("join front request");
            assert!(matches!(stopped, Err(JobError::Stopped)));
        }
        let follower_result = tokio::time::timeout(Duration::from_secs(5), follower)
            .await
            .expect("the follower must not stay blocked after the front request stops")
            .expect("join follower request");
        assert_eq!(
            successful_response(follower_result, "the follower request").bytes,
            b"cleared"
        );
        assert_eq!(
            harness.non_probe_arrivals(),
            vec!["/follow"],
            "the stopped proxy-blocked front request must not reach the server"
        );
    }
}

/// 계약 13: 앞 첫 요청이 Network blocked 보류 중에 일시정지·취소되거나
/// 태스크가 폐기되면 차례를 놓아 뒤 요청이 이어서 나간다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_front_first_request_stopped_during_a_network_hold_lets_the_follower_send() {
    for abandon in [false, true] {
        let harness = OrderedRequestHarness::start(&[1]).await;
        let order = FirstRequestOrder::new();
        let front_ticket = order.register();
        let follower_ticket = order.register();
        let front = harness.spawn_front(ResourceKind::Slide, Arc::clone(&front_ticket));
        wait_for_network_hold(&harness.inner).await;
        let follower = harness.spawn_follower(ResourceKind::Slide, Arc::clone(&follower_ticket));

        if abandon {
            front.abort();
            match front.await {
                Err(join_error) => assert!(join_error.is_cancelled()),
                Ok(_) => panic!("the aborted front request must be cancelled"),
            }
        } else {
            harness.front_attempt.cancel();
            let stopped = tokio::time::timeout(Duration::from_secs(2), front)
                .await
                .expect("cancelling the front request during the hold is immediate")
                .expect("join front request");
            assert!(
                matches!(stopped, Err(JobError::Stopped)),
                "the cancelled front request must stop without sending"
            );
        }

        let follower_result = tokio::time::timeout(Duration::from_secs(5), follower)
            .await
            .expect("the follower must not stay blocked after the front request stops")
            .expect("join follower request");
        assert_eq!(
            successful_response(follower_result, "the follower request").bytes,
            b"cleared"
        );
        assert_eq!(
            harness.non_probe_arrivals(),
            vec!["/follow"],
            "the stopped front request must not reach the server and the follower must continue"
        );
    }
}

struct UnusedClearance;

#[async_trait]
impl ClearanceProvider for UnusedClearance {
    async fn challenge_received(
        self: Arc<Self>,
        _challenged_url: Url,
        _rejected: bool,
        _route_generation: u64,
    ) {
    }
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
    test_inner_with_transport(
        Arc::new(UnusedTransport),
        Url::parse("http://127.0.0.1:1").expect("parse test site URL"),
        running,
    )
    .await
}

async fn test_inner_with_transport(
    transport: Arc<dyn SiteTransport>,
    site_base_url: Url,
    running: HashMap<String, Arc<Attempt>>,
) -> (Arc<Inner>, tempfile::TempDir) {
    let temp = tempfile::tempdir().expect("create test temp dir");
    let download_root = temp.path().join("downloads");
    let data_root = temp.path().join("data");
    let config =
        EngineConfig::new(site_base_url, download_root.clone()).expect("create test engine config");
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
        listing_batch_pages: 10,
        proxy: Default::default(),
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
        transport,
        clearance: Arc::new(UnusedClearance),
        covers: CoverService::new(
            &cover_root,
            Arc::clone(&file_ops),
            Arc::new(UnusedTransport),
        ),
        proxy_control: Mutex::new(ProxyControl {
            proxy: Default::default(),
            system: Default::default(),
            revision: 0,
        }),
        system_proxy_reader: Arc::new(crate::proxy::read_system_proxy_settings),
        state: Mutex::new(State {
            revision: 0,
            completed_count: 0,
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
            paused_by_all: HashSet::new(),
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
                sent_at: tokio::time::Instant::now(),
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
            .load_listing(listing_url, "completion-race", None)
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
