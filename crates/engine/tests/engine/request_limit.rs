//! 앱 전체 동시 요청 자리(#15)의 통합 시험.

use std::sync::Arc;
use std::time::{Duration, Instant};

use hentaipaw_engine::{
    ClearanceSession, DownloaderEngine, EngineConfig, EngineSnapshot, ErrorCode, FetchOutcome,
    JobStatus, ListingSelection, QueueHold, ReqwestSiteTransport, RetryPolicy, Settings,
    SiteOrigin, SiteRequest, SiteTransport, TransportError, Url,
};
use tokio::task::JoinHandle;

use crate::support::{
    article_url, fast_response_retry_policy, open_test_engine, publish_article, request_arrivals,
    request_count, submit_one_article, track_snapshots, verified_test_session, wait_for_condition,
    wait_for_hold, wait_for_job, wait_for_terminal, EngineHarness, ResponseGate,
    TestClearanceProvider, TestResponse, TestSite, STALL_TIMEOUT, VALID_PNG, VALID_WEBP,
};

const ARTIST_FIXTURE: &str = include_str!("../../../../fixtures/hentaipaw/listing-artist.html");

async fn save_limits(engine: &DownloaderEngine, jobs: u32, requests: u32) {
    let current = engine.settings();
    engine
        .update_settings(Settings {
            max_concurrent_jobs: jobs,
            max_concurrent_requests: requests,
            ..current
        })
        .await
        .expect("save concurrency limits");
}

fn first_request_order(site: &TestSite, expected_ids: &[u64]) -> Vec<u64> {
    let mut arrivals = expected_ids
        .iter()
        .map(|&article_id| {
            let path = format!("/articles/{article_id}");
            let arrivals = request_arrivals(site, &path);
            assert_eq!(
                arrivals.len(),
                1,
                "Article {article_id} must make exactly one first request"
            );
            (arrivals[0], article_id)
        })
        .collect::<Vec<_>>();
    arrivals.sort_by_key(|(arrived_at, _)| *arrived_at);
    arrivals
        .into_iter()
        .map(|(_, article_id)| article_id)
        .collect()
}

/// 계약 8: 함께 추가해 함께 시작한 새 작업들의 첫 요청은 대기열 순서대로
/// 서버에 도착한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn newly_started_jobs_send_their_first_requests_in_queue_order() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 5, 8).await;
    let site = harness.site.clone();
    let held_paths = (0..7)
        .map(|index| format!("/order-seat-{index}"))
        .collect::<Vec<_>>();
    let (gates, hold_tasks) = spawn_held_documents(&site, &harness.transport, &held_paths);
    wait_for_condition("seven held requests leave one free seat", || {
        site.active_requests() == 7
    })
    .await;
    let mut mismatches = Vec::new();
    let rounds = 6;
    for round in 0..rounds {
        let expected = (0..5u64)
            .map(|offset| 9_910_000 + round * 10 + offset)
            .collect::<Vec<_>>();
        for &article_id in &expected {
            publish_article(&site, article_id, 1);
        }
        let selections = expected
            .iter()
            .map(|&article_id| ListingSelection {
                article_id,
                redownload: false,
            })
            .collect::<Vec<_>>();
        let result = harness
            .engine
            .add_listing_selection(&selections)
            .await
            .expect("add five new articles together");
        assert_eq!(result.added.len(), expected.len());
        for added in &result.added {
            let job = wait_for_terminal(&harness.engine, &added.job_id).await;
            assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
        }
        let observed = first_request_order(&site, &expected);
        if observed != expected {
            mismatches.push(format!(
                "round {round}: expected {expected:?}, got {observed:?}"
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {rounds} rounds did not send first requests in queue order:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
    for gate in gates {
        gate.release();
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("held request finishes");
    }
    harness.engine.shutdown().await;
}

/// 계약 8·14: 보류 중에 추가한 새 작업들의 첫 요청은 보류가 풀리면 대기열
/// 순서대로 서버에 도착한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn jobs_added_during_a_hold_send_their_first_requests_in_queue_order_after_it_clears() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 5, 8).await;
    let site = harness.site.clone();
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let held_paths = (0..7)
        .map(|index| format!("/hold-order-seat-{index}"))
        .collect::<Vec<_>>();
    let (gates, hold_tasks) = spawn_held_documents(&site, &harness.transport, &held_paths);
    wait_for_condition("seven held requests leave one free seat", || {
        site.active_requests() == 7
    })
    .await;
    let mut mismatches = Vec::new();
    let rounds = 6;
    for round in 0..rounds {
        let trigger_id = 9_920_000 + round * 10;
        publish_article(&site, trigger_id, 1);
        let trigger_path = format!("/articles/{trigger_id}");
        site.challenge_path_next(&trigger_path, 1);
        let trigger = submit_one_article(&harness.engine, &article_url(&site, trigger_id)).await;
        wait_for_hold(&harness.engine, |hold| {
            hold == Some(QueueHold::ClearanceRequired { rejected: false })
        })
        .await;
        let cancelled = harness
            .engine
            .cancel_job(&trigger.id)
            .await
            .expect("cancel the job that established the hold");
        assert_eq!(
            crate::support::snapshot_job(&cancelled, &trigger.id).status,
            JobStatus::Cancelled
        );

        let expected = (1..=5u64)
            .map(|offset| trigger_id + offset)
            .collect::<Vec<_>>();
        for &article_id in &expected {
            publish_article(&site, article_id, 1);
        }
        let selections = expected
            .iter()
            .map(|&article_id| ListingSelection {
                article_id,
                redownload: false,
            })
            .collect::<Vec<_>>();
        let result = harness
            .engine
            .add_listing_selection(&selections)
            .await
            .expect("add five new articles during the hold");
        assert_eq!(result.added.len(), expected.len());
        for added in &result.added {
            wait_for_job(&harness.engine, &added.job_id, |job| {
                job.status == JobStatus::Resolving
            })
            .await;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        for &article_id in &expected {
            assert_eq!(
                request_count(&site, &format!("/articles/{article_id}")),
                0,
                "no new job may send while the hold is active"
            );
        }

        let prepared = verified_test_session(
            &harness.transport,
            &site.url("/verify-ok"),
            &format!("hold-order-{round}"),
        )
        .await;
        harness
            .transport
            .install_session(prepared)
            .expect("install the session that clears the hold");
        for added in &result.added {
            let job = wait_for_terminal(&harness.engine, &added.job_id).await;
            assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
        }
        let observed = first_request_order(&site, &expected);
        if observed != expected {
            mismatches.push(format!(
                "round {round}: expected {expected:?}, got {observed:?}"
            ));
        }
    }
    assert!(
        mismatches.is_empty(),
        "{} of {rounds} rounds did not send first requests in queue order after the hold cleared:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
    for gate in gates {
        gate.release();
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("held request finishes");
    }
    harness.engine.shutdown().await;
}

/// 계약 8: 앞 작업의 첫 요청이 나가면 뒤 작업은 그 응답을 기다리지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_new_job_sends_its_first_request_while_the_previous_response_is_held() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 5, 8).await;
    let site = harness.site.clone();
    let expected = [9_930_001u64, 9_930_002];
    for &article_id in &expected {
        publish_article(&site, article_id, 1);
    }
    let first_path = format!("/articles/{}", expected[0]);
    let gate = site.hold_response(&first_path);
    let added = harness
        .engine
        .add_listing_selection(
            &expected
                .iter()
                .map(|&article_id| ListingSelection {
                    article_id,
                    redownload: false,
                })
                .collect::<Vec<_>>(),
        )
        .await
        .expect("add two new articles together");
    assert_eq!(added.added.len(), expected.len());
    wait_for_condition("the first job's first request is held", || {
        request_count(&site, &first_path) == 1
    })
    .await;
    wait_for_condition(
        "the second job sends its first request while the first response is held",
        || request_count(&site, &format!("/articles/{}", expected[1])) == 1,
    )
    .await;
    gate.release();
    for added in &added.added {
        let job = wait_for_terminal(&harness.engine, &added.job_id).await;
        assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    }
    harness.engine.shutdown().await;
}

/// 계약 8: 앞 작업이 첫 요청 전에 일시정지돼도 뒤 작업은 계속 나간다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pausing_the_front_job_before_its_first_request_lets_the_next_job_send() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 2, 8).await;
    let site = harness.site.clone();
    let paths = (0..8)
        .map(|index| format!("/pause-seat-{index}"))
        .collect::<Vec<_>>();
    let (mut gates, hold_tasks) = spawn_held_documents(&site, &harness.transport, &paths);
    wait_for_condition("eight held requests fill every seat", || {
        site.active_requests() == 8
    })
    .await;

    let expected = [9_931_001u64, 9_931_002];
    for &article_id in &expected {
        publish_article(&site, article_id, 1);
    }
    let added = harness
        .engine
        .add_listing_selection(
            &expected
                .iter()
                .map(|&article_id| ListingSelection {
                    article_id,
                    redownload: false,
                })
                .collect::<Vec<_>>(),
        )
        .await
        .expect("add two new articles together");
    assert_eq!(added.added.len(), expected.len());
    for job in &added.added {
        wait_for_job(&harness.engine, &job.job_id, |job| {
            job.status == JobStatus::Resolving
        })
        .await;
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let first_path = format!("/articles/{}", expected[0]);
    let second_path = format!("/articles/{}", expected[1]);
    assert_eq!(request_count(&site, &first_path), 0);
    assert_eq!(request_count(&site, &second_path), 0);

    let paused = harness
        .engine
        .pause_job(&added.added[0].job_id)
        .await
        .expect("pause the front job before its first request");
    assert_eq!(
        crate::support::snapshot_job(&paused, &added.added[0].job_id).status,
        JobStatus::Paused
    );
    gates.remove(0).release();
    wait_for_condition("the next job sends after the front job is paused", || {
        request_count(&site, &second_path) == 1
    })
    .await;
    assert_eq!(request_count(&site, &first_path), 0);

    for gate in gates {
        gate.release();
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("held request finishes");
    }
    let completed = wait_for_terminal(&harness.engine, &added.added[1].job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(request_count(&site, &first_path), 0);
    harness.engine.shutdown().await;
}

fn job_resume_at(snapshot: &EngineSnapshot, job_id: &str) -> Option<time::OffsetDateTime> {
    snapshot
        .rate_limit
        .as_ref()?
        .jobs
        .iter()
        .find(|wait| wait.job_id == job_id)
        .map(|wait| wait.resume_at)
}

fn listing_resume_at(snapshot: &EngineSnapshot, request_id: &str) -> Option<time::OffsetDateTime> {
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
        assert!(!remaining.is_zero(), "timed out waiting for {label}");
        let advanced = tokio::time::timeout(remaining, tracker.next(engine, &mut updates))
            .await
            .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
        assert!(advanced, "engine updates closed while waiting for {label}");
    }
}

fn url_for(site: &TestSite, path: &str) -> Url {
    Url::parse(&site.url(path)).expect("valid local URL")
}

fn spawn_held_documents(
    site: &TestSite,
    transport: &Arc<ReqwestSiteTransport>,
    paths: &[String],
) -> (Vec<ResponseGate>, Vec<JoinHandle<FetchOutcome>>) {
    let mut gates = Vec::new();
    let mut tasks = Vec::new();
    for path in paths {
        site.serve(path, TestResponse::bytes(b"hold".to_vec()));
        gates.push(site.hold_response(path));
        let transport = transport.clone();
        let url = url_for(site, path);
        tasks.push(tokio::spawn(async move {
            transport.fetch(SiteRequest::document(url)).await
        }));
    }
    (gates, tasks)
}

/// 동작 1: 문서, Slide, 표지, Listing, 인증 확인, 연결 확인의 요청을 모두 합쳐
/// 동시 요청이 설정값을 넘지 않고, 응답 본문을 다 받을 때까지 한 자리를 쓴다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn app_wide_request_limit_caps_all_kinds_and_counts_until_the_body_is_read() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 5, 8).await;
    let site = harness.site.clone();

    let mut slide_gates = Vec::new();
    let mut slide_paths = Vec::new();
    let mut job_ids = Vec::new();
    for offset in 0..5u64 {
        let article_id = 9_900_001 + offset;
        let paths = publish_article(&site, article_id, 1);
        slide_gates.push(site.hold_response(&paths[0]));
        slide_paths.push(paths[0].clone());
        let job =
            crate::support::submit_one_article(&harness.engine, &article_url(&site, article_id))
                .await;
        job_ids.push(job.id);
    }
    // 첫 Slide 하나는 헤더를 보낸 뒤 본문을 천천히 받는 응답으로 바꿔, 자리를
    // 응답 헤더가 아니라 본문이 끝날 때까지 잡는지 확인한다.
    site.serve(
        &slide_paths[0],
        TestResponse::bytes(VALID_WEBP.to_vec()).chunks(4, Duration::from_millis(250)),
    );
    wait_for_condition(
        "five held Slide requests occupy the first five seats",
        || {
            slide_paths
                .iter()
                .all(|path| request_count(&site, path) == 1)
        },
    )
    .await;

    let mut cover_gates = Vec::new();
    let mut cover_tasks = Vec::new();
    for offset in 0..2u64 {
        let path = format!("/covers/limit-{offset}");
        site.serve(&path, TestResponse::bytes(VALID_PNG.to_vec()));
        cover_gates.push(site.hold_response(&path));
        let engine = harness.engine.clone();
        let url = url_for(&site, &path);
        cover_tasks.push(tokio::spawn(async move {
            engine.cover(9_900_100 + offset, &url).await
        }));
    }
    wait_for_condition("two held cover requests occupy the next two seats", || {
        (0..2).all(|offset| request_count(&site, &format!("/covers/limit-{offset}")) == 1)
    })
    .await;

    let listing_path = "/artists/100001";
    site.serve(listing_path, TestResponse::html(ARTIST_FIXTURE));
    let listing_gate = site.hold_response(listing_path);
    let engine = harness.engine.clone();
    let listing_url = site.url(listing_path);
    let listing_task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, "listing-request-limit", None)
            .await
    });
    wait_for_condition("the held Listing request occupies the eighth seat", || {
        request_count(&site, listing_path) == 1
    })
    .await;
    assert_eq!(site.active_requests(), 8);

    site.serve("/doc-queued", TestResponse::bytes(b"doc".to_vec()));
    let doc_url = url_for(&site, "/doc-queued");
    let transport = harness.transport.clone();
    let doc_task =
        tokio::spawn(async move { transport.fetch(SiteRequest::document(doc_url)).await });
    site.serve("/verify-queued", TestResponse::bytes(b"verify".to_vec()));
    let verify_url = url_for(&site, "/verify-queued");
    let session = ClearanceSession::new(
        [("cf_clearance", "queued")],
        "Mozilla/5.0 (Windows NT 10.0) WebView2 Test UA",
    );
    let transport = harness.transport.clone();
    let verify_task =
        tokio::spawn(async move { transport.verify_session(session, &verify_url).await });
    site.serve("/probe-queued", TestResponse::bytes(b"probe".to_vec()));
    let probe_url = url_for(&site, "/probe-queued");
    let transport = harness.transport.clone();
    let probe_task =
        tokio::spawn(async move { transport.probe(SiteRequest::document(probe_url)).await });

    // 자리를 기다릴 시간을 준 뒤에도 서버에 도달하지 않아야 한다.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        request_count(&site, "/doc-queued"),
        0,
        "a queued document request must not pass the app-wide request limit"
    );
    assert_eq!(
        request_count(&site, "/verify-queued"),
        0,
        "a queued verification request must not pass the app-wide request limit"
    );
    assert_eq!(
        request_count(&site, "/probe-queued"),
        0,
        "a queued connection probe must not pass the app-wide request limit"
    );
    assert!(
        site.max_active_requests() <= 8,
        "the server saw {} simultaneous requests with a limit of 8",
        site.max_active_requests()
    );

    slide_gates.remove(0).release();
    // 헤더를 받고 본문을 읽는 시간(약 1초) 가운데 확인할 시간을 준다.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        site.active_requests(),
        8,
        "the streaming Slide still holds its seat after its headers arrive"
    );
    assert_eq!(
        request_count(&site, "/doc-queued"),
        0,
        "a queued document request must not pass while a Slide body is still streaming"
    );
    assert_eq!(
        request_count(&site, "/verify-queued"),
        0,
        "a queued verification must not pass while a Slide body is still streaming"
    );
    assert_eq!(
        request_count(&site, "/probe-queued"),
        0,
        "a queued probe must not pass while a Slide body is still streaming"
    );
    assert!(
        site.max_active_requests() <= 8,
        "the server saw {} simultaneous requests with a limit of 8",
        site.max_active_requests()
    );

    for gate in slide_gates {
        gate.release();
    }
    for gate in cover_gates {
        gate.release();
    }
    listing_gate.release();

    let _ = tokio::time::timeout(Duration::from_secs(5), doc_task)
        .await
        .expect("queued document finishes")
        .expect("join queued document")
        .result
        .expect("queued document response");
    let _ = tokio::time::timeout(Duration::from_secs(5), verify_task)
        .await
        .expect("queued verification finishes")
        .expect("join queued verification")
        .expect("queued verification succeeds");
    assert!(
        tokio::time::timeout(Duration::from_secs(5), probe_task)
            .await
            .expect("queued probe finishes")
            .expect("join queued probe"),
        "the queued connection probe succeeds after a seat frees"
    );
    let _ = tokio::time::timeout(Duration::from_secs(5), listing_task)
        .await
        .expect("queued listing finishes")
        .expect("join queued listing")
        .expect("queued listing parses");
    for task in cover_tasks {
        let image = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("queued cover finishes")
            .expect("join queued cover")
            .expect("queued cover loads");
        assert_eq!(image.format, hentaipaw_engine::CoverFormat::Png);
    }
    for job_id in job_ids {
        let job = wait_for_terminal(&harness.engine, &job_id).await;
        assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    }
    assert!(
        site.max_active_requests() <= 8,
        "the server saw {} simultaneous requests with a limit of 8",
        site.max_active_requests()
    );
    harness.engine.shutdown().await;
}

/// 서버 A의 `429` 대기 중에는 A로 갈 표지를 보내지 않고 바로 거부하며, 받지
/// 못한 표지로 세지 않는다. A 표지는 표지 2개 상한과 앱 전체 자리를 차지하지
/// 않아 B의 표지는 나가고, A의 대기가 끝나면 바로 다시 받는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn covers_for_a_rate_limited_server_are_rejected_and_leave_the_cover_slots_to_another_server()
{
    let harness = EngineHarness::start().await;
    let other = TestSite::start().await;
    let site = harness.site.clone();

    site.serve(
        "/limited",
        TestResponse::status(429).with_header("retry-after", "3"),
    );
    let limited = harness
        .transport
        .fetch(SiteRequest::document(url_for(&site, "/limited")))
        .await;
    assert!(matches!(
        limited.result,
        Err(TransportError::RateLimited { .. })
    ));

    let cover_a = "/cover-a";
    site.serve(cover_a, TestResponse::bytes(VALID_PNG.to_vec()));
    let cover_a_url = url_for(&site, cover_a);
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        harness.engine.cover(9_901_100, &cover_a_url),
    )
    .await
    .expect("a cover for a rate-limited server must be rejected without waiting")
    .expect_err("a cover for a rate-limited server must not be sent");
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
        request_count(&site, cover_a),
        0,
        "a cover for server A must not be sent while A is rate-limited"
    );

    let mut gates_b = Vec::new();
    let mut tasks_b = Vec::new();
    for offset in 0..2u64 {
        let path = format!("/cover-b-{offset}");
        other.serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        gates_b.push(other.hold_response(&path));
        let engine = harness.engine.clone();
        let url = url_for(&other, &path);
        tasks_b.push(tokio::spawn(async move {
            engine.cover(9_902_100 + offset, &url).await
        }));
    }
    let started_b = tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            if (0..2).all(|offset| request_count(&other, &format!("/cover-b-{offset}")) == 1) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(
        started_b.is_ok(),
        "server B covers must not wait behind server A's 429: b0={}, b1={}",
        request_count(&other, "/cover-b-0"),
        request_count(&other, "/cover-b-1")
    );

    let third_path = "/cover-b-2";
    other.serve(third_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let engine = harness.engine.clone();
    let third_url = url_for(&other, third_path);
    let third_task = tokio::spawn(async move { engine.cover(9_902_102, &third_url).await });
    // B의 두 표지가 표지 상한을 채우고 있는지 확인할 시간을 준다.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        request_count(&other, third_path),
        0,
        "a third cover must wait while two covers are active"
    );

    for gate in gates_b {
        gate.release();
    }
    for task in tasks_b {
        let image = tokio::time::timeout(Duration::from_secs(5), task)
            .await
            .expect("server B cover finishes")
            .expect("join server B cover")
            .expect("server B cover loads");
        assert_eq!(image.format, hentaipaw_engine::CoverFormat::WebP);
    }
    let third = tokio::time::timeout(Duration::from_secs(5), third_task)
        .await
        .expect("third cover starts after a cover slot frees")
        .expect("join third cover")
        .expect("third cover loads");
    assert_eq!(third.format, hentaipaw_engine::CoverFormat::WebP);

    let remaining = retry_wait.saturating_sub(rejected_at.elapsed());
    if !remaining.is_zero() {
        tokio::time::sleep(remaining).await;
    }
    let image = tokio::time::timeout(STALL_TIMEOUT, harness.engine.cover(9_901_100, &cover_a_url))
        .await
        .expect("the cover for server A is fetched after the wait")
        .expect("the unsent cover must not start the one-minute failure delay");
    assert_eq!(image.bytes, VALID_PNG);
    assert_eq!(request_count(&site, cover_a), 1);
    harness.engine.shutdown().await;
}

/// 앱 전체 요청 자리를 기다리던 표지도 그 서버의 `429` 대기가 그 사이
/// 시작되면 자리를 받지 않고 바로 거부되며, 받지 못한 표지로 세지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cover_waiting_for_a_request_slot_is_rejected_when_its_server_starts_a_wait() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 2, 8).await;
    let site = harness.site.clone();

    let held_paths: Vec<String> = (0..7)
        .map(|index| format!("/slot-cover-hold-{index}"))
        .collect();
    let (gates, hold_tasks) = spawn_held_documents(&site, &harness.transport, &held_paths);
    let rate_path = "/slot-cover-rate-start";
    site.serve(
        rate_path,
        TestResponse::status(429).with_header("retry-after", "3"),
    );
    let rate_gate = site.hold_response(rate_path);
    let transport = harness.transport.clone();
    let rate_url = url_for(&site, rate_path);
    let rate_task =
        tokio::spawn(async move { transport.fetch(SiteRequest::document(rate_url)).await });
    wait_for_condition("eight held requests occupy every seat", || {
        site.active_requests() == 8
            && request_count(&site, rate_path) == 1
            && (0..7).all(|index| request_count(&site, &format!("/slot-cover-hold-{index}")) == 1)
    })
    .await;

    let cover_path = "/slot-cover-waiting";
    site.serve(cover_path, TestResponse::bytes(VALID_PNG.to_vec()));
    let cover_url = url_for(&site, cover_path);
    let queued_url = cover_url.clone();
    let engine = harness.engine.clone();
    let cover_task = tokio::spawn(async move { engine.cover(9_903_100, &queued_url).await });
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        request_count(&site, cover_path),
        0,
        "the cover must wait for a request seat while every seat is full"
    );
    assert!(
        !cover_task.is_finished(),
        "the cover must still be waiting for a request seat before the 429 starts"
    );

    rate_gate.release();
    let rate_outcome = tokio::time::timeout(Duration::from_secs(2), rate_task)
        .await
        .expect("the triggering request finishes")
        .expect("join triggering request");
    assert!(matches!(
        rate_outcome.result,
        Err(TransportError::RateLimited { .. })
    ));

    let error = tokio::time::timeout(Duration::from_secs(1), cover_task)
        .await
        .expect("the queued cover must be rejected as soon as its server's wait starts")
        .expect("join queued cover")
        .expect_err("the queued cover must not be sent while its server is rate-limited");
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
        request_count(&site, cover_path),
        0,
        "the queued cover must not use the freed seat while its server is rate-limited"
    );

    for gate in gates {
        gate.release();
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("held request finishes");
    }
    let remaining = retry_wait.saturating_sub(rejected_at.elapsed());
    if !remaining.is_zero() {
        tokio::time::sleep(remaining).await;
    }
    let image = tokio::time::timeout(STALL_TIMEOUT, harness.engine.cover(9_903_100, &cover_url))
        .await
        .expect("the cover is fetched after the wait")
        .expect("the unsent cover must not start the one-minute failure delay");
    assert_eq!(image.bytes, VALID_PNG);
    assert_eq!(request_count(&site, cover_path), 1);
    harness.engine.shutdown().await;
}

/// 표지가 리디렉션된 곳의 서버가 `429` 대기 중이면 그 서버로 요청을 보내지
/// 않고 바로 거부하며, 대기가 끝난 뒤 다시 부르면 받는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cover_redirected_to_a_rate_limited_server_is_rejected_before_contacting_it() {
    let harness = EngineHarness::start().await;
    let other = TestSite::start().await;
    let site = harness.site.clone();

    other.serve(
        "/limited",
        TestResponse::status(429).with_header("retry-after", "3"),
    );
    let limited = harness
        .transport
        .fetch(SiteRequest::document(url_for(&other, "/limited")))
        .await;
    assert!(matches!(
        limited.result,
        Err(TransportError::RateLimited { .. })
    ));

    let redirect_path = "/cover-redirect";
    let target_path = "/cover-target";
    let target_url = other.url(target_path);
    site.serve(
        redirect_path,
        TestResponse::status(302).with_header("location", &target_url),
    );
    other.serve(target_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let redirect_url = url_for(&site, redirect_path);
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        harness.engine.cover(9_904_100, &redirect_url),
    )
    .await
    .expect("a cover redirected to a rate-limited server must be rejected without waiting")
    .expect_err("the redirect target must not be contacted while rate-limited");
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
    assert_eq!(request_count(&site, redirect_path), 1);
    assert_eq!(
        request_count(&other, target_path),
        0,
        "the rate-limited redirect target must not receive the cover request"
    );

    let remaining = retry_wait.saturating_sub(rejected_at.elapsed());
    if !remaining.is_zero() {
        tokio::time::sleep(remaining).await;
    }
    let image = tokio::time::timeout(
        STALL_TIMEOUT,
        harness.engine.cover(9_904_100, &redirect_url),
    )
    .await
    .expect("the redirected cover is fetched after the wait")
    .expect("the unsent cover must not start the one-minute failure delay");
    assert_eq!(image.bytes, VALID_WEBP);
    assert_eq!(request_count(&site, redirect_path), 2);
    assert_eq!(request_count(&other, target_path), 1);
    harness.engine.shutdown().await;
}

/// 동작 4: 자리만 기다리는 요청은 429 대기로 표시하지 않는다. 자리를 기다리는
/// 사이에 같은 서버의 429가 시작되면 그 요청은 줄에서 빠져 429 대기로 표시되고,
/// 다른 서버의 요청이 빈 자리를 쓸 수 있다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slot_wait_does_not_show_rate_limit_and_a_started_429_removes_the_waiter_from_the_queue() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(2),
        RetryPolicy {
            rate_limit_retry_initial_delay: Duration::from_millis(10),
            response_retry_initial_delay: Duration::from_millis(10),
            ..fast_response_retry_policy()
        },
    )
    .await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 2, 8).await;
    let site = harness.site.clone();
    let other = TestSite::start().await;
    other.serve("/b-queued", TestResponse::bytes(b"b".to_vec()));

    let mut gates = Vec::new();
    let mut hold_tasks = Vec::new();
    for index in 0..7 {
        let path = format!("/hold-{index}");
        site.serve(&path, TestResponse::bytes(b"hold".to_vec()));
        gates.push(site.hold_response(&path));
        let transport = harness.transport.clone();
        let url = url_for(&site, &path);
        hold_tasks.push(tokio::spawn(async move {
            transport.fetch(SiteRequest::document(url)).await
        }));
    }
    site.serve(
        "/rate-start",
        TestResponse::status(429).with_header("retry-after", "61"),
    );
    gates.push(site.hold_response("/rate-start"));
    let transport = harness.transport.clone();
    let rate_url = url_for(&site, "/rate-start");
    hold_tasks.push(tokio::spawn(async move {
        transport.fetch(SiteRequest::document(rate_url)).await
    }));
    wait_for_condition("eight held requests occupy every seat", || {
        site.active_requests() == 8
            && (0..7).all(|index| request_count(&site, &format!("/hold-{index}")) == 1)
            && request_count(&site, "/rate-start") == 1
    })
    .await;

    let article_ids = [9_903_001u64, 9_903_002];
    for &article_id in &article_ids {
        publish_article(&site, article_id, 1);
    }
    let job_paths = article_ids
        .iter()
        .map(|article_id| format!("/articles/{article_id}"))
        .collect::<Vec<_>>();
    let added = harness
        .engine
        .add_listing_selection(
            &article_ids
                .iter()
                .map(|&article_id| ListingSelection {
                    article_id,
                    redownload: false,
                })
                .collect::<Vec<_>>(),
        )
        .await
        .expect("add two new articles together");
    assert_eq!(added.added.len(), 2);
    for job in &added.added {
        wait_for_job(&harness.engine, &job.job_id, |job| {
            job.status == JobStatus::Resolving
        })
        .await;
    }

    let listing_path = "/artists/100001";
    site.serve(listing_path, TestResponse::html(ARTIST_FIXTURE));
    let engine = harness.engine.clone();
    let listing_url = site.url(listing_path);
    let listing_task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, "listing-slot-gate", None)
            .await
    });

    let transport = harness.transport.clone();
    let b_url = url_for(&other, "/b-queued");
    let b_task = tokio::spawn(async move { transport.fetch(SiteRequest::document(b_url)).await });

    // 자리 대기열에 들어가도록 잠시 둔다. 서버에는 도달하지 않아야 한다.
    tokio::time::sleep(Duration::from_millis(150)).await;
    for job_path in &job_paths {
        assert_eq!(
            request_count(&site, job_path),
            0,
            "a job waiting for a seat must not reach the server"
        );
    }
    assert_eq!(
        request_count(&site, listing_path),
        0,
        "a Listing waiting for a seat must not reach the server"
    );
    assert_eq!(
        request_count(&other, "/b-queued"),
        0,
        "another server's request must also wait for a seat"
    );
    let snapshot = harness.engine.snapshot();
    assert!(
        snapshot.rate_limit.is_none(),
        "simply waiting for a seat must not be shown as a rate-limit wait: {snapshot:?}"
    );
    let (mut tracker, mut updates) = track_snapshots(&harness.engine);
    let revision = tracker.snapshot.revision;
    assert!(
        tokio::time::timeout(
            Duration::from_millis(150),
            tracker.next(&harness.engine, &mut updates)
        )
        .await
        .is_err(),
        "waiting only for a seat must not publish snapshots"
    );
    assert_eq!(tracker.snapshot.revision, revision);
    drop(tracker);
    drop(updates);

    gates.remove(7).release();
    let waiting = wait_for_snapshot(
        &harness.engine,
        "both jobs and the Listing wait after the 429 starts during their seat wait",
        |snapshot| {
            added
                .added
                .iter()
                .all(|job| job_resume_at(snapshot, &job.job_id).is_some())
                && listing_resume_at(snapshot, "listing-slot-gate").is_some()
        },
    )
    .await;
    let listing_resume = listing_resume_at(&waiting, "listing-slot-gate");
    for job in &added.added {
        assert_eq!(
            job_resume_at(&waiting, &job.job_id),
            listing_resume,
            "a request that was waiting for a seat shows the same 429 wait as another waiter"
        );
    }
    let b = tokio::time::timeout(Duration::from_secs(2), b_task)
        .await
        .expect("the other server's request uses the freed seat")
        .expect("join other server request")
        .result
        .expect("other server response");
    assert_eq!(b.bytes, b"b");
    for job_path in &job_paths {
        assert_eq!(
            request_count(&site, job_path),
            0,
            "the job must not be sent from its seat wait while its server is rate-limited"
        );
    }
    assert_eq!(
        request_count(&site, listing_path),
        0,
        "the Listing must not be sent from its seat wait while its server is rate-limited"
    );

    for gate in gates {
        gate.release();
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }
    harness.engine.shutdown().await;
    let _ = tokio::time::timeout(Duration::from_secs(2), listing_task).await;
}

/// 동작 4: 자리를 기다리는 사이에 보류가 시작되면 그 작업 요청은 나가지 않고,
/// 줄에서 빠져 보류를 지키지 않는 표지가 빈 자리를 쓴다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hold_starting_during_slot_wait_keeps_the_queued_job_home_and_lets_a_cover_use_the_seat() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 2, 8).await;
    let site = harness.site.clone();
    let cover_site = TestSite::start().await;

    let trigger_id = 9_904_001u64;
    publish_article(&site, trigger_id, 1);
    let trigger_path = format!("/articles/{trigger_id}");
    site.serve(&trigger_path, TestResponse::challenge());
    let trigger_gate = site.hold_response(&trigger_path);
    let _trigger =
        crate::support::submit_one_article(&harness.engine, &article_url(&site, trigger_id)).await;
    wait_for_condition("the triggering job holds its article response", || {
        request_count(&site, &trigger_path) == 1
    })
    .await;

    let mut gates = Vec::new();
    let mut hold_tasks = Vec::new();
    for index in 0..7 {
        let path = format!("/hold-{index}");
        site.serve(&path, TestResponse::bytes(b"hold".to_vec()));
        gates.push(site.hold_response(&path));
        let transport = harness.transport.clone();
        let url = url_for(&site, &path);
        hold_tasks.push(tokio::spawn(async move {
            transport.fetch(SiteRequest::document(url)).await
        }));
    }
    wait_for_condition("eight held requests occupy every seat", || {
        site.active_requests() == 8
            && (0..7).all(|index| request_count(&site, &format!("/hold-{index}")) == 1)
    })
    .await;

    let queued_id = 9_904_002u64;
    publish_article(&site, queued_id, 1);
    let queued_path = format!("/articles/{queued_id}");
    let queued_job =
        crate::support::submit_one_article(&harness.engine, &article_url(&site, queued_id)).await;
    wait_for_job(&harness.engine, &queued_job.id, |job| {
        job.status == JobStatus::Resolving
    })
    .await;

    cover_site.serve("/cover", TestResponse::bytes(VALID_WEBP.to_vec()));
    let engine = harness.engine.clone();
    let cover_url = url_for(&cover_site, "/cover");
    let cover_task = tokio::spawn(async move { engine.cover(9_904_100, &cover_url).await });

    // 자리 대기열에 들어가도록 잠시 둔다. 서버에 도달하지 않아야 한다.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        request_count(&site, &queued_path),
        0,
        "the queued job must wait for a seat"
    );
    assert_eq!(
        request_count(&cover_site, "/cover"),
        0,
        "the queued cover must wait for a seat"
    );

    trigger_gate.release();
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    let cover_started = tokio::time::timeout(Duration::from_millis(1000), async {
        loop {
            if request_count(&cover_site, "/cover") == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(
        cover_started.is_ok(),
        "the cover queued behind the job must use the seat while the job waits for the hold"
    );
    assert_eq!(
        request_count(&site, &queued_path),
        0,
        "a job whose hold starts during its seat wait must not send"
    );
    let cover = tokio::time::timeout(Duration::from_secs(3), cover_task)
        .await
        .expect("cover finishes while the hold is active")
        .expect("join cover")
        .expect("cover loads");
    assert_eq!(cover.bytes, VALID_WEBP);

    for gate in gates {
        gate.release();
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(2), task).await;
    }
    harness.engine.shutdown().await;
}

/// 설정을 올리면 기다리던 요청이 바로 나가고, 내려도 이미 보낸 요청은 끊지
/// 않으며 진행 중인 요청이 끝나 새 한도 아래로 내려올 때만 다음 요청이 나간다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raising_and_lowering_the_saved_request_limit_wakes_waiters_and_drains_in_flight() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 2, 8).await;
    let site = harness.site.clone();
    let other = TestSite::start().await;
    other.serve("/after-raise", TestResponse::bytes(b"raised".to_vec()));
    other.serve("/after-lower", TestResponse::bytes(b"lowered".to_vec()));

    let first_paths: Vec<String> = (0..8).map(|index| format!("/raise-seat-{index}")).collect();
    let (mut gates, mut hold_tasks) = spawn_held_documents(&site, &harness.transport, &first_paths);
    wait_for_condition("eight held requests fill the limit of eight", || {
        site.active_requests() == 8
    })
    .await;

    let transport = harness.transport.clone();
    let after_raise_url = url_for(&other, "/after-raise");
    let after_raise = tokio::spawn(async move {
        transport
            .fetch(SiteRequest::document(after_raise_url))
            .await
    });
    // 자리 대기열에 들어가도록 잠시 둔다.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(request_count(&other, "/after-raise"), 0);

    save_limits(&harness.engine, 2, 12).await;
    let raised = tokio::time::timeout(Duration::from_secs(2), after_raise)
        .await
        .expect("raising the saved request limit starts the waiting request immediately")
        .expect("join request after raise")
        .result
        .expect("request after raise succeeds");
    assert_eq!(raised.bytes, b"raised");
    wait_for_condition(
        "the request after raising finishes and frees its seat",
        || site.active_requests() == 8,
    )
    .await;
    assert_eq!(
        site.active_requests(),
        8,
        "the eight already sent requests stay in flight after raising"
    );

    let extra_paths: Vec<String> = (8..12)
        .map(|index| format!("/raise-seat-{index}"))
        .collect();
    let (extra_gates, extra_tasks) = spawn_held_documents(&site, &harness.transport, &extra_paths);
    gates.extend(extra_gates);
    hold_tasks.extend(extra_tasks);
    wait_for_condition(
        "four more held requests fill the raised limit of twelve",
        || site.active_requests() == 12,
    )
    .await;

    let transport = harness.transport.clone();
    let after_lower_url = url_for(&other, "/after-lower");
    let after_lower = tokio::spawn(async move {
        transport
            .fetch(SiteRequest::document(after_lower_url))
            .await
    });
    // 자리 대기열에 들어가도록 잠시 둔다.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(request_count(&other, "/after-lower"), 0);

    save_limits(&harness.engine, 2, 8).await;
    // 한도를 내려도 이미 보낸 요청은 끊지 않는다.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        site.active_requests(),
        12,
        "lowering the limit must not abort already sent requests"
    );
    for path in &first_paths {
        assert_eq!(
            request_count(&site, path),
            1,
            "an in-flight request must remain until its response finishes"
        );
    }

    gates.remove(0).release();
    // 자리가 하나 비어도 내린 한도(8)보다 아직 많아 기다리는 요청은 나가지 않는다.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        request_count(&other, "/after-lower"),
        0,
        "a seat freed while active requests still exceed the lowered limit must not start a waiter"
    );

    for gate in gates.drain(..4) {
        gate.release();
    }
    let lowered = tokio::time::timeout(Duration::from_secs(2), after_lower)
        .await
        .expect("the waiting request starts once active requests fall below the lowered limit")
        .expect("join request after lower")
        .result
        .expect("request after lower succeeds");
    assert_eq!(lowered.bytes, b"lowered");

    for gate in gates {
        gate.release();
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("held request finishes");
    }
    harness.engine.shutdown().await;
}

/// 자리를 기다리던 작업과 Listing 을 멈추면 대기열에서 빠져, 다음 요청이 풀린
/// 자리를 바로 쓴다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pausing_or_cancelling_waiting_requests_frees_their_seat_turn() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 2, 8).await;
    let site = harness.site.clone();
    let other = TestSite::start().await;
    other.serve("/after-cancel", TestResponse::bytes(b"next".to_vec()));

    let paths: Vec<String> = (0..8)
        .map(|index| format!("/cancel-seat-{index}"))
        .collect();
    let (mut gates, hold_tasks) = spawn_held_documents(&site, &harness.transport, &paths);
    wait_for_condition("eight held requests fill every seat", || {
        site.active_requests() == 8
    })
    .await;

    let first_id = 9_905_001u64;
    publish_article(&site, first_id, 1);
    let first_path = format!("/articles/{first_id}");
    let first =
        crate::support::submit_one_article(&harness.engine, &article_url(&site, first_id)).await;
    wait_for_job(&harness.engine, &first.id, |job| {
        job.status == JobStatus::Resolving
    })
    .await;

    let second_id = 9_905_002u64;
    publish_article(&site, second_id, 1);
    let second_path = format!("/articles/{second_id}");
    let second =
        crate::support::submit_one_article(&harness.engine, &article_url(&site, second_id)).await;
    wait_for_job(&harness.engine, &second.id, |job| {
        job.status == JobStatus::Resolving
    })
    .await;

    let listing_path = "/artists/100001";
    site.serve(listing_path, TestResponse::html(ARTIST_FIXTURE));
    let engine = harness.engine.clone();
    let listing_url = site.url(listing_path);
    let listing_task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, "listing-cancel-wait", None)
            .await
    });
    // 대기 요청들이 자리 대기열에 들어가도록 잠시 둔다.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(request_count(&site, &first_path), 0);
    assert_eq!(request_count(&site, &second_path), 0);
    assert_eq!(request_count(&site, listing_path), 0);

    let paused = harness
        .engine
        .pause_job(&first.id)
        .await
        .expect("pause a job waiting for a seat");
    assert_eq!(
        crate::support::snapshot_job(&paused, &first.id).status,
        JobStatus::Paused
    );
    let cancelled = harness
        .engine
        .cancel_job(&second.id)
        .await
        .expect("cancel a job waiting for a seat");
    assert_eq!(
        crate::support::snapshot_job(&cancelled, &second.id).status,
        JobStatus::Cancelled
    );
    harness.engine.cancel_listing("listing-cancel-wait");
    let listing_result = tokio::time::timeout(Duration::from_secs(2), listing_task)
        .await
        .expect("cancelling a Listing waiting for a seat is immediate")
        .expect("join cancelled Listing");
    assert!(listing_result.is_err());

    let transport = harness.transport.clone();
    let next_url = url_for(&other, "/after-cancel");
    let next = tokio::spawn(async move { transport.fetch(SiteRequest::document(next_url)).await });
    // 다음 요청이 대기열에 들어가도록 잠시 둔다.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(request_count(&other, "/after-cancel"), 0);

    gates.remove(0).release();
    let response = tokio::time::timeout(Duration::from_secs(2), next)
        .await
        .expect("the next request uses the freed seat after the cancelled waiters")
        .expect("join next request")
        .result
        .expect("next request response");
    assert_eq!(response.bytes, b"next");
    assert_eq!(request_count(&site, &first_path), 0);
    assert_eq!(request_count(&site, &second_path), 0);
    assert_eq!(request_count(&site, listing_path), 0);

    for gate in gates {
        gate.release();
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("held request finishes");
    }
    harness.engine.shutdown().await;
}

/// 종료는 자리를 기다리는 요청을 기다리지 않고 바로 끝나며, 대기 중이던 요청은
/// 보내지 않고 자리와 순서를 놓아 다음 요청이 쓸 수 있게 한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_during_seat_wait_is_immediate_and_frees_waiting_requests_without_sending() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_limits(&harness.engine, 2, 8).await;
    let site = harness.site.clone();
    let other = TestSite::start().await;
    other.serve("/after-shutdown", TestResponse::bytes(b"still".to_vec()));

    let paths: Vec<String> = (0..8)
        .map(|index| format!("/shutdown-seat-{index}"))
        .collect();
    let (gates, hold_tasks) = spawn_held_documents(&site, &harness.transport, &paths);
    wait_for_condition("eight held requests fill every seat", || {
        site.active_requests() == 8
    })
    .await;

    let article_id = 9_906_001u64;
    publish_article(&site, article_id, 1);
    let article_path = format!("/articles/{article_id}");
    let _job =
        crate::support::submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_job(&harness.engine, &_job.id, |job| {
        job.status == JobStatus::Resolving
    })
    .await;

    let cover_site = TestSite::start().await;
    cover_site.serve("/cover-shutdown", TestResponse::bytes(VALID_WEBP.to_vec()));
    let engine = harness.engine.clone();
    let cover_url = url_for(&cover_site, "/cover-shutdown");
    let cover_task = tokio::spawn(async move { engine.cover(9_906_100, &cover_url).await });

    let transport = harness.transport.clone();
    let next_url = url_for(&other, "/after-shutdown");
    let next = tokio::spawn(async move { transport.fetch(SiteRequest::document(next_url)).await });
    // 대기 요청들이 자리 대기열에 들어가도록 잠시 둔다.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(request_count(&site, &article_path), 0);
    assert_eq!(request_count(&cover_site, "/cover-shutdown"), 0);
    assert_eq!(request_count(&other, "/after-shutdown"), 0);

    tokio::time::timeout(Duration::from_secs(2), harness.engine.shutdown())
        .await
        .expect("shutdown during a seat wait is immediate");
    let _ = tokio::time::timeout(Duration::from_secs(2), cover_task).await;
    assert_eq!(
        request_count(&site, &article_path),
        0,
        "a job waiting for a seat must not be sent during shutdown"
    );
    assert_eq!(
        request_count(&cover_site, "/cover-shutdown"),
        0,
        "a cover waiting for a seat must not be sent during shutdown"
    );

    for gate in gates {
        gate.release();
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("held request finishes");
    }
    let response = tokio::time::timeout(Duration::from_secs(2), next)
        .await
        .expect("a queued request outside the engine uses the freed seats after shutdown")
        .expect("join queued request")
        .result
        .expect("queued request response");
    assert_eq!(response.bytes, b"still");
    assert_eq!(request_count(&site, &article_path), 0);
}

/// 앱을 다시 켜면 저장된 앱 전체 요청 수 한도로 전송이 시작된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn opening_the_engine_uses_the_saved_request_limit() {
    let site = TestSite::start().await;
    let temp = tempfile::tempdir().expect("create temp root");
    let data_root = temp.path().join("data");
    let downloads = temp.path().join("downloads");
    let clearance = TestClearanceProvider::new();
    let origin = SiteOrigin::from_url(site.base_url()).expect("test site origin");
    let make_transport = || {
        Arc::new(
            ReqwestSiteTransport::with_policy(
                origin.clone(),
                Duration::from_secs(30),
                fast_response_retry_policy(),
            )
            .expect("build transport"),
        )
    };

    let engine = open_test_engine(
        EngineConfig::new(site.base_url().clone(), downloads.clone()).expect("valid config"),
        data_root.clone(),
        make_transport(),
        clearance.clone(),
    )
    .await
    .expect("open engine");
    let mut settings = engine.settings();
    settings.max_concurrent_requests = 12;
    engine
        .update_settings(settings)
        .await
        .expect("save request limit 12");
    engine.shutdown().await;
    drop(engine);

    let transport = make_transport();
    let engine = open_test_engine(
        EngineConfig::new(site.base_url().clone(), downloads).expect("valid config"),
        data_root,
        transport.clone(),
        clearance,
    )
    .await
    .expect("reopen engine");
    assert_eq!(engine.settings().max_concurrent_requests, 12);

    let paths: Vec<String> = (0..12)
        .map(|index| format!("/saved-seat-{index}"))
        .collect();
    let (gates, tasks) = spawn_held_documents(&site, &transport, &paths);
    wait_for_condition(
        "all twelve requests go out using the saved request limit",
        || site.active_requests() == 12 && paths.iter().all(|path| request_count(&site, path) == 1),
    )
    .await;
    for gate in gates {
        gate.release();
    }
    for task in tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("held request finishes");
    }
    engine.shutdown().await;
}
