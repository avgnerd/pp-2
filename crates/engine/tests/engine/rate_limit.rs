//! 요청 제한(`429`)의 서버별 대기와 화면 상태(#46)의 엔진 통합 시험.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hentaipaw_engine::{
    ClearanceSession, CoverFormat, DownloaderEngine, EngineSnapshot, EngineUpdate, ErrorCode,
    JobStatus, QueueHold, RetryPolicy, SiteRequest, SiteTransport, TransportError, Url,
};
use time::OffsetDateTime;

use crate::support::{
    article_url, fast_response_retry_policy, publish_article, request_arrivals, request_count,
    save_slide_limit, snapshot_job, submit_one_article, track_snapshots, verified_test_session,
    wait_for_condition, wait_for_hold, wait_for_terminal, EngineHarness, TestResponse, TestSite,
    STALL_TIMEOUT, VALID_PNG,
};

const ARTIST_FIXTURE: &str = include_str!("../../../../fixtures/hentaipaw/listing-artist.html");
/// 일시정지·취소·추가·종료가 61초 이상의 대기와 구분되어 바로 통하는지 보는
/// 단언의 여유 제한. 느린 PC에서도 실제 대기가 끝나기 전에 통과해야 한다.
const IMMEDIATE_TIMEOUT: Duration = Duration::from_secs(10);

fn rate_limit_policy(rate_initial: Duration, response_initial: Duration) -> RetryPolicy {
    RetryPolicy {
        rate_limit_retry_initial_delay: rate_initial,
        response_retry_initial_delay: response_initial,
        ..fast_response_retry_policy()
    }
}

fn job_resume_at(snapshot: &EngineSnapshot, job_id: &str) -> Option<OffsetDateTime> {
    snapshot
        .rate_limit
        .as_ref()?
        .jobs
        .iter()
        .find(|wait| wait.job_id == job_id)
        .map(|wait| wait.resume_at)
}

fn listing_resume_at(snapshot: &EngineSnapshot, request_id: &str) -> Option<OffsetDateTime> {
    snapshot
        .rate_limit
        .as_ref()?
        .listings
        .iter()
        .find(|wait| wait.request_id == request_id)
        .map(|wait| wait.resume_at)
}

async fn wait_for_snapshot<F>(
    engine: &DownloaderEngine,
    label: &str,
    mut predicate: F,
) -> EngineSnapshot
where
    F: FnMut(&EngineSnapshot) -> bool,
{
    let (mut tracker, mut updates) = track_snapshots(engine);
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    loop {
        if predicate(&tracker.snapshot) {
            return tracker.snapshot.clone();
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for {label}; last snapshot: {:?}",
            tracker.snapshot
        );
        let advanced = tokio::time::timeout(remaining, tracker.next(engine, &mut updates))
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
        assert!(
            advanced,
            "engine update channel closed while waiting for {label}"
        );
    }
}

/// `subscribe_updates()`로 실제 발행된 전체 스냅샷과 받은 시각을 발행 순서대로 기록한다.
#[derive(Clone, Debug)]
struct LoggedSnapshot {
    snapshot: EngineSnapshot,
    received_at: OffsetDateTime,
}

struct SnapshotLogState {
    snapshots: Vec<LoggedSnapshot>,
    lagged: bool,
}

struct SnapshotLog {
    state: Arc<Mutex<SnapshotLogState>>,
    task: tokio::task::JoinHandle<()>,
}

impl SnapshotLog {
    fn start(engine: &DownloaderEngine) -> Self {
        let mut updates = engine.subscribe_updates();
        let state = Arc::new(Mutex::new(SnapshotLogState {
            snapshots: Vec::new(),
            lagged: false,
        }));
        let collected = Arc::clone(&state);
        let task =
            tokio::spawn(async move {
                loop {
                    match updates.recv().await {
                        Ok(EngineUpdate::Snapshot(snapshot)) => {
                            let mut state = collected.lock().expect("snapshot log lock");
                            if state.snapshots.last().is_none_or(|previous| {
                                snapshot.revision > previous.snapshot.revision
                            }) {
                                state.snapshots.push(LoggedSnapshot {
                                    snapshot,
                                    received_at: OffsetDateTime::now_utc(),
                                });
                            }
                        }
                        Ok(EngineUpdate::Progress(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            collected.lock().expect("snapshot log lock").lagged = true;
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        Self { state, task }
    }

    fn logged(&self) -> Vec<LoggedSnapshot> {
        let state = self.state.lock().expect("snapshot log lock");
        assert!(
            !state.lagged,
            "스냅샷 기록이 발행된 갱신을 놓쳤다(Lagged). 빈틈을 확인할 수 없으므로 시험을 실패한다."
        );
        state.snapshots.clone()
    }

    async fn wait_for<F>(&self, label: &str, mut predicate: F) -> Vec<LoggedSnapshot>
    where
        F: FnMut(&[LoggedSnapshot]) -> bool,
    {
        let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
        loop {
            let logged = self.logged();
            if predicate(&logged) {
                return logged;
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for {label}; recorded snapshots: {:?}",
                logged
                    .iter()
                    .map(|entry| &entry.snapshot)
                    .collect::<Vec<_>>()
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn wait_until_hold_clears(&self, hold: QueueHold) -> Vec<LoggedSnapshot> {
        self.wait_for(&format!("hold {hold:?} to appear and clear"), |logged| {
            logged.iter().any(|entry| entry.snapshot.hold == Some(hold))
                && logged
                    .iter()
                    .skip_while(|entry| entry.snapshot.hold != Some(hold))
                    .any(|entry| entry.snapshot.hold.is_none())
        })
        .await
    }

    async fn wait_for_last<F>(&self, label: &str, mut predicate: F) -> EngineSnapshot
    where
        F: FnMut(&EngineSnapshot) -> bool,
    {
        let logged = self
            .wait_for(label, |logged| {
                logged
                    .last()
                    .is_some_and(|entry| predicate(&entry.snapshot))
            })
            .await;
        logged
            .last()
            .expect("wait_for returns after recording a snapshot")
            .snapshot
            .clone()
    }
}

impl Drop for SnapshotLog {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn first_snapshot_after_hold(
    snapshots: &[LoggedSnapshot],
    hold: QueueHold,
) -> (usize, &LoggedSnapshot) {
    let hold_index = snapshots
        .iter()
        .position(|logged| logged.snapshot.hold == Some(hold))
        .unwrap_or_else(|| panic!("no snapshot with hold {hold:?}: {snapshots:?}"));
    let offset = snapshots[hold_index + 1..]
        .iter()
        .position(|logged| logged.snapshot.hold.is_none())
        .unwrap_or_else(|| panic!("hold {hold:?} never cleared: {snapshots:?}"));
    let index = hold_index + 1 + offset;
    (index, &snapshots[index])
}

/// 보류가 풀린 첫 스냅샷부터 재개 시각 전까지 발행된 모든 스냅샷에 작업의
/// 대기가 남아 있는지 확인한다. 재개 뒤나 작업을 멈춘 뒤의 스냅샷은 부르는
/// 쪽이 잘라서 넘긴다.
fn assert_job_wait_kept_until(
    snapshots: &[LoggedSnapshot],
    clear_index: usize,
    job_id: &str,
    resume_at: OffsetDateTime,
) {
    for logged in &snapshots[clear_index..] {
        if logged.received_at >= resume_at {
            break;
        }
        let Some(job) = logged.snapshot.jobs.iter().find(|job| job.id == job_id) else {
            continue;
        };
        if !matches!(
            job.status,
            JobStatus::Queued | JobStatus::Resolving | JobStatus::Downloading
        ) {
            continue;
        }
        assert!(
            job_resume_at(&logged.snapshot, job_id).is_some(),
            "재개 시각 {resume_at} 전에 발행된 스냅샷에서 작업 {job_id}의 요청 제한 대기가 빠졌다: {:?}",
            logged.snapshot
        );
    }
}

fn assert_listing_wait_kept_until(
    snapshots: &[LoggedSnapshot],
    clear_index: usize,
    request_id: &str,
    resume_at: OffsetDateTime,
) {
    for logged in &snapshots[clear_index..] {
        if logged.received_at >= resume_at {
            break;
        }
        assert!(
            listing_resume_at(&logged.snapshot, request_id).is_some(),
            "재개 시각 {resume_at} 전에 발행된 스냅샷에서 Listing {request_id}의 요청 제한 대기가 빠졌다: {:?}",
            logged.snapshot
        );
    }
}

struct StallingConnections {
    port: u16,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for StallingConnections {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// TCP 연결은 받아들이지만 TLS 핸드셰이크에 답하지 않는 로컬 서버.
async fn stalling_connections() -> StallingConnections {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stalling listener");
    let port = listener.local_addr().expect("stalling address").port();
    let task = tokio::spawn(async move {
        let mut held = Vec::new();
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            held.push(stream);
        }
    });
    StallingConnections { port, task }
}

#[tokio::test]
async fn server_rate_limit_blocks_every_request_kind_to_that_server_but_not_another_server() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let other = TestSite::start().await;
    other.serve("/other", TestResponse::bytes(b"other-server".to_vec()));

    let article_id = 9_850_001u64;
    publish_article(&site, article_id, 1);
    let article_path = format!("/articles/{article_id}");
    site.serve_sequence(
        &article_path,
        vec![TestResponse::status(429).with_header("retry-after", "3")],
    );
    let listing_path = "/artists/100001";
    site.serve(listing_path, TestResponse::html(ARTIST_FIXTURE));
    site.serve("/blocked-doc", TestResponse::bytes(b"blocked-doc".to_vec()));
    site.serve(
        "/blocked-slide",
        TestResponse::bytes(b"blocked-slide".to_vec()),
    );
    site.serve("/blocked-cover", TestResponse::bytes(VALID_PNG.to_vec()));

    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let waiting = wait_for_snapshot(&harness.engine, "the job's 429 wait", |snapshot| {
        job_resume_at(snapshot, &submitted.id).is_some()
    })
    .await;
    assert_eq!(waiting.hold, None);
    let resume_at = job_resume_at(&waiting, &submitted.id).expect("job wait");

    let other_response = harness
        .transport
        .fetch(SiteRequest::document(
            Url::parse(&other.url("/other")).expect("other URL"),
        ))
        .await;
    assert_eq!(
        other_response
            .result
            .expect("another server is not blocked")
            .bytes,
        b"other-server"
    );

    let engine = harness.engine.clone();
    let listing_url = site.url(listing_path);
    let listing_task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, "listing-rate-wait", None)
            .await
    });
    let waiting_with_listing =
        wait_for_snapshot(&harness.engine, "the listing's 429 wait", |snapshot| {
            listing_resume_at(snapshot, "listing-rate-wait").is_some()
        })
        .await;
    assert_eq!(
        listing_resume_at(&waiting_with_listing, "listing-rate-wait"),
        Some(resume_at)
    );

    let doc_task = {
        let transport = harness.transport.clone();
        let url = Url::parse(&site.url("/blocked-doc")).expect("doc URL");
        tokio::spawn(async move { transport.fetch(SiteRequest::document(url)).await.result })
    };
    let slide_task = {
        let transport = harness.transport.clone();
        let url = Url::parse(&site.url("/blocked-slide")).expect("slide URL");
        tokio::spawn(async move { transport.fetch(SiteRequest::slide(url)).await.result })
    };
    let cover_task = {
        let transport = harness.transport.clone();
        let url = Url::parse(&site.url("/blocked-cover")).expect("cover URL");
        tokio::spawn(async move {
            transport
                .fetch_cover(SiteRequest::slide(url), 1024 * 1024)
                .await
                .result
        })
    };
    tokio::time::sleep(Duration::from_millis(80)).await;
    for path in ["/blocked-doc", "/blocked-slide", listing_path] {
        assert_eq!(
            request_count(&site, path),
            0,
            "{path} must wait for the server's 429 deadline"
        );
    }
    let cover_error = tokio::time::timeout(Duration::from_secs(1), cover_task)
        .await
        .expect("a cover for a rate-limited server must be rejected without waiting")
        .expect("join cover")
        .expect_err("a cover for a rate-limited server must not be sent");
    let mapped = cover_error.into_engine_error("cover");
    assert_eq!(mapped.code, ErrorCode::RateLimited);
    assert_eq!(mapped.status, None);
    let retry_after = mapped
        .retry_after_seconds
        .expect("remaining seconds for the rejected cover");
    assert!(
        (1..=3).contains(&retry_after),
        "remaining seconds must be the rounded-up 3-second wait: {retry_after}"
    );
    let retry_wait = Duration::from_secs(retry_after);
    let rejected_at = Instant::now();
    assert_eq!(
        request_count(&site, "/blocked-cover"),
        0,
        "a cover for a rate-limited server must not be sent"
    );
    assert_eq!(request_count(&site, &article_path), 1);

    let doc = tokio::time::timeout(STALL_TIMEOUT, doc_task)
        .await
        .expect("document finishes after the wait")
        .expect("join document")
        .expect("document response");
    assert_eq!(doc.bytes, b"blocked-doc");
    let slide = tokio::time::timeout(STALL_TIMEOUT, slide_task)
        .await
        .expect("slide finishes after the wait")
        .expect("join slide")
        .expect("slide response");
    assert_eq!(slide.bytes, b"blocked-slide");
    let remaining = retry_wait.saturating_sub(rejected_at.elapsed());
    if !remaining.is_zero() {
        tokio::time::sleep(remaining).await;
    }
    let cover = tokio::time::timeout(
        STALL_TIMEOUT,
        harness.transport.fetch_cover(
            SiteRequest::slide(Url::parse(&site.url("/blocked-cover")).expect("cover URL")),
            1024 * 1024,
        ),
    )
    .await
    .expect("cover finishes after the wait")
    .result
    .expect("cover response");
    assert_eq!(cover.bytes, VALID_PNG);
    let page = tokio::time::timeout(STALL_TIMEOUT, listing_task)
        .await
        .expect("listing finishes after the wait")
        .expect("join listing")
        .expect("listing parses");
    assert!(!page.candidates.is_empty());
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );

    for path in [
        "/blocked-doc",
        "/blocked-slide",
        "/blocked-cover",
        listing_path,
    ] {
        let arrivals = request_arrivals(&site, path);
        assert_eq!(arrivals.len(), 1, "{path}");
        assert!(
            arrivals[0] >= resume_at,
            "{path} arrived before resumeAt: {:?} < {resume_at:?}",
            arrivals[0]
        );
    }
    let article_arrivals = request_arrivals(&site, &article_path);
    assert_eq!(article_arrivals.len(), 2);
    assert!(article_arrivals[1] >= resume_at);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn cover_rate_limit_rejects_unsent_covers_without_changing_snapshot_or_hold_and_delays_jobs()
{
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    for id in [9_851_001u64, 9_851_002, 9_851_003, 9_851_004] {
        publish_article(&site, id, 1);
    }
    for id in [9_851_001u64, 9_851_002, 9_851_003] {
        let submitted = submit_one_article(&harness.engine, &article_url(&site, id)).await;
        let done = wait_for_terminal(&harness.engine, &submitted.id).await;
        assert_eq!(done.status, JobStatus::Completed, "{:?}", done.error);
    }
    let cover_101 = "/covers/9851001.webp";
    let cover_102 = "/covers/9851002.webp";
    let cover_103 = "/covers/9851003.webp";
    site.serve(
        cover_101,
        TestResponse::status(429).with_header("retry-after", "3"),
    );
    site.serve(cover_102, TestResponse::bytes(VALID_PNG.to_vec()));
    let cover_error = harness
        .engine
        .cover_for_article(9_851_001)
        .await
        .expect_err("cover 101 is rate-limited");
    assert_eq!(cover_error.code, ErrorCode::RateLimited);
    assert_eq!(cover_error.status, Some(429));
    assert_eq!(harness.engine.snapshot().hold, None);

    let (mut tracker, mut updates) = track_snapshots(&harness.engine);
    let revision = tracker.snapshot.revision;
    assert_eq!(
        harness.engine.snapshot().revision,
        revision,
        "snapshot() must not raise revision or publish"
    );
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        harness.engine.cover_for_article(9_851_002),
    )
    .await
    .expect("a cover for the rate-limited server must be rejected without waiting")
    .expect_err("cover 102 must not be sent while the server is rate-limited");
    assert_eq!(error.code, ErrorCode::RateLimited);
    assert_eq!(error.status, None);
    let retry_after = error
        .retry_after_seconds
        .expect("remaining seconds for the rejected cover");
    assert!(
        (1..=3).contains(&retry_after),
        "remaining seconds must be the rounded-up 3-second wait: {retry_after}"
    );
    let retry_wait = Duration::from_secs(retry_after);
    let rejected_at = Instant::now();
    assert_eq!(
        request_count(&site, cover_102),
        0,
        "the cover request must not be sent while the server is rate-limited"
    );
    assert!(
        tokio::time::timeout(
            Duration::from_millis(150),
            tracker.next(&harness.engine, &mut updates)
        )
        .await
        .is_err(),
        "a cover-only wait must not publish snapshots as remaining time ticks"
    );
    let current = harness.engine.snapshot();
    assert_eq!(current.revision, revision);
    assert_eq!(current.rate_limit, None);
    assert_eq!(current.hold, None);
    let remaining = retry_wait.saturating_sub(rejected_at.elapsed());
    if !remaining.is_zero() {
        tokio::time::sleep(remaining).await;
    }
    let image = tokio::time::timeout(STALL_TIMEOUT, harness.engine.cover_for_article(9_851_002))
        .await
        .expect("the cover is fetched after the deadline")
        .expect("the unsent cover must not start the one-minute failure delay");
    assert_eq!(image.format, CoverFormat::Png);
    assert_eq!(request_count(&site, cover_102), 1);
    let retried = harness
        .engine
        .cover_for_article(9_851_001)
        .await
        .expect_err("a failed cover is not retried within a minute");
    assert_eq!(retried.code, ErrorCode::NetworkError);
    assert_eq!(request_count(&site, cover_101), 1);

    site.serve(
        cover_103,
        TestResponse::status(429).with_header("retry-after", "1"),
    );
    let cover_error = harness
        .engine
        .cover_for_article(9_851_003)
        .await
        .expect_err("cover 103 is rate-limited");
    assert_eq!(cover_error.code, ErrorCode::RateLimited);
    assert_eq!(cover_error.status, Some(429));
    let delayed = submit_one_article(&harness.engine, &article_url(&site, 9_851_004)).await;
    let waiting = wait_for_snapshot(
        &harness.engine,
        "the job delayed by a cover limit",
        |snapshot| job_resume_at(snapshot, &delayed.id).is_some(),
    )
    .await;
    assert_eq!(waiting.hold, None);
    let delayed_job = snapshot_job(&waiting, &delayed.id);
    assert_eq!(delayed_job.status, JobStatus::Resolving);
    assert!(delayed_job.error.is_none());
    assert_eq!(request_count(&site, "/articles/9851004"), 0);
    let completed = wait_for_terminal(&harness.engine, &delayed.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn zero_retry_after_keeps_response_backoff_and_extreme_value_serializes_safely() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(150)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let zero_id = 9_852_001u64;
    publish_article(&site, zero_id, 1);
    let zero_path = format!("/articles/{zero_id}");
    site.serve_sequence(
        &zero_path,
        vec![TestResponse::status(429).with_header("retry-after", "0")],
    );
    let submitted = submit_one_article(&harness.engine, &article_url(&site, zero_id)).await;
    let done = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(done.status, JobStatus::Completed, "{:?}", done.error);
    let arrivals = request_arrivals(&site, &zero_path);
    assert_eq!(arrivals.len(), 2);
    let gap = arrivals[1] - arrivals[0];
    assert!(
        gap.whole_milliseconds() >= 100,
        "Retry-After: 0 must keep the response retry backoff: {gap:?}"
    );

    let huge_id = 9_852_002u64;
    publish_article(&site, huge_id, 1);
    let huge_path = format!("/articles/{huge_id}");
    site.serve_sequence(
        &huge_path,
        vec![TestResponse::status(429).with_header("retry-after", "315576000000")],
    );
    let huge = submit_one_article(&harness.engine, &article_url(&site, huge_id)).await;
    let waiting = wait_for_snapshot(
        &harness.engine,
        "the extreme Retry-After wait",
        |snapshot| job_resume_at(snapshot, &huge.id).is_some(),
    )
    .await;
    let resume_at = job_resume_at(&waiting, &huge.id).expect("resume time");
    assert!(
        resume_at.year() <= 9999,
        "extreme values must stay within a serializable wait: {resume_at:?}"
    );
    let json = serde_json::to_value(&waiting).expect("snapshot must serialize for IPC");
    assert!(json["rateLimit"]["jobs"][0]["resumeAt"].is_string());
    assert!(serde_json::to_string(&waiting).is_ok());
    let job = snapshot_job(&waiting, &huge.id);
    assert_eq!(job.status, JobStatus::Resolving);
    assert!(job.error.is_none());
    assert_eq!(request_count(&site, &huge_path), 1);
    let cancelled = tokio::time::timeout(IMMEDIATE_TIMEOUT, harness.engine.cancel_job(&huge.id))
        .await
        .expect("cancelling an extreme wait is immediate")
        .expect("cancel accepted");
    assert_eq!(
        snapshot_job(&cancelled, &huge.id).status,
        JobStatus::Cancelled
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn a_late_429_extends_the_server_wait_without_shortening_it() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let first_id = 9_853_001u64;
    let second_id = 9_853_002u64;
    publish_article(&site, first_id, 1);
    publish_article(&site, second_id, 1);
    let first_path = format!("/articles/{first_id}");
    let second_path = format!("/articles/{second_id}");
    site.serve_sequence(
        &first_path,
        vec![TestResponse::status(429).with_header("retry-after", "1")],
    );
    site.serve_sequence(
        &second_path,
        vec![TestResponse::status(429).with_header("retry-after", "2")],
    );
    let first_gate = site.hold_response(&first_path);
    let second_gate = site.hold_response(&second_path);
    let first = submit_one_article(&harness.engine, &article_url(&site, first_id)).await;
    let second = submit_one_article(&harness.engine, &article_url(&site, second_id)).await;
    wait_for_condition("both first requests arrived and are held", || {
        request_count(&site, &first_path) == 1 && request_count(&site, &second_path) == 1
    })
    .await;
    first_gate.release();
    let initial = wait_for_snapshot(&harness.engine, "the first 429 wait", |snapshot| {
        job_resume_at(snapshot, &first.id).is_some()
    })
    .await;
    let initial_resume_at = job_resume_at(&initial, &first.id).expect("first resume time");
    tokio::time::sleep(Duration::from_millis(300)).await;
    // 이미 보낸 두 번째 요청은 그대로 진행해 늦게 429를 받는다.
    second_gate.release();
    let extended = wait_for_snapshot(&harness.engine, "the extended 429 wait", |snapshot| {
        job_resume_at(snapshot, &first.id).is_some_and(|time| time > initial_resume_at)
            && job_resume_at(snapshot, &second.id).is_some()
    })
    .await;
    let first_resume_at = job_resume_at(&extended, &first.id).expect("first extended time");
    let second_resume_at = job_resume_at(&extended, &second.id).expect("second time");
    assert_eq!(first_resume_at, second_resume_at);
    assert!(
        first_resume_at > initial_resume_at + time::Duration::milliseconds(500),
        "the later 429 must extend the shared deadline: {initial_resume_at:?} -> {first_resume_at:?}"
    );
    // 첫 429의 원래 대기 시각(1초)이 지나도 늘어난 대기 전에는 나가지 않는다.
    let remaining = first_resume_at - OffsetDateTime::now_utc() - time::Duration::milliseconds(300);
    if remaining > time::Duration::ZERO {
        let millis = u64::try_from(remaining.whole_milliseconds()).unwrap_or(0);
        tokio::time::sleep(Duration::from_millis(millis)).await;
    }
    assert_eq!(
        request_count(&site, &first_path),
        1,
        "the first job must not retry at the old 1-second deadline"
    );
    assert_eq!(request_count(&site, &second_path), 1);
    let first_done = wait_for_terminal(&harness.engine, &first.id).await;
    let second_done = wait_for_terminal(&harness.engine, &second.id).await;
    assert_eq!(
        first_done.status,
        JobStatus::Completed,
        "{:?}",
        first_done.error
    );
    assert_eq!(
        second_done.status,
        JobStatus::Completed,
        "{:?}",
        second_done.error
    );
    for path in [&first_path, &second_path] {
        let arrivals = request_arrivals(&site, path);
        assert_eq!(arrivals.len(), 2);
        assert!(
            arrivals[1] >= first_resume_at,
            "{path} retried before the extended deadline: {:?} < {first_resume_at:?}",
            arrivals[1]
        );
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn redirect_hop_waits_for_the_target_server_without_using_the_read_timeout() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_millis(150),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    let site = harness.site.clone();
    let target = TestSite::start().await;
    target.serve(
        "/limited",
        TestResponse::status(429).with_header("retry-after", "1"),
    );
    target.serve("/target", TestResponse::bytes(b"redirected".to_vec()));
    let target_url = target.url("/target");
    site.serve(
        "/redirect",
        TestResponse::status(302).with_header("location", &target_url),
    );
    site.serve("/plain", TestResponse::bytes(b"plain".to_vec()));

    let limited = harness
        .transport
        .fetch(SiteRequest::document(
            Url::parse(&target.url("/limited")).expect("limited URL"),
        ))
        .await;
    assert!(matches!(
        limited.result,
        Err(TransportError::RateLimited { .. })
    ));
    let redirect_transport = harness.transport.clone();
    let redirect_url = Url::parse(&site.url("/redirect")).expect("redirect URL");
    let redirect_task = tokio::spawn(async move {
        redirect_transport
            .fetch(SiteRequest::document(redirect_url))
            .await
            .result
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    let plain_started = Instant::now();
    let plain = harness
        .transport
        .fetch(SiteRequest::document(
            Url::parse(&site.url("/plain")).expect("plain URL"),
        ))
        .await;
    assert_eq!(
        plain.result.expect("plain request is not blocked").bytes,
        b"plain"
    );
    assert!(
        plain_started.elapsed() < Duration::from_millis(500),
        "another server must not wait for the redirected target's limit"
    );
    let redirected = tokio::time::timeout(Duration::from_secs(4), redirect_task)
        .await
        .expect("the redirected request finishes after the wait")
        .expect("join redirect")
        .expect("redirect target response");
    assert_eq!(redirected.bytes, b"redirected");
    let limited_at = request_arrivals(&target, "/limited")[0];
    let redirected_at = request_arrivals(&target, "/target")[0];
    let gap = redirected_at - limited_at;
    assert!(
        gap.whole_milliseconds() >= 900,
        "the redirect hop must wait for the target server's 429 deadline: {gap:?}"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn rate_limit_wait_keeps_slide_progress_and_resumes_without_user_action() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_millis(150),
        RetryPolicy {
            budget: Duration::from_millis(200),
            interval: Duration::from_millis(20),
            attempt_timeout: Duration::from_millis(50),
            ..rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10))
        },
    )
    .await;
    harness.use_id_template().await;
    // Slide 1을 검증한 뒤 Slide 2의 429 대기를 보는 시험이라 하나씩 받는다.
    save_slide_limit(&harness.engine, 1).await;
    let site = harness.site.clone();
    let article_id = 9_854_001u64;
    let paths = publish_article(&site, article_id, 2);
    site.serve_sequence(
        &paths[1],
        vec![TestResponse::status(429).with_header("retry-after", "1")],
    );
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let waiting = wait_for_snapshot(&harness.engine, "the slide's 429 wait", |snapshot| {
        job_resume_at(snapshot, &submitted.id).is_some()
    })
    .await;
    assert_eq!(waiting.hold, None);
    let job = snapshot_job(&waiting, &submitted.id);
    assert_eq!(job.status, JobStatus::Downloading);
    assert!(job.error.is_none());
    assert_eq!(job.progress.completed, 1);
    assert_eq!(job.progress.total, Some(2));
    assert_eq!(request_count(&site, &paths[0]), 1);
    assert_eq!(request_count(&site, &paths[1]), 1);
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 2);
    assert_eq!(completed.progress.total, Some(2));
    assert_eq!(request_count(&site, &paths[0]), 1);
    assert_eq!(request_count(&site, &paths[1]), 2);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn four_429s_fail_rate_limited_for_jobs_and_listings_and_last_failure_pauses_other_requests()
{
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(50), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let limited_id = 9_855_101u64;
    let other_id = 9_855_102u64;
    publish_article(&site, limited_id, 1);
    publish_article(&site, other_id, 1);
    let limited_path = format!("/articles/{limited_id}");
    let other_path = format!("/articles/{other_id}");
    site.serve_sequence(
        &limited_path,
        vec![
            TestResponse::status(429),
            TestResponse::status(429),
            TestResponse::status(429),
            TestResponse::status(429).with_header("retry-after", "1"),
        ],
    );
    let limited = submit_one_article(&harness.engine, &article_url(&site, limited_id)).await;
    let failed = wait_for_terminal(&harness.engine, &limited.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::RateLimited);
    assert_eq!(error.status, Some(429));
    assert_eq!(error.retry_after_seconds, Some(1));
    assert_eq!(request_count(&site, &limited_path), 4);
    let arrivals = request_arrivals(&site, &limited_path);
    assert_eq!(arrivals.len(), 4);
    let gap_1 = (arrivals[1] - arrivals[0]).whole_milliseconds();
    let gap_2 = (arrivals[2] - arrivals[1]).whole_milliseconds();
    let gap_3 = (arrivals[3] - arrivals[2]).whole_milliseconds();
    assert!(
        gap_1 >= 35 && gap_2 >= 70 && gap_3 >= 140,
        "Retry-After 없는 429 뒤 간격은 50·100·200ms 기준으로 늘어나야 한다: {gap_1}ms, {gap_2}ms, {gap_3}ms"
    );
    let failed_at = OffsetDateTime::now_utc();

    // 마지막 재시도의 429도 다른 요청을 위해 서버 대기를 시작한다.
    let other = submit_one_article(&harness.engine, &article_url(&site, other_id)).await;
    let waiting = wait_for_snapshot(
        &harness.engine,
        "the other job's wait after a final 429",
        |snapshot| job_resume_at(snapshot, &other.id).is_some(),
    )
    .await;
    let resume_at = job_resume_at(&waiting, &other.id).expect("other job wait");
    assert_eq!(request_count(&site, &other_path), 0);
    let completed = wait_for_terminal(&harness.engine, &other.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let arrival = request_arrivals(&site, &other_path)[0];
    assert!(
        arrival >= resume_at,
        "the other job must wait for the final 429 deadline: {arrival:?} < {resume_at:?}"
    );
    assert!(
        arrival - failed_at >= time::Duration::milliseconds(500),
        "the final 429 must already have started a server wait when the job fails: {:?}",
        arrival - failed_at
    );
    let listing_path = "/artists/100001";
    site.serve_sequence(listing_path, vec![TestResponse::status(429); 4]);
    let error = harness
        .engine
        .load_listing(&site.url(listing_path), "listing-four-429", None)
        .await
        .expect_err("four 429 responses end the Listing read");
    assert_eq!(error.code, ErrorCode::RateLimited, "listing four 429s");
    assert_eq!(error.status, Some(429), "listing four 429s");
    assert_eq!(request_count(&site, listing_path), 4);
    let listing_arrivals = request_arrivals(&site, listing_path);
    assert_eq!(listing_arrivals.len(), 4);
    let listing_gaps: Vec<i128> = listing_arrivals
        .windows(2)
        .map(|pair| (pair[1] - pair[0]).whole_milliseconds())
        .collect();
    assert!(
        listing_gaps[0] >= 35 && listing_gaps[1] >= 70 && listing_gaps[2] >= 140,
        "Retry-After 없는 Listing 429 뒤 간격도 늘어나야 한다: {listing_gaps:?}"
    );
    assert!(
        harness.engine.snapshot().rate_limit.is_none(),
        "listing four 429s leave no wait behind"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn challenge_with_429_still_starts_the_server_wait_on_direct_and_redirected_hops() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    let site = harness.site.clone();

    let direct = TestSite::start().await;
    let challenged_path = "/challenged-429";
    direct.serve(
        challenged_path,
        TestResponse::status(429)
            .with_header("cf-mitigated", "challenge")
            .with_header("retry-after", "1"),
    );
    direct.serve("/plain", TestResponse::bytes(b"plain".to_vec()));
    let direct_challenged =
        Url::parse(&direct.url(challenged_path)).expect("direct challenged URL");
    let outcome = harness
        .transport
        .fetch(SiteRequest::document(direct_challenged.clone()))
        .await;
    assert_eq!(
        outcome.result,
        Err(TransportError::ChallengeRequired(direct_challenged)),
        "429에 챌린지가 함께 와도 챌린지로 분류한다"
    );
    let started = Instant::now();
    let plain = harness
        .transport
        .fetch(SiteRequest::document(
            Url::parse(&direct.url("/plain")).expect("plain URL"),
        ))
        .await;
    assert_eq!(plain.result.expect("plain response").bytes, b"plain");
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "챌린지가 함께 온 429도 그 서버의 대기를 걸어야 한다: {:?}",
        started.elapsed()
    );

    let target = TestSite::start().await;
    target.serve(
        challenged_path,
        TestResponse::status(429)
            .with_header("cf-mitigated", "challenge")
            .with_header("retry-after", "1"),
    );
    target.serve("/plain", TestResponse::bytes(b"plain".to_vec()));
    let target_challenged =
        Url::parse(&target.url(challenged_path)).expect("redirect challenged URL");
    site.serve(
        "/redirect-to-challenged-429",
        TestResponse::status(302).with_header("location", target_challenged.as_str()),
    );
    let outcome = harness
        .transport
        .fetch(SiteRequest::document(
            Url::parse(&site.url("/redirect-to-challenged-429")).expect("redirect URL"),
        ))
        .await;
    assert_eq!(
        outcome.result,
        Err(TransportError::ChallengeRequired(target_challenged)),
        "리다이렉트 홉의 429+챌린지도 그 홉의 챌린지로 분류한다"
    );
    let started = Instant::now();
    let plain = harness
        .transport
        .fetch(SiteRequest::document(
            Url::parse(&target.url("/plain")).expect("target plain URL"),
        ))
        .await;
    assert_eq!(plain.result.expect("target plain response").bytes, b"plain");
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "리다이렉트 홉의 429+챌린지도 대상 서버의 대기를 걸어야 한다: {:?}",
        started.elapsed()
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn probe_429_clears_network_hold_and_starts_the_server_wait() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        RetryPolicy {
            budget: Duration::from_millis(200),
            interval: Duration::from_millis(20),
            attempt_timeout: Duration::from_millis(50),
            connection_probe_interval: Duration::from_millis(20),
            ..rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10))
        },
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let stalling = stalling_connections().await;
    let article_id = 9_855_201u64;
    publish_article(&site, article_id, 1);
    let article_path = format!("/articles/{article_id}");
    let redirect = format!("https://127.0.0.1:{}/stall", stalling.port);
    site.serve_sequence(
        &article_path,
        vec![
            TestResponse::status(302).with_header("location", &redirect),
            TestResponse::status(429).with_header("retry-after", "1"),
        ],
    );
    let log = SnapshotLog::start(&harness.engine);
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;
    wait_for_condition("the probe receives 429", || {
        request_count(&site, &article_path) >= 2
    })
    .await;
    let _ = log.wait_until_hold_clears(QueueHold::NetworkBlocked).await;
    let waiting = wait_for_snapshot(
        &harness.engine,
        "the job wait after the probe 429",
        |snapshot| job_resume_at(snapshot, &submitted.id).is_some(),
    )
    .await;
    assert_eq!(
        waiting.hold, None,
        "the probe 429 is a connection, so the hold clears"
    );
    let job = snapshot_job(&waiting, &submitted.id);
    assert_eq!(job.status, JobStatus::Resolving);
    assert!(job.error.is_none());
    let resume_at = job_resume_at(&waiting, &submitted.id).expect("waiting job time");
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let arrivals = request_arrivals(&site, &article_path);
    assert_eq!(arrivals.len(), 3, "redirect, probe 429, retry article");
    assert!(
        arrivals[2] >= resume_at,
        "the probe's 429 must delay other requests until the deadline: {:?} < {resume_at:?}",
        arrivals[2]
    );
    assert!(
        arrivals[2] - arrivals[1] >= time::Duration::milliseconds(900),
        "the probe 429 starts the server wait: {:?}",
        arrivals[2] - arrivals[1]
    );
    let logged = log.logged();
    let (clear_index, first_clear) = first_snapshot_after_hold(&logged, QueueHold::NetworkBlocked);
    assert!(
        job_resume_at(&first_clear.snapshot, &submitted.id).is_some(),
        "NetworkBlocked가 풀린 첫 스냅샷에 작업의 요청 제한 대기가 이미 있어야 한다: {:?}",
        first_clear.snapshot
    );
    assert_eq!(
        job_resume_at(&first_clear.snapshot, &submitted.id),
        Some(resume_at)
    );
    assert_job_wait_kept_until(&logged, clear_index, &submitted.id, resume_at);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn network_probe_does_not_reach_a_rate_limited_server_until_the_wait_ends() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        RetryPolicy {
            budget: Duration::from_millis(200),
            interval: Duration::from_millis(20),
            attempt_timeout: Duration::from_millis(50),
            connection_probe_interval: Duration::from_millis(20),
            ..rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10))
        },
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let stalling = stalling_connections().await;
    let limited_id = 9_855_301u64;
    let blocked_id = 9_855_302u64;
    publish_article(&site, limited_id, 1);
    publish_article(&site, blocked_id, 1);
    let limited_path = format!("/articles/{limited_id}");
    let blocked_path = format!("/articles/{blocked_id}");
    site.serve_sequence(
        &limited_path,
        vec![TestResponse::status(429).with_header("retry-after", "2")],
    );
    let redirect = format!("https://127.0.0.1:{}/stall", stalling.port);
    site.serve_sequence(
        &blocked_path,
        vec![TestResponse::status(302).with_header("location", &redirect)],
    );
    let blocked_gate = site.hold_response(&blocked_path);
    let blocked = submit_one_article(&harness.engine, &article_url(&site, blocked_id)).await;
    wait_for_condition("the blocked job's first request is held", || {
        request_count(&site, &blocked_path) == 1
    })
    .await;
    let limited = submit_one_article(&harness.engine, &article_url(&site, limited_id)).await;
    let waiting = wait_for_snapshot(&harness.engine, "the limited job wait", |snapshot| {
        job_resume_at(snapshot, &limited.id).is_some()
    })
    .await;
    let resume_at = job_resume_at(&waiting, &limited.id).expect("limited job time");
    blocked_gate.release();
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;
    let remaining = resume_at - OffsetDateTime::now_utc();
    assert!(
        remaining.whole_milliseconds() > 500,
        "the probe must still be inside the test 429 wait: {remaining:?}"
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(request_count(&site, &limited_path), 1);
    assert_eq!(
        request_count(&site, &blocked_path),
        1,
        "the network probe must not reach the rate-limited site server before the deadline"
    );
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::NetworkBlocked)
    );
    let limited_done = wait_for_terminal(&harness.engine, &limited.id).await;
    let blocked_done = wait_for_terminal(&harness.engine, &blocked.id).await;
    assert_eq!(
        limited_done.status,
        JobStatus::Completed,
        "{:?}",
        limited_done.error
    );
    assert_eq!(
        blocked_done.status,
        JobStatus::Completed,
        "{:?}",
        blocked_done.error
    );
    assert_eq!(harness.engine.snapshot().hold, None);
    for path in [&limited_path, &blocked_path] {
        let arrivals = request_arrivals(&site, path);
        assert!(arrivals.len() >= 2, "{path}: {:?}", arrivals);
        for arrival in &arrivals[1..] {
            assert!(
                *arrival >= resume_at,
                "{path} sent a request before the 429 deadline: {arrival:?} < {resume_at:?}"
            );
        }
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn hold_and_rate_limit_both_clear_before_a_request_even_when_one_starts_during_the_other() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let listed_id = 9_856_001u64;
    let challenged_id = 9_856_002u64;
    publish_article(&site, listed_id, 1);
    publish_article(&site, challenged_id, 1);
    let listed_path = format!("/articles/{listed_id}");
    let challenged_path = format!("/articles/{challenged_id}");
    let listing_path = "/artists/100001";
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.serve(listing_path, TestResponse::html(ARTIST_FIXTURE));
    site.serve_sequence(
        &listed_path,
        vec![TestResponse::status(429).with_header("retry-after", "1")],
    );
    site.serve_sequence(&challenged_path, vec![TestResponse::challenge()]);
    site.serve_sequence(
        listing_path,
        vec![TestResponse::status(429).with_header("retry-after", "2")],
    );
    let prepared =
        verified_test_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let listed_gate = site.hold_response(&listed_path);
    let challenged_gate = site.hold_response(&challenged_path);
    let listing_gate = site.hold_response(listing_path);
    let listed = submit_one_article(&harness.engine, &article_url(&site, listed_id)).await;
    let challenged = submit_one_article(&harness.engine, &article_url(&site, challenged_id)).await;
    let engine = harness.engine.clone();
    let listing_url = site.url(listing_path);
    let listing_task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, "listing-hold-limit", None)
            .await
    });
    wait_for_condition("all three first requests are held", || {
        request_count(&site, &listed_path) == 1
            && request_count(&site, &challenged_path) == 1
            && request_count(&site, listing_path) == 1
    })
    .await;
    challenged_gate.release();
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    listed_gate.release();
    tokio::time::sleep(Duration::from_millis(100)).await;
    listing_gate.release();
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(request_count(&site, &listed_path), 1);
    assert_eq!(request_count(&site, &challenged_path), 1);
    assert_eq!(request_count(&site, listing_path), 1);
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::ClearanceRequired { rejected: false })
    );
    harness
        .transport
        .install_session(prepared)
        .expect("prepared session installs");
    let waiting = wait_for_snapshot(
        &harness.engine,
        "both rate-limit waits after the hold clears",
        |snapshot| {
            job_resume_at(snapshot, &listed.id).is_some()
                && listing_resume_at(snapshot, "listing-hold-limit").is_some()
                && snapshot.hold.is_none()
        },
    )
    .await;
    let listed_resume = job_resume_at(&waiting, &listed.id).expect("listed wait");
    let listing_resume = listing_resume_at(&waiting, "listing-hold-limit").expect("listing wait");
    assert_eq!(listed_resume, listing_resume);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(request_count(&site, &listed_path), 1);
    assert_eq!(request_count(&site, listing_path), 1);
    let page = tokio::time::timeout(Duration::from_secs(4), listing_task)
        .await
        .expect("listing finishes after the wait")
        .expect("join listing")
        .expect("listing parses");
    assert!(!page.candidates.is_empty());
    let listed_done = wait_for_terminal(&harness.engine, &listed.id).await;
    let challenged_done = wait_for_terminal(&harness.engine, &challenged.id).await;
    assert_eq!(
        listed_done.status,
        JobStatus::Completed,
        "{:?}",
        listed_done.error
    );
    assert_eq!(
        challenged_done.status,
        JobStatus::Completed,
        "{:?}",
        challenged_done.error
    );
    let listing_path_owned = listing_path.to_string();
    for path in [&listed_path, &challenged_path, &listing_path_owned] {
        let arrivals = request_arrivals(&site, path);
        assert!(arrivals.len() >= 2, "{path}");
        for arrival in &arrivals[1..] {
            assert!(
                *arrival >= listing_resume,
                "{path} sent before both hold and extended rate wait cleared: {arrival:?} < {listing_resume:?}"
            );
        }
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn pausing_cancelling_adding_url_and_closing_listing_during_rate_limit_wait_are_immediate() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let waiting_id = 9_857_001u64;
    let added_id = 9_857_002u64;
    publish_article(&site, waiting_id, 1);
    publish_article(&site, added_id, 1);
    let waiting_path = format!("/articles/{waiting_id}");
    let added_path = format!("/articles/{added_id}");
    let listing_path = "/artists/100001";
    site.serve(listing_path, TestResponse::html(ARTIST_FIXTURE));
    site.serve_sequence(
        &waiting_path,
        vec![TestResponse::status(429).with_header("retry-after", "61")],
    );
    site.serve_sequence(
        listing_path,
        vec![TestResponse::status(429).with_header("retry-after", "61")],
    );
    let waiting = submit_one_article(&harness.engine, &article_url(&site, waiting_id)).await;
    let initial = wait_for_snapshot(&harness.engine, "the long job wait", |snapshot| {
        job_resume_at(snapshot, &waiting.id).is_some()
    })
    .await;
    assert_eq!(initial.hold, None);

    let (mut tracker, mut updates) = track_snapshots(&harness.engine);
    let revision = tracker.snapshot.revision;
    assert_eq!(harness.engine.snapshot().revision, revision);
    assert!(
        tokio::time::timeout(
            Duration::from_millis(200),
            tracker.next(&harness.engine, &mut updates)
        )
        .await
        .is_err(),
        "remaining time ticking must not publish snapshots"
    );
    assert_eq!(harness.engine.snapshot().revision, revision);
    drop(tracker);
    drop(updates);

    let engine = harness.engine.clone();
    let listing_url = site.url(listing_path);
    let listing_task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, "listing-long", None)
            .await
    });
    let with_listing = wait_for_snapshot(&harness.engine, "the long listing wait", |snapshot| {
        listing_resume_at(snapshot, "listing-long").is_some()
    })
    .await;
    assert!(job_resume_at(&with_listing, &waiting.id).is_some());

    let added = tokio::time::timeout(
        IMMEDIATE_TIMEOUT,
        submit_one_article(&harness.engine, &article_url(&site, added_id)),
    )
    .await
    .expect("adding a new URL during a rate-limit wait is immediate");
    wait_for_snapshot(&harness.engine, "the new job wait", |snapshot| {
        job_resume_at(snapshot, &added.id).is_some()
    })
    .await;
    assert_eq!(request_count(&site, &added_path), 0);

    let paused = tokio::time::timeout(IMMEDIATE_TIMEOUT, harness.engine.pause_job(&waiting.id))
        .await
        .expect("pause during a rate-limit wait is immediate")
        .expect("pause accepted");
    assert_eq!(snapshot_job(&paused, &waiting.id).status, JobStatus::Paused);
    assert!(
        job_resume_at(&paused, &waiting.id).is_none(),
        "the paused job must immediately leave the rate-limit display"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(request_count(&site, &waiting_path), 1);

    let resumed = tokio::time::timeout(IMMEDIATE_TIMEOUT, harness.engine.resume_job(&waiting.id))
        .await
        .expect("resume is immediate")
        .expect("resume accepted");
    assert_eq!(
        snapshot_job(&resumed, &waiting.id).status,
        JobStatus::Resolving
    );
    wait_for_snapshot(&harness.engine, "the resumed job wait", |snapshot| {
        job_resume_at(snapshot, &waiting.id).is_some()
    })
    .await;

    let cancelled = tokio::time::timeout(IMMEDIATE_TIMEOUT, harness.engine.cancel_job(&waiting.id))
        .await
        .expect("cancel during a rate-limit wait is immediate")
        .expect("cancel accepted");
    assert_eq!(
        snapshot_job(&cancelled, &waiting.id).status,
        JobStatus::Cancelled
    );
    assert!(job_resume_at(&cancelled, &waiting.id).is_none());
    assert_eq!(request_count(&site, &waiting_path), 1);
    let cancelled_added = harness
        .engine
        .cancel_job(&added.id)
        .await
        .expect("cancel added job");
    assert_eq!(
        snapshot_job(&cancelled_added, &added.id).status,
        JobStatus::Cancelled
    );

    harness.engine.cancel_listing("listing-long");
    let listing_error = tokio::time::timeout(IMMEDIATE_TIMEOUT, listing_task)
        .await
        .expect("closing the listing during a rate-limit wait is immediate")
        .expect("join listing")
        .expect_err("listing cancelled");
    assert_eq!(listing_error.code, ErrorCode::InternalError);
    let cleared = wait_for_snapshot(
        &harness.engine,
        "the cleared rate-limit display",
        |snapshot| snapshot.rate_limit.is_none() && snapshot.hold.is_none(),
    )
    .await;
    assert!(cleared.rate_limit.is_none());
    assert_eq!(
        request_count(&site, listing_path),
        0,
        "the listing was cancelled before its first request could pass the server's 429 wait"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn a_paused_job_stays_paused_after_the_rate_limit_deadline_passes() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let article_id = 9_857_101u64;
    publish_article(&site, article_id, 1);
    let path = format!("/articles/{article_id}");
    site.serve_sequence(
        &path,
        vec![TestResponse::status(429).with_header("retry-after", "1")],
    );
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_snapshot(&harness.engine, "the job wait before pausing", |snapshot| {
        job_resume_at(snapshot, &submitted.id).is_some()
    })
    .await;
    let paused = harness
        .engine
        .pause_job(&submitted.id)
        .await
        .expect("pause accepted");
    assert_eq!(
        snapshot_job(&paused, &submitted.id).status,
        JobStatus::Paused
    );
    tokio::time::sleep(Duration::from_millis(1_200)).await;
    let still_paused = harness.engine.snapshot();
    assert_eq!(
        snapshot_job(&still_paused, &submitted.id).status,
        JobStatus::Paused
    );
    assert_eq!(request_count(&site, &path), 1);
    assert!(still_paused.rate_limit.is_none());
    harness
        .engine
        .resume_job(&submitted.id)
        .await
        .expect("resume accepted");
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(request_count(&site, &path), 2);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn shutdown_during_a_rate_limit_wait_is_immediate_and_clears_the_display() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let article_id = 9_857_201u64;
    publish_article(&site, article_id, 1);
    let path = format!("/articles/{article_id}");
    site.serve_sequence(
        &path,
        vec![TestResponse::status(429).with_header("retry-after", "61")],
    );
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_snapshot(
        &harness.engine,
        "the long job wait before shutdown",
        |snapshot| job_resume_at(snapshot, &submitted.id).is_some(),
    )
    .await;
    let started = Instant::now();
    tokio::time::timeout(IMMEDIATE_TIMEOUT, harness.engine.shutdown())
        .await
        .expect("shutdown during a rate-limit wait is immediate");
    assert!(
        started.elapsed() < IMMEDIATE_TIMEOUT,
        "shutdown must not wait for a 61-second Retry-After: {:?}",
        started.elapsed()
    );
    let final_snapshot = harness.engine.snapshot();
    assert!(
        final_snapshot.rate_limit.is_none(),
        "the cancelled wait must clear from the published snapshot: {final_snapshot:?}"
    );
    assert_eq!(request_count(&site, &path), 1);
}

#[tokio::test]
async fn verification_timeout_without_its_own_rate_limit_wait_is_request_failed() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        RetryPolicy {
            verification_timeout: Duration::from_millis(800),
            ..rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10))
        },
    )
    .await;
    let site = harness.site.clone();
    site.serve("/verify-held", TestResponse::bytes(b"verified".to_vec()));
    site.serve(
        "/limited",
        TestResponse::status(429).with_header("retry-after", "2"),
    );
    let verify_gate = site.hold_response("/verify-held");
    let candidate = ClearanceSession::new(
        [("cf_clearance", "candidate")],
        "Mozilla/5.0 (Windows NT 10.0) WebView2 Test UA",
    );
    let verify_url = Url::parse(&site.url("/verify-held")).expect("verify URL");
    let limited_url = Url::parse(&site.url("/limited")).expect("limited URL");
    let trigger = async {
        wait_for_condition("the verification request waits for its response", || {
            request_count(&site, "/verify-held") == 1
        })
        .await;
        let limited = harness
            .transport
            .fetch(SiteRequest::document(limited_url))
            .await;
        assert!(
            matches!(limited.result, Err(TransportError::RateLimited { .. })),
            "another request must put the server into a rate-limit wait: {:?}",
            limited.result
        );
    };
    let (verification, ()) = tokio::time::timeout(Duration::from_secs(3), async {
        tokio::join!(
            harness.transport.verify_session(candidate, &verify_url),
            trigger
        )
    })
    .await
    .expect("verification finishes at its own timeout");
    let error = verification.expect_err("held verification times out");
    assert!(
        matches!(error, TransportError::RequestFailed(_)),
        "인증 확인 자신이 요청 제한을 기다리지 않았으면 시간 초과는 RequestFailed여야 한다: {error:?}"
    );
    assert_eq!(harness.transport.session_generation(), 0);
    verify_gate.release();
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn verification_waits_for_server_rate_limit_then_succeeds_without_installing() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        RetryPolicy {
            verification_timeout: Duration::from_secs(3),
            ..rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10))
        },
    )
    .await;
    let site = harness.site.clone();
    let article_id = 9_858_001u64;
    publish_article(&site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let article_path = format!("/articles/{article_id}");
    site.serve_sequence(
        &article_path,
        vec![TestResponse::status(429).with_header("retry-after", "1")],
    );
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let waiting = wait_for_snapshot(
        &harness.engine,
        "the verification test 429 wait",
        |snapshot| job_resume_at(snapshot, &submitted.id).is_some(),
    )
    .await;
    let resume_at = job_resume_at(&waiting, &submitted.id).expect("job wait");
    let candidate = ClearanceSession::new(
        [("cf_clearance", "candidate")],
        "Mozilla/5.0 (Windows NT 10.0) WebView2 Test UA",
    );
    let verify_url = Url::parse(&site.url("/verify-ok")).expect("verify URL");
    let verified = tokio::time::timeout(
        Duration::from_secs(4),
        harness.transport.verify_session(candidate, &verify_url),
    )
    .await
    .expect("verification finishes after the wait")
    .expect("verification succeeds after the wait");
    drop(verified);
    assert_eq!(
        harness.transport.session_generation(),
        0,
        "verification alone must not install the session"
    );
    let arrival = request_arrivals(&site, "/verify-ok")[0];
    assert!(
        arrival >= resume_at,
        "verification must not send before the deadline: {arrival:?} < {resume_at:?}"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn verification_blocked_by_rate_limit_times_out_as_rate_limited() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        RetryPolicy {
            verification_timeout: Duration::from_millis(200),
            ..rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10))
        },
    )
    .await;
    let site = harness.site.clone();
    let article_id = 9_858_101u64;
    publish_article(&site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let article_path = format!("/articles/{article_id}");
    site.serve_sequence(
        &article_path,
        vec![TestResponse::status(429).with_header("retry-after", "2")],
    );
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_snapshot(
        &harness.engine,
        "the verification timeout 429 wait",
        |snapshot| job_resume_at(snapshot, &submitted.id).is_some(),
    )
    .await;
    let candidate = ClearanceSession::new(
        [("cf_clearance", "candidate")],
        "Mozilla/5.0 (Windows NT 10.0) WebView2 Test UA",
    );
    let verify_url = Url::parse(&site.url("/verify-ok")).expect("verify URL");
    let error = harness
        .transport
        .verify_session(candidate, &verify_url)
        .await
        .expect_err("verification cannot finish while the server is rate-limited");
    match error {
        TransportError::RateLimited { retry_after } => {
            let remaining = retry_after.expect("remaining wait seconds");
            assert!(
                !remaining.is_zero() && remaining <= Duration::from_secs(2),
                "{remaining:?}"
            );
        }
        other => panic!("expected rate_limited, got {other:?}"),
    }
    assert_eq!(request_count(&site, "/verify-ok"), 0);
    assert_eq!(harness.transport.session_generation(), 0);
    harness
        .engine
        .cancel_job(&submitted.id)
        .await
        .expect("cancel");
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn verification_that_waited_reports_rate_limited_when_the_timeout_hits_later() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        RetryPolicy {
            verification_timeout: Duration::from_millis(1_000),
            ..rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10))
        },
    )
    .await;
    let site = harness.site.clone();
    let article_id = 9_858_201u64;
    publish_article(&site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let article_path = format!("/articles/{article_id}");
    site.serve_sequence(
        &article_path,
        vec![TestResponse::status(429).with_header("retry-after", "1")],
    );
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let waiting = wait_for_snapshot(&harness.engine, "the late timeout 429 wait", |snapshot| {
        job_resume_at(snapshot, &submitted.id).is_some()
    })
    .await;
    let resume_at = job_resume_at(&waiting, &submitted.id).expect("job wait");
    let before_deadline = resume_at - OffsetDateTime::now_utc() - time::Duration::milliseconds(550);
    assert!(
        before_deadline > time::Duration::ZERO,
        "the test setup must start before the deadline: {before_deadline:?}"
    );
    let sleep_ms = u64::try_from(before_deadline.whole_milliseconds()).unwrap_or(0);
    tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
    let verify_gate = site.hold_response("/verify-ok");
    let candidate = ClearanceSession::new(
        [("cf_clearance", "candidate")],
        "Mozilla/5.0 (Windows NT 10.0) WebView2 Test UA",
    );
    let verify_url = Url::parse(&site.url("/verify-ok")).expect("verify URL");
    let error = harness
        .transport
        .verify_session(candidate, &verify_url)
        .await
        .expect_err("the held verification response makes the overall timeout fire");
    assert!(
        matches!(error, TransportError::RateLimited { retry_after: None }),
        "a verification that waited for a rate limit must report rate_limited even when the timeout fires after the wait: {error:?}"
    );
    wait_for_condition("the verification request is sent after the wait", || {
        request_count(&site, "/verify-ok") >= 1
    })
    .await;
    assert_eq!(
        request_count(&site, "/verify-ok"),
        1,
        "the verification must have been sent after the rate-limit wait and then timed out waiting for its response"
    );
    let arrival = request_arrivals(&site, "/verify-ok")[0];
    assert!(arrival >= resume_at, "{arrival:?} < {resume_at:?}");
    verify_gate.release();
    assert_eq!(harness.transport.session_generation(), 0);
    harness
        .engine
        .cancel_job(&submitted.id)
        .await
        .expect("cancel");
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn retry_after_wait_uses_the_session_installed_during_the_wait() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let article_id = 9_859_001u64;
    publish_article(&site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let article_path = format!("/articles/{article_id}");
    site.serve_sequence(
        &article_path,
        vec![TestResponse::status(429).with_header("retry-after", "1")],
    );
    let prepared =
        verified_test_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_condition("the first article request receives 429", || {
        request_count(&site, &article_path) == 1
    })
    .await;
    harness
        .transport
        .install_session(prepared)
        .expect("prepared session installs during the wait");
    assert_eq!(harness.transport.session_generation(), 1);
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let arrivals: Vec<_> = site
        .requests()
        .into_iter()
        .filter(|request| request.path == article_path)
        .collect();
    assert_eq!(arrivals.len(), 2);
    assert!(
        !arrivals[0].has_cookie("cf_clearance", "renewed"),
        "the first request was sent before the session existed"
    );
    assert!(
        arrivals[1].has_cookie("cf_clearance", "renewed"),
        "the request after the wait must use the session installed during the wait"
    );
    assert!(
        arrivals[1]
            .user_agent
            .as_deref()
            .is_some_and(|agent| agent.contains("WebView2 Test UA")),
        "the request after the wait must use the new session's User-Agent: {:?}",
        arrivals[1].user_agent
    );
    assert!(
        arrivals[1].arrived_at - arrivals[0].arrived_at >= time::Duration::milliseconds(900),
        "the retry must honor Retry-After: {:?}",
        arrivals[1].arrived_at - arrivals[0].arrived_at
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn challenge_with_429_hold_clears_on_a_new_session_with_rate_limit_in_the_first_published_snapshot(
) {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let first_id = 9_861_001u64;
    let second_id = 9_861_002u64;
    publish_article(&site, first_id, 1);
    publish_article(&site, second_id, 1);
    let first_path = format!("/articles/{first_id}");
    let second_path = format!("/articles/{second_id}");
    let listing_path = "/artists/100001";
    let listing_request_id = "listing-hold-limit-clear";
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.serve_sequence(
        &first_path,
        vec![TestResponse::status(429)
            .with_header("cf-mitigated", "challenge")
            .with_header("retry-after", "61")],
    );
    site.serve(listing_path, TestResponse::html(ARTIST_FIXTURE));
    let prepared =
        verified_test_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let log = SnapshotLog::start(&harness.engine);
    let first = submit_one_article(&harness.engine, &article_url(&site, first_id)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    wait_for_condition("the first challenge request arrived", || {
        request_count(&site, &first_path) == 1
    })
    .await;

    let second = submit_one_article(&harness.engine, &article_url(&site, second_id)).await;
    let engine = harness.engine.clone();
    let listing_url = site.url(listing_path);
    let listing_task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, listing_request_id, None)
            .await
    });
    let during_hold = log
        .wait_for_last(
            "the second job and Listing to register against the hold's server wait",
            |snapshot| {
                snapshot.hold == Some(QueueHold::ClearanceRequired { rejected: false })
                    && job_resume_at(snapshot, &first.id).is_some()
                    && job_resume_at(snapshot, &second.id).is_some()
                    && listing_resume_at(snapshot, listing_request_id).is_some()
            },
        )
        .await;
    let expected_resume = job_resume_at(&during_hold, &first.id).expect("server wait");

    harness
        .transport
        .install_session(prepared)
        .expect("prepared session installs");
    let logged = log
        .wait_until_hold_clears(QueueHold::ClearanceRequired { rejected: false })
        .await;
    let (clear_index, first_clear) =
        first_snapshot_after_hold(&logged, QueueHold::ClearanceRequired { rejected: false });
    let snapshot = &first_clear.snapshot;
    assert_eq!(
        job_resume_at(snapshot, &first.id),
        Some(expected_resume),
        "ClearanceRequired가 풀린 첫 스냅샷에 챌린지와 함께 온 429의 대기가 이미 있어야 한다: {snapshot:?}"
    );
    assert_eq!(
        job_resume_at(snapshot, &second.id),
        Some(expected_resume),
        "보류 중에 등록한 두 번째 작업의 대기도 첫 스냅샷에 있어야 한다: {snapshot:?}"
    );
    assert_eq!(
        listing_resume_at(snapshot, listing_request_id),
        Some(expected_resume),
        "보류 중에 등록한 Listing의 대기도 첫 스냅샷에 있어야 한다: {snapshot:?}"
    );
    for job in [&first, &second] {
        let current = snapshot_job(snapshot, &job.id);
        assert_eq!(current.status, JobStatus::Resolving);
        assert!(current.error.is_none());
    }
    assert_eq!(request_count(&site, &first_path), 1);
    assert_eq!(request_count(&site, &second_path), 0);
    assert_eq!(request_count(&site, listing_path), 0);

    for job_id in [&first.id, &second.id] {
        let cancelled = tokio::time::timeout(IMMEDIATE_TIMEOUT, harness.engine.cancel_job(job_id))
            .await
            .expect("cancelling a waiting job is immediate")
            .expect("cancel accepted");
        assert!(job_resume_at(&cancelled, job_id).is_none());
    }
    let logged_while_listing_active = log.logged();
    for job_id in [&first.id, &second.id] {
        assert_job_wait_kept_until(
            &logged_while_listing_active,
            clear_index,
            job_id,
            expected_resume,
        );
    }
    assert_listing_wait_kept_until(
        &logged_while_listing_active,
        clear_index,
        listing_request_id,
        expected_resume,
    );
    harness.engine.cancel_listing(listing_request_id);
    let listing_error = tokio::time::timeout(IMMEDIATE_TIMEOUT, listing_task)
        .await
        .expect("cancelling the listing is immediate")
        .expect("join listing")
        .expect_err("listing cancelled");
    assert_eq!(listing_error.code, ErrorCode::InternalError);
    assert_eq!(request_count(&site, listing_path), 0);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn hold_clear_does_not_mark_a_wait_for_an_unlimited_server() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let other = TestSite::start().await;
    other.serve(
        "/limited",
        TestResponse::status(429).with_header("retry-after", "61"),
    );
    let article_id = 9_862_001u64;
    publish_article(&site, article_id, 1);
    let article_path = format!("/articles/{article_id}");
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.serve_sequence(&article_path, vec![TestResponse::challenge()]);
    let prepared =
        verified_test_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let log = SnapshotLog::start(&harness.engine);
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    let other_outcome = harness
        .transport
        .fetch(SiteRequest::document(
            Url::parse(&other.url("/limited")).expect("other URL"),
        ))
        .await;
    assert!(matches!(
        other_outcome.result,
        Err(TransportError::RateLimited { .. })
    ));
    harness
        .transport
        .install_session(prepared)
        .expect("prepared session installs");
    let _ = log
        .wait_until_hold_clears(QueueHold::ClearanceRequired { rejected: false })
        .await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let logged = log.logged();
    assert!(
        logged
            .iter()
            .any(|entry| entry.snapshot.hold
                == Some(QueueHold::ClearanceRequired { rejected: false }))
    );
    for entry in &logged {
        assert!(
            job_resume_at(&entry.snapshot, &submitted.id).is_none(),
            "다른 서버의 대기 때문에 제한되지 않은 서버로 가는 작업을 표시하면 안 된다: {:?}",
            entry.snapshot
        );
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn an_in_flight_request_is_not_marked_when_another_request_starts_the_server_wait() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let in_flight_id = 9_862_101u64;
    let second_id = 9_862_102u64;
    publish_article(&site, in_flight_id, 1);
    publish_article(&site, second_id, 1);
    let first_path = format!("/articles/{in_flight_id}");
    let cover_path = "/cover-429-while-in-flight";
    site.serve(
        cover_path,
        TestResponse::status(429).with_header("retry-after", "61"),
    );
    let cover_url = Url::parse(&site.url(cover_path)).expect("cover URL");
    let first_gate = site.hold_response(&first_path);
    let log = SnapshotLog::start(&harness.engine);
    let first = submit_one_article(&harness.engine, &article_url(&site, in_flight_id)).await;
    wait_for_condition("the first job's article request is in flight", || {
        request_count(&site, &first_path) == 1
    })
    .await;
    let cover_error = harness
        .engine
        .cover(9_862_999, &cover_url)
        .await
        .expect_err("cover is rate-limited");
    assert_eq!(cover_error.code, ErrorCode::RateLimited);
    let second = submit_one_article(&harness.engine, &article_url(&site, second_id)).await;
    let snapshot = log
        .wait_for_last(
            "the second job's wait snapshot while the first request is in flight",
            |snapshot| job_resume_at(snapshot, &second.id).is_some(),
        )
        .await;
    assert_eq!(
        request_count(&site, &first_path),
        1,
        "the first request must still be waiting for its response"
    );
    assert!(
        job_resume_at(&snapshot, &first.id).is_none(),
        "이미 보낸 요청은 다른 요청이 건 서버 대기 중에도 대기로 표시하면 안 된다: {snapshot:?}"
    );
    let cancelled = tokio::time::timeout(IMMEDIATE_TIMEOUT, harness.engine.cancel_job(&first.id))
        .await
        .expect("cancelling an in-flight job is immediate")
        .expect("cancel accepted");
    assert!(job_resume_at(&cancelled, &first.id).is_none());
    first_gate.release();
    let cancelled = tokio::time::timeout(IMMEDIATE_TIMEOUT, harness.engine.cancel_job(&second.id))
        .await
        .expect("cancelling the second job is immediate")
        .expect("cancel accepted");
    assert!(job_resume_at(&cancelled, &second.id).is_none());
    let _ = log.logged();
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn stopping_a_job_listing_or_shutdown_during_a_hold_clears_its_registered_wait_immediately() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        rate_limit_policy(Duration::from_millis(10), Duration::from_millis(10)),
    )
    .await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let trigger_id = 9_863_001u64;
    let paused_id = 9_863_002u64;
    publish_article(&site, trigger_id, 1);
    publish_article(&site, paused_id, 1);
    let trigger_path = format!("/articles/{trigger_id}");
    let paused_path = format!("/articles/{paused_id}");
    let listing_path = "/artists/100001";
    let listing_request_id = "listing-during-hold-stop";
    site.serve_sequence(&trigger_path, vec![TestResponse::challenge()]);
    site.serve(listing_path, TestResponse::html(ARTIST_FIXTURE));
    let cover_path = "/cover-429-while-hold-stops";
    site.serve(
        cover_path,
        TestResponse::status(429).with_header("retry-after", "61"),
    );
    let cover_url = Url::parse(&site.url(cover_path)).expect("cover URL");
    let log = SnapshotLog::start(&harness.engine);
    let trigger = submit_one_article(&harness.engine, &article_url(&site, trigger_id)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    let cover_error = harness
        .engine
        .cover(9_863_999, &cover_url)
        .await
        .expect_err("cover is rate-limited");
    assert_eq!(cover_error.code, ErrorCode::RateLimited);
    let _ = log
        .wait_for_last(
            "the waiting trigger job to show the cover's server wait during the hold",
            |snapshot| {
                snapshot.hold == Some(QueueHold::ClearanceRequired { rejected: false })
                    && job_resume_at(snapshot, &trigger.id).is_some()
            },
        )
        .await;

    let paused = submit_one_article(&harness.engine, &article_url(&site, paused_id)).await;
    let _ = log
        .wait_for_last(
            "the paused job to register against the cover's server wait during the hold",
            |snapshot| {
                snapshot.hold == Some(QueueHold::ClearanceRequired { rejected: false })
                    && job_resume_at(snapshot, &paused.id).is_some()
            },
        )
        .await;
    let paused_snapshot =
        tokio::time::timeout(IMMEDIATE_TIMEOUT, harness.engine.pause_job(&paused.id))
            .await
            .expect("pausing a job registered during a hold is immediate")
            .expect("pause accepted");
    assert_eq!(
        snapshot_job(&paused_snapshot, &paused.id).status,
        JobStatus::Paused
    );
    assert!(
        job_resume_at(&paused_snapshot, &paused.id).is_none(),
        "일시정지한 작업은 보류 중에 등록한 대기 표시에서 바로 빠져야 한다: {paused_snapshot:?}"
    );
    assert!(
        job_resume_at(&paused_snapshot, &trigger.id).is_some(),
        "남아 있는 작업의 대기는 그대로여야 한다: {paused_snapshot:?}"
    );
    let _ = log
        .wait_for_last("the paused job to leave the published wait", |snapshot| {
            snapshot.hold == Some(QueueHold::ClearanceRequired { rejected: false })
                && job_resume_at(snapshot, &trigger.id).is_some()
                && job_resume_at(snapshot, &paused.id).is_none()
        })
        .await;

    let engine = harness.engine.clone();
    let listing_url = site.url(listing_path);
    let listing_task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, listing_request_id, None)
            .await
    });
    let _ = log
        .wait_for_last(
            "the listing to register against the cover's server wait during the hold",
            |snapshot| {
                snapshot.hold == Some(QueueHold::ClearanceRequired { rejected: false })
                    && listing_resume_at(snapshot, listing_request_id).is_some()
            },
        )
        .await;
    harness.engine.cancel_listing(listing_request_id);
    let listing_error = tokio::time::timeout(IMMEDIATE_TIMEOUT, listing_task)
        .await
        .expect("cancelling a listing during a hold is immediate")
        .expect("join listing")
        .expect_err("listing cancelled");
    assert_eq!(listing_error.code, ErrorCode::InternalError);
    let _ = log
        .wait_for_last(
            "the cancelled listing to leave the published wait",
            |snapshot| {
                snapshot.hold == Some(QueueHold::ClearanceRequired { rejected: false })
                    && job_resume_at(snapshot, &trigger.id).is_some()
                    && listing_resume_at(snapshot, listing_request_id).is_none()
            },
        )
        .await;
    assert_eq!(request_count(&site, &paused_path), 0);
    assert_eq!(request_count(&site, listing_path), 0);
    assert_eq!(request_count(&site, &trigger_path), 1);

    tokio::time::timeout(IMMEDIATE_TIMEOUT, harness.engine.shutdown())
        .await
        .expect("shutdown during a hold is immediate");
    let final_snapshot = harness.engine.snapshot();
    assert!(
        final_snapshot.rate_limit.is_none(),
        "종료하면 보류 중에 등록한 대기 표시가 바로 사라져야 한다: {final_snapshot:?}"
    );
    let _ = log.logged();
}
