//! **Listing** 언어 알아보기와 **Article** 메타데이터 캐시(#18)의 엔진 통합 시험.

use std::sync::atomic::Ordering;
use std::time::Duration;

use hentaipaw_engine::{
    ArticleMetadata, DownloadJob, DownloaderEngine, EngineSnapshot, ErrorCode, FetchOutcome,
    JobStatus, Language, ListingSelection, QueueHold, RetryPolicy, Settings, SiteRequest,
    SiteTransport, TagRef, Url,
};

use crate::holds::GateHarness;
use crate::support::{
    article_url, fast_response_retry_policy, install_verified_session, publish_article,
    request_arrivals, request_count, save_slide_limit, submit_one_article, track_snapshots,
    wait_for_condition, wait_for_hold, wait_for_job, wait_for_terminal, EngineHarness,
    ResponseGate, TestArticle, TestResponse, TestSite, STALL_TIMEOUT, VALID_WEBP,
};

const ARTIST_FIXTURE: &str = include_str!("../../../../fixtures/hentaipaw/listing-artist.html");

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

fn mapped_language(name: &str, code: &str) -> Language {
    Language::Mapped {
        name: name.to_string(),
        code: code.to_string(),
    }
}

/// 시계를 앞당길 때만 시간을 멈추고, 앞당긴 뒤에는 실제 시간으로 되돌린다.
async fn advance_clock(duration: Duration) {
    tokio::time::pause();
    tokio::time::advance(duration).await;
    tokio::time::resume();
}

fn publish_with_language(site: &TestSite, article_id: u64, language: &str) -> TestArticle {
    let mut article = TestArticle::new(article_id);
    article.language = Some(language.to_string());
    site.publish(&article);
    article
}

fn article_with_slide(
    site: &TestSite,
    article_id: u64,
    title: &str,
    language: &str,
) -> TestArticle {
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.title = title.to_string();
    article.language = Some(language.to_string());
    article.slide_urls = vec![site.url(&slide_path)];
    article
}

/// 앱 전체 요청 자리 일곱 개를 붙잡아 두어 다른 요청이 쓸 자리 하나만 남긴다.
async fn fill_seven_app_wide_slots(
    harness: &EngineHarness,
    site: &TestSite,
    path_prefix: &str,
) -> (
    Vec<ResponseGate>,
    Vec<tokio::task::JoinHandle<FetchOutcome>>,
) {
    let mut gates = Vec::new();
    let mut tasks = Vec::new();
    for index in 0..7 {
        let path = format!("{path_prefix}-{index}");
        site.serve(&path, TestResponse::bytes(b"hold".to_vec()));
        gates.push(site.hold_response(&path));
        let transport = harness.transport.clone();
        let url = Url::parse(&site.url(&path)).expect("valid held URL");
        tasks.push(tokio::spawn(async move {
            transport.fetch(SiteRequest::document(url)).await
        }));
    }
    wait_for_condition("seven held requests leave one free seat", || {
        site.active_requests() == 7
    })
    .await;
    (gates, tasks)
}

fn assert_job_unchanged(
    engine: &DownloaderEngine,
    job_id: &str,
    before: &DownloadJob,
    outcome: &str,
) {
    let snapshot = engine.snapshot();
    let after = snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .expect("in-progress Download Job");
    assert_eq!(
        after.status, before.status,
        "{outcome} must not change the Download Job status"
    );
    assert_eq!(
        after.progress.completed, before.progress.completed,
        "{outcome} must not change completed Slides"
    );
    assert_eq!(
        after.progress.total, before.progress.total,
        "{outcome} must not change the Slide count"
    );
    let mut after = after.clone();
    let mut before = before.clone();
    after.progress.bytes_per_second = None;
    before.progress.bytes_per_second = None;
    assert_eq!(
        after, before,
        "{outcome} must not change the in-progress Download Job"
    );
}

/// 계약 15·#15 계약 8: 캐시를 쓰는 작업과 쓰지 않는 작업이 함께 시작해도
/// 첫 요청은 대기열 순서대로 나가고, 앞 작업의 첫 요청 응답을 기다리지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cache_skipping_job_and_fetching_job_send_first_requests_in_queue_order() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = harness.site.clone();

    // (1) 캐시를 쓰는 앞 작업의 viewer 요청을 붙잡아도 뒤 작업의 Article 요청이 나간다.
    let cached_id = 9_951_001u64;
    publish_article(&site, cached_id, 1);
    let cached_language = harness
        .engine
        .resolve_language(cached_id, "warm-cache-first")
        .await
        .expect("resolve cached Article");
    assert_eq!(cached_language, mapped_language("中文", "zh"));
    let cached_viewer = format!("/viewer?articleId={cached_id}&page=1");
    let cached_viewer_gate = site.hold_response(&cached_viewer);
    let fetching_id = 9_951_002u64;
    publish_article(&site, fetching_id, 1);
    let added = harness
        .engine
        .add_listing_selection([
            ListingSelection {
                article_id: cached_id,
                redownload: false,
            },
            ListingSelection {
                article_id: fetching_id,
                redownload: false,
            },
        ])
        .await
        .expect("add cached and fetching jobs together");
    assert_eq!(added.added.len(), 2);
    wait_for_condition(
        "the cached job sends its viewer as its first request",
        || request_count(&site, &cached_viewer) == 1,
    )
    .await;
    let fetching_article = format!("/articles/{fetching_id}");
    let fetching_started = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if request_count(&site, &fetching_article) == 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    cached_viewer_gate.release();
    for added in &added.added {
        let job = wait_for_terminal(&harness.engine, &added.job_id).await;
        assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    }
    assert!(
        fetching_started.is_ok(),
        "the fetching job's first request must not wait for the cached job's held response"
    );
    let cached_viewer_arrival = request_arrivals(&site, &cached_viewer)[0];
    let fetching_article_arrival = request_arrivals(&site, &fetching_article)[0];
    assert!(
        cached_viewer_arrival <= fetching_article_arrival,
        "the cached job's viewer must reach the server before the fetching job's Article request: {cached_viewer_arrival:?} > {fetching_article_arrival:?}"
    );
    assert_eq!(
        request_count(&site, &format!("/articles/{cached_id}")),
        1,
        "the cached job must not request the Article document again"
    );

    // (2) 캐시를 쓰지 않는 앞 작업의 첫 요청이 캐시를 쓰는 뒤 작업보다 먼저 나간다.
    // 자리 하나만 남겨 두어 두 첫 요청이 동시에 연결을 타지 않게 한다.
    let first_id = 9_951_011u64;
    let cached_second_id = 9_951_012u64;
    publish_article(&site, first_id, 1);
    publish_article(&site, cached_second_id, 1);
    harness
        .engine
        .resolve_language(cached_second_id, "warm-cache-second")
        .await
        .expect("resolve the second Article");
    let (seat_gates, seat_tasks) = fill_seven_app_wide_slots(&harness, &site, "/order-seat").await;
    let first_article = format!("/articles/{first_id}");
    let second_viewer = format!("/viewer?articleId={cached_second_id}&page=1");
    let added = harness
        .engine
        .add_listing_selection([
            ListingSelection {
                article_id: first_id,
                redownload: false,
            },
            ListingSelection {
                article_id: cached_second_id,
                redownload: false,
            },
        ])
        .await
        .expect("add fetching then cached jobs together");
    assert_eq!(added.added.len(), 2);
    for added in &added.added {
        let job = wait_for_terminal(&harness.engine, &added.job_id).await;
        assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    }
    let first_arrival = request_arrivals(&site, &first_article)[0];
    let second_arrival = request_arrivals(&site, &second_viewer)[0];
    for gate in seat_gates {
        gate.release();
    }
    for task in seat_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
    }
    assert!(
        first_arrival <= second_arrival,
        "the queue's first job must send its first request first: {first_arrival:?} > {second_arrival:?}"
    );
    assert_eq!(
        request_count(&site, &format!("/articles/{cached_second_id}")),
        1,
        "the second cached job must reuse its metadata"
    );
    harness.engine.shutdown().await;
}

/// 계약 16: Start over로 다시 받는 작업은 캐시를 쓰지 않고 Article 문서를
/// 새로 읽는다.
#[tokio::test]
async fn start_over_refetches_article_metadata_instead_of_using_cache() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let article_id = 9_952_001u64;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.language = Some("日本語".to_string());
    article.slide_urls = vec![site.url(&slide_path)];
    let valid_viewer_html = article.viewer_html();
    site.publish(&article);
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");

    let resolved = harness
        .engine
        .resolve_language(article_id, "cache-before-start-over")
        .await
        .expect("resolve language into cache");
    assert_eq!(resolved, mapped_language("日本語", "ja"));
    assert_eq!(request_count(&site, &article_path), 1);

    // 캐시가 남아 있는 동안 사이트의 Article 문서를 바꾸고 첫 시도를 viewer에서 실패시킨다.
    article.language = Some("한국어".to_string());
    site.serve_html(&article_path, article.article_html());
    site.serve(&viewer_path, TestResponse::status(404));
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(
        request_count(&site, &article_path),
        1,
        "the first attempt must reuse the cached Article metadata"
    );

    // 일반 재시도는 캐시를 그대로 쓸 수 있다.
    harness
        .engine
        .retry_job(&submitted.id)
        .await
        .expect("retry the failed job");
    let retried = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(retried.status, JobStatus::Failed);
    assert_eq!(
        request_count(&site, &article_path),
        1,
        "a normal retry may reuse the cached Article metadata"
    );

    site.serve_html(&viewer_path, valid_viewer_html);
    harness
        .engine
        .start_over_job(&submitted.id)
        .await
        .expect("start over the failed job");
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        request_count(&site, &article_path),
        2,
        "Start over must request the Article document instead of using the cache"
    );
    assert_eq!(
        completed.metadata.expect("completed metadata").language,
        mapped_language("한국어", "ko")
    );
    harness.engine.shutdown().await;
}

/// 계약 16: Start over 전에 보낸 언어 알아보기의 응답이 늦게 도착해도 다시
/// 받는 작업은 그 메타데이터를 쓰지 않고 새로 요청하며, Start over 뒤에 시작한
/// 알아보기가 읽은 메타데이터는 대기 중인 작업이 다시 요청하지 않고 쓴다.
#[tokio::test]
async fn start_over_ignores_metadata_read_before_it_and_reuses_metadata_read_after_it() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let current = harness.engine.settings();
    harness
        .engine
        .update_settings(Settings {
            max_concurrent_jobs: 1,
            ..current
        })
        .await
        .expect("limit concurrent Download Jobs to one");
    let site = harness.site.clone();

    // (1) Start over 전에 시작한 언어 알아보기의 응답을 붙잡아 둔다.
    let article_id = 9_952_011u64;
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let old_article = article_with_slide(&site, article_id, "Before Start Over", "日本語");
    let new_article = article_with_slide(&site, article_id, "After Start Over", "한국어");
    site.serve_html(&article_path, old_article.article_html());
    site.serve(&viewer_path, TestResponse::status(404));
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(request_count(&site, &article_path), 1);

    site.serve_sequence(
        &article_path,
        vec![
            TestResponse::html(old_article.article_html()),
            TestResponse::html(new_article.article_html()),
        ],
    );
    let language_gate = site.hold_response(&article_path);
    let engine = harness.engine.clone();
    let mut language_task = tokio::spawn(async move {
        engine
            .resolve_language(article_id, "before-start-over")
            .await
    });
    wait_for_condition("the held language request reaches the server", || {
        request_count(&site, &article_path) == 2
    })
    .await;

    // 동시 작업 자리를 하나뿐인 작업으로 채운다.
    let blocker_id = 9_952_012u64;
    let blocker = article_with_slide(&site, blocker_id, "Blocker", "中文");
    site.publish(&blocker);
    let blocker_viewer = format!("/viewer?articleId={blocker_id}&page=1");
    let blocker_gate = site.hold_response(&blocker_viewer);
    let blocker_job = submit_one_article(&harness.engine, &article_url(&site, blocker_id)).await;
    wait_for_condition("the blocker holds the only Download Job slot", || {
        request_count(&site, &blocker_viewer) == 1
    })
    .await;

    site.serve_html(&viewer_path, new_article.viewer_html());
    harness
        .engine
        .start_over_job(&submitted.id)
        .await
        .expect("start over the failed job while the only slot is busy");
    let snapshot = harness.engine.snapshot();
    let waiting = snapshot
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("restarted job in snapshot");
    assert_eq!(
        waiting.status,
        JobStatus::Queued,
        "Start over must wait for the occupied slot"
    );
    assert_eq!(
        request_count(&site, &article_path),
        2,
        "the queued job must not start before a slot frees"
    );

    language_gate.release();
    let language = tokio::time::timeout(Duration::from_secs(5), &mut language_task)
        .await
        .expect("the held language request finishes")
        .expect("join language request")
        .expect("language resolution started before Start over still succeeds");
    assert_eq!(language, mapped_language("日本語", "ja"));

    blocker_gate.release();
    let blocker_done = wait_for_terminal(&harness.engine, &blocker_job.id).await;
    assert_eq!(
        blocker_done.status,
        JobStatus::Completed,
        "{:?}",
        blocker_done.error
    );
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        request_count(&site, &article_path),
        3,
        "Start over must request the Article document again instead of using metadata read before it"
    );
    let metadata = completed.metadata.expect("completed metadata");
    assert_eq!(metadata.title, "After Start Over");
    assert_eq!(metadata.language, mapped_language("한국어", "ko"));

    // (2) Start over 뒤에 시작한 언어 알아보기가 읽은 메타데이터는 대기 중인
    // 작업이 다시 요청하지 않고 쓴다.
    let reuse_id = 9_952_021u64;
    let reuse_path = format!("/articles/{reuse_id}");
    let reuse_viewer = format!("/viewer?articleId={reuse_id}&page=1");
    let old_reuse = article_with_slide(&site, reuse_id, "Old Reuse Title", "日本語");
    let new_reuse = article_with_slide(&site, reuse_id, "New Reuse Title", "한국어");
    site.serve_html(&reuse_path, old_reuse.article_html());
    site.serve(&reuse_viewer, TestResponse::status(404));
    let reuse_submitted = submit_one_article(&harness.engine, &article_url(&site, reuse_id)).await;
    let reuse_failed = wait_for_terminal(&harness.engine, &reuse_submitted.id).await;
    assert_eq!(reuse_failed.status, JobStatus::Failed);
    assert_eq!(request_count(&site, &reuse_path), 1);

    site.serve_html(&reuse_path, new_reuse.article_html());
    site.serve_html(&reuse_viewer, new_reuse.viewer_html());
    let second_blocker_id = 9_952_022u64;
    let second_blocker = article_with_slide(&site, second_blocker_id, "Second Blocker", "中文");
    site.publish(&second_blocker);
    let second_blocker_viewer = format!("/viewer?articleId={second_blocker_id}&page=1");
    let second_blocker_gate = site.hold_response(&second_blocker_viewer);
    let second_blocker_job =
        submit_one_article(&harness.engine, &article_url(&site, second_blocker_id)).await;
    wait_for_condition(
        "the second blocker holds the only Download Job slot",
        || request_count(&site, &second_blocker_viewer) == 1,
    )
    .await;

    harness
        .engine
        .start_over_job(&reuse_submitted.id)
        .await
        .expect("start over the second failed job while the only slot is busy");
    let snapshot = harness.engine.snapshot();
    let waiting = snapshot
        .jobs
        .iter()
        .find(|job| job.id == reuse_submitted.id)
        .expect("restarted job in snapshot");
    assert_eq!(waiting.status, JobStatus::Queued);

    let resolved_after = harness
        .engine
        .resolve_language(reuse_id, "after-start-over")
        .await
        .expect("resolve language after Start over");
    assert_eq!(resolved_after, mapped_language("한국어", "ko"));
    assert_eq!(
        request_count(&site, &reuse_path),
        2,
        "a language resolution started after Start over must request the new Article document"
    );

    second_blocker_gate.release();
    let second_blocker_done = wait_for_terminal(&harness.engine, &second_blocker_job.id).await;
    assert_eq!(
        second_blocker_done.status,
        JobStatus::Completed,
        "{:?}",
        second_blocker_done.error
    );
    let reuse_completed = wait_for_terminal(&harness.engine, &reuse_submitted.id).await;
    assert_eq!(
        reuse_completed.status,
        JobStatus::Completed,
        "{:?}",
        reuse_completed.error
    );
    assert_eq!(
        request_count(&site, &reuse_path),
        2,
        "the queued job must reuse metadata read by a language resolution started after Start over"
    );
    let metadata = reuse_completed.metadata.expect("completed metadata");
    assert_eq!(metadata.title, "New Reuse Title");
    assert_eq!(metadata.language, mapped_language("한국어", "ko"));
    harness.engine.shutdown().await;
}

/// 계약 14·16: 보류 중에 시작한 언어 확인의 첫 요청이 Start over 뒤에 나가면
/// 그 요청이 읽은 메타데이터를 저장하고, 대기 중인 작업은 다시 요청하지 않는다.
#[tokio::test]
async fn start_over_during_hold_reuses_metadata_from_request_sent_after_hold_release() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let current = harness.engine.settings();
    harness
        .engine
        .update_settings(Settings {
            max_concurrent_jobs: 1,
            ..current
        })
        .await
        .expect("limit concurrent Download Jobs to one");
    let site = harness.site.clone();

    let article_id = 9_952_031u64;
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let old_article = article_with_slide(&site, article_id, "Held Before Start Over", "日本語");
    let new_article = article_with_slide(&site, article_id, "Held After Start Over", "한국어");
    site.serve_html(&article_path, old_article.article_html());
    site.serve(&viewer_path, TestResponse::status(404));
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(request_count(&site, &article_path), 1);

    site.serve_html(&article_path, new_article.article_html());
    site.serve_html(&viewer_path, new_article.viewer_html());

    // 작업 자리를 붙잡아 Start over한 작업이 확인보다 먼저 시작하지 않게 한다.
    let blocker_id = 9_952_032u64;
    let blocker = article_with_slide(&site, blocker_id, "Hold Slot Blocker", "中文");
    site.publish(&blocker);
    let blocker_viewer = format!("/viewer?articleId={blocker_id}&page=1");
    let blocker_gate = site.hold_response(&blocker_viewer);
    let blocker_job = submit_one_article(&harness.engine, &article_url(&site, blocker_id)).await;
    wait_for_condition("the blocker holds the only Download Job slot", || {
        request_count(&site, &blocker_viewer) == 1
    })
    .await;

    // 다른 확인이 챌린지를 받아 앱 전체 보류를 만든다.
    let hold_id = 9_952_033u64;
    publish_with_language(&site, hold_id, "中文");
    let hold_path = format!("/articles/{hold_id}");
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.challenge_path_next(&hold_path, 1);
    let engine = harness.engine.clone();
    let mut hold_task =
        tokio::spawn(async move { engine.resolve_language(hold_id, "hold-trigger").await });
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    // 보류 중에 확인을 시작하고, 그 작품을 Start over한다.
    let engine = harness.engine.clone();
    let mut held_resolution = tokio::spawn(async move {
        engine
            .resolve_language(article_id, "held-before-start-over")
            .await
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        request_count(&site, &article_path),
        1,
        "the held language request must not reach the server before the hold clears"
    );

    harness
        .engine
        .start_over_job(&submitted.id)
        .await
        .expect("start over the failed job during the hold");
    let snapshot = harness.engine.snapshot();
    let waiting = snapshot
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("restarted job in snapshot");
    assert_eq!(
        waiting.status,
        JobStatus::Queued,
        "Start over must wait for the occupied slot"
    );
    assert_eq!(
        request_count(&site, &article_path),
        1,
        "the held request has not been sent yet"
    );

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let language = tokio::time::timeout(Duration::from_secs(5), &mut held_resolution)
        .await
        .expect("the held language resolution finishes after the hold clears")
        .expect("join held language request")
        .expect("language resolution after hold release");
    assert_eq!(language, mapped_language("한국어", "ko"));
    assert_eq!(
        request_count(&site, &article_path),
        2,
        "the language request must be sent once after Start over"
    );
    let hold_language = tokio::time::timeout(Duration::from_secs(5), &mut hold_task)
        .await
        .expect("the hold-triggering resolution finishes")
        .expect("join hold-triggering language request")
        .expect("hold-triggering resolution");
    assert_eq!(hold_language, mapped_language("中文", "zh"));

    blocker_gate.release();
    let blocker_done = wait_for_terminal(&harness.engine, &blocker_job.id).await;
    assert_eq!(
        blocker_done.status,
        JobStatus::Completed,
        "{:?}",
        blocker_done.error
    );
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        request_count(&site, &article_path),
        2,
        "the queued job must reuse metadata read by a language request sent after Start over"
    );
    let metadata = completed.metadata.expect("completed metadata");
    assert_eq!(metadata.title, "Held After Start Over");
    assert_eq!(metadata.language, mapped_language("한국어", "ko"));
    harness.engine.shutdown().await;
}

/// 계약 1·9: 문서에 언어가 없으면 실패가 아니라 `missing`이고, 한 작품을
/// 알아보지 못해도 다른 작품의 알아보기는 계속된다.
#[tokio::test]
async fn missing_language_is_a_result_and_one_failure_does_not_stop_other_resolutions() {
    let harness = EngineHarness::start().await;
    let site = harness.site.clone();

    let missing_id = 9_953_001u64;
    let mut missing = TestArticle::new(missing_id);
    missing.language = None;
    site.publish(&missing);
    assert_eq!(
        harness
            .engine
            .resolve_language(missing_id, "missing-language")
            .await
            .expect("a document without a language is a normal result"),
        Language::Missing
    );

    let broken_id = 9_953_002u64;
    site.serve_html(
        &format!("/articles/{broken_id}"),
        format!(
            "<!DOCTYPE html><html><body><main><div id=\"article-details\">\
             <h1>Broken Metadata</h1><img src=\"/covers/{broken_id}.webp\"/></div></main></body></html>"
        ),
    );
    let error = harness
        .engine
        .resolve_language(broken_id, "broken-language")
        .await
        .expect_err("a missing metadata block is a layout failure");
    assert_eq!(error.code, ErrorCode::SiteLayoutChanged, "{error:?}");

    let good_id = 9_953_003u64;
    publish_with_language(&site, good_id, "English");
    assert_eq!(
        harness
            .engine
            .resolve_language(good_id, "good-language")
            .await
            .expect("another resolution still succeeds after a failure"),
        mapped_language("English", "en")
    );
    harness.engine.shutdown().await;
}

/// 계약 8·13: 등록 전에 온 취소와 응답을 기다리는 중의 취소는 바로 거부되고,
/// 취소한 요청의 문서는 캐시하지 않는다. 모르는 요청 ID 취소는 다른 요청을
/// 취소하지 않는다.
#[tokio::test]
async fn cancelling_language_resolution_before_registration_or_during_response_rejects_without_caching(
) {
    let harness = EngineHarness::start().await;
    let site = harness.site.clone();
    let article_id = 9_954_001u64;
    publish_with_language(&site, article_id, "日本語");
    let path = format!("/articles/{article_id}");

    harness
        .engine
        .cancel_resolve_language("early-language-cancel");
    let error = harness
        .engine
        .resolve_language(article_id, "early-language-cancel")
        .await
        .expect_err("a cancellation received before registration rejects immediately");
    assert_eq!(error.code, ErrorCode::InternalError);
    assert!(
        error.message.to_lowercase().contains("cancel"),
        "cancelled message: {}",
        error.message
    );
    assert_eq!(request_count(&site, &path), 0);
    let snapshot = harness.engine.snapshot();
    assert_eq!(snapshot.hold, None);
    assert!(snapshot.jobs.is_empty());

    let gate = site.hold_response(&path);
    let engine = harness.engine.clone();
    let mut task = tokio::spawn(async move {
        engine
            .resolve_language(article_id, "held-language-response")
            .await
    });
    wait_for_condition("the held language request reaches the server", || {
        request_count(&site, &path) == 1
    })
    .await;
    let before = harness.engine.snapshot();
    harness
        .engine
        .cancel_resolve_language("no-such-language-request");
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(
        !task.is_finished(),
        "cancelling an unknown request id must not cancel the in-flight language request"
    );
    harness
        .engine
        .cancel_resolve_language("held-language-response");
    let error = tokio::time::timeout(Duration::from_secs(2), &mut task)
        .await
        .expect("cancelling a held language response must reject promptly")
        .expect("join language request")
        .expect_err("cancelled language request");
    assert_eq!(error.code, ErrorCode::InternalError);
    assert!(
        error.message.to_lowercase().contains("cancel"),
        "cancelled message: {}",
        error.message
    );
    gate.release();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.engine.snapshot(),
        before,
        "a late language response after cancellation must not change the snapshot"
    );
    assert_eq!(request_count(&site, &path), 1);

    let language = harness
        .engine
        .resolve_language(article_id, "after-cancelled-language")
        .await
        .expect("resolve after cancellation");
    assert_eq!(language, mapped_language("日本語", "ja"));
    assert_eq!(
        request_count(&site, &path),
        2,
        "a cancelled request's document must not be reused from the cache"
    );
    harness.engine.shutdown().await;
}

/// 계약 11: 언어 알아보기가 챌린지를 받으면 다운로드와 같은 보류를 쓰고,
/// 세션을 설치하면 저절로 이어서 언어를 돌려준다.
#[tokio::test]
async fn a_challenged_language_resolution_uses_the_shared_hold_and_resumes_after_verification() {
    let harness = EngineHarness::start().await;
    let site = harness.site.clone();
    let article_id = 9_955_001u64;
    publish_with_language(&site, article_id, "日本語");
    let path = format!("/articles/{article_id}");
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.challenge_path_next(&path, 1);

    let engine = harness.engine.clone();
    let mut task = tokio::spawn(async move {
        engine
            .resolve_language(article_id, "challenged-language")
            .await
    });
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    assert!(held.jobs.is_empty());
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(
        harness.clearance.received_urls(),
        vec![Url::parse(&site.url(&path)).expect("valid Article URL")],
        "the provider receives the challenged Article URL"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(
        request_count(&site, &path),
        1,
        "no new language request is sent while the clearance hold is active"
    );

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let language = tokio::time::timeout(Duration::from_secs(5), &mut task)
        .await
        .expect("the language resolution must resume after the session is installed")
        .expect("join language request")
        .expect("resumed language resolution");
    assert_eq!(language, mapped_language("日本語", "ja"));
    assert_eq!(request_count(&site, &path), 2);
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

/// 계약 8·13: 보류를 기다리는 언어 알아보기는 취소하면 바로 거부되고 다시
/// 요청하지 않는다. 응답을 기다리는 알아보기가 있어도 `shutdown`은 기다리지
/// 않는다.
#[tokio::test]
async fn cancelling_a_language_resolution_waiting_on_a_hold_and_shutdown_are_immediate() {
    {
        let harness = EngineHarness::start().await;
        let site = harness.site.clone();
        let article_id = 9_955_011u64;
        publish_with_language(&site, article_id, "日本語");
        let path = format!("/articles/{article_id}");
        site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
        site.challenge_path_next(&path, 1);

        let engine = harness.engine.clone();
        let mut task = tokio::spawn(async move {
            engine
                .resolve_language(article_id, "cancel-language-hold")
                .await
        });
        wait_for_hold(&harness.engine, |hold| {
            hold == Some(QueueHold::ClearanceRequired { rejected: false })
        })
        .await;
        harness
            .engine
            .cancel_resolve_language("cancel-language-hold");
        let error = tokio::time::timeout(Duration::from_secs(2), &mut task)
            .await
            .expect("cancelling a held language resolution must reject promptly")
            .expect("join language request")
            .expect_err("cancelled language request");
        assert_eq!(error.code, ErrorCode::InternalError);
        assert!(
            error.message.to_lowercase().contains("cancel"),
            "cancelled message: {}",
            error.message
        );
        install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
        wait_for_hold(&harness.engine, |hold| hold.is_none()).await;
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            request_count(&site, &path),
            1,
            "a cancelled language resolution must not be retried after the hold is released"
        );
        assert_eq!(harness.engine.snapshot().hold, None);
        assert!(harness.engine.snapshot().jobs.is_empty());
        harness.engine.shutdown().await;
    }

    {
        let harness = EngineHarness::start().await;
        let site = harness.site.clone();
        let article_id = 9_955_012u64;
        publish_with_language(&site, article_id, "日本語");
        let path = format!("/articles/{article_id}");
        let gate = site.hold_response(&path);
        let engine = harness.engine.clone();
        let mut task = tokio::spawn(async move {
            engine
                .resolve_language(article_id, "shutdown-language-response")
                .await
        });
        wait_for_condition("the held language request reaches the server", || {
            request_count(&site, &path) == 1
        })
        .await;

        tokio::time::timeout(Duration::from_millis(700), harness.engine.shutdown())
            .await
            .expect("shutdown must not wait for a slow language HTTP response");
        let error = tokio::time::timeout(Duration::from_millis(500), &mut task)
            .await
            .expect("a language request must end at shutdown")
            .expect("join language request")
            .expect_err("shutdown must reject the language request");
        assert_eq!(error.code, ErrorCode::InternalError);
        gate.release();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(harness.engine.snapshot().jobs.is_empty());
    }
}

/// 계약 13: 언어 알아보기가 성공·실패·취소되어도 진행 중인 **Download Job**의
/// 상태와 진행률은 바뀌지 않고, 남은 **Slide** 응답을 풀면 작업이 끝난다.
#[tokio::test]
async fn language_resolution_outcomes_leave_an_in_progress_job_unchanged() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_slide_limit(&harness.engine, 1).await;
    let site = harness.site.clone();
    let article_id = 9_960_001u64;
    let paths = publish_article(&site, article_id, 3);
    let article_path = format!("/articles/{article_id}");
    let slide_gate = site.hold_response(&paths[2]);

    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 2
            && job.progress.total == Some(3)
    })
    .await;
    wait_for_condition("the remaining Slide response is held", || {
        request_count(&site, &paths[2]) == 1
    })
    .await;
    let before = harness
        .engine
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == submitted.id)
        .expect("in-progress Download Job");
    assert_eq!(before.status, JobStatus::Downloading);
    assert_eq!(before.progress.completed, 2);
    assert_eq!(before.progress.total, Some(3));

    let mut updated_article = TestArticle::new(article_id);
    updated_article.language = Some("日本語".to_string());
    updated_article.slide_urls = paths.iter().map(|path| site.url(path)).collect();

    site.serve_html(
        &article_path,
        format!(
            "<!DOCTYPE html><html><body><main><div id=\"article-details\">\
             <h1>Broken Metadata</h1><img src=\"/covers/{article_id}.webp\"/></div></main></body></html>"
        ),
    );
    let error = harness
        .engine
        .resolve_language(article_id, "job-isolation-failure")
        .await
        .expect_err("a missing metadata block is a layout failure");
    assert_eq!(error.code, ErrorCode::SiteLayoutChanged, "{error:?}");
    assert_job_unchanged(
        &harness.engine,
        &submitted.id,
        &before,
        "a failed language resolution",
    );

    site.serve_html(&article_path, updated_article.article_html());
    let article_requests = request_count(&site, &article_path);
    let language_gate = site.hold_response(&article_path);
    let engine = harness.engine.clone();
    let mut task = tokio::spawn(async move {
        engine
            .resolve_language(article_id, "job-isolation-cancel")
            .await
    });
    wait_for_condition("the held language request reaches the server", || {
        request_count(&site, &article_path) == article_requests + 1
    })
    .await;
    harness
        .engine
        .cancel_resolve_language("job-isolation-cancel");
    let error = tokio::time::timeout(Duration::from_secs(2), &mut task)
        .await
        .expect("cancelling the language request must reject promptly")
        .expect("join language request")
        .expect_err("cancelled language request");
    assert_eq!(error.code, ErrorCode::InternalError);
    assert!(
        error.message.to_lowercase().contains("cancel"),
        "cancelled message: {}",
        error.message
    );
    assert_job_unchanged(
        &harness.engine,
        &submitted.id,
        &before,
        "a cancelled language resolution",
    );
    language_gate.release();
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_job_unchanged(
        &harness.engine,
        &submitted.id,
        &before,
        "a late language response after cancellation",
    );

    site.serve_html(&article_path, updated_article.article_html());
    assert_eq!(
        harness
            .engine
            .resolve_language(article_id, "job-isolation-success")
            .await
            .expect("resolve language while the Download Job is in progress"),
        mapped_language("日本語", "ja")
    );
    assert_job_unchanged(
        &harness.engine,
        &submitted.id,
        &before,
        "a successful language resolution",
    );

    slide_gate.release();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 3);
    assert_eq!(completed.progress.total, Some(3));
    assert_eq!(
        completed.metadata.expect("completed metadata").language,
        mapped_language("中文", "zh")
    );
    harness.engine.shutdown().await;
}

/// 계약 11·#46 계약 1·4·10: 알아보기의 `429` 대기는 그 요청 ID로 표시되고,
/// 대기가 끝나면 저절로 다시 보낸다. 대기하는 동안 요청 자리를 차지하지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rate_limited_language_resolution_shows_its_request_id_retries_and_releases_its_slot() {
    let policy = RetryPolicy {
        rate_limit_retry_initial_delay: Duration::from_millis(10),
        response_retry_initial_delay: Duration::from_millis(10),
        ..fast_response_retry_policy()
    };
    let harness = EngineHarness::start_with_policy(Duration::from_secs(2), policy).await;
    let site = harness.site.clone();
    let other = TestSite::start().await;
    let article_id = 9_956_001u64;
    publish_with_language(&site, article_id, "日本語");
    let path = format!("/articles/{article_id}");
    site.serve_sequence(
        &path,
        vec![TestResponse::status(429).with_header("retry-after", "1")],
    );

    let (gates, hold_tasks) =
        fill_seven_app_wide_slots(&harness, &site, "/language-slot-hold").await;

    let engine = harness.engine.clone();
    let mut resolve_task = tokio::spawn(async move {
        engine
            .resolve_language(article_id, "resolve-rate-wait")
            .await
    });
    let waiting = wait_for_snapshot(
        &harness.engine,
        "the language resolution's 429 wait",
        |snapshot| {
            snapshot.rate_limit.as_ref().is_some_and(|rate_limit| {
                rate_limit
                    .resolves
                    .iter()
                    .any(|wait| wait.request_id == "resolve-rate-wait")
            })
        },
    )
    .await;
    let rate_limit = waiting.rate_limit.as_ref().expect("rate limit state");
    assert!(rate_limit.jobs.is_empty());
    assert!(rate_limit.listings.is_empty());
    assert!(
        rate_limit
            .resolves
            .iter()
            .any(|wait| wait.request_id == "resolve-rate-wait"),
        "the screen must identify the waiting language request by its request id"
    );

    other.serve(
        "/other-during-language-wait",
        TestResponse::bytes(b"other".to_vec()),
    );
    let other_url = Url::parse(&other.url("/other-during-language-wait")).expect("other URL");
    let other_response = tokio::time::timeout(
        Duration::from_millis(800),
        harness.transport.fetch(SiteRequest::document(other_url)),
    )
    .await
    .expect("a request on another server uses the seat freed by the 429 wait")
    .result
    .expect("other server response");
    assert_eq!(other_response.bytes, b"other");

    let language = tokio::time::timeout(Duration::from_secs(5), &mut resolve_task)
        .await
        .expect("the language request resumes after the 429 wait")
        .expect("join language request")
        .expect("rate-limited language resolution");
    assert_eq!(language, mapped_language("日本語", "ja"));
    assert_eq!(
        request_count(&site, &path),
        2,
        "the language request retries once after the 429 wait"
    );
    for gate in gates {
        gate.release();
    }
    for task in hold_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
    }
    harness.engine.shutdown().await;
}

/// 계약 14·15: 알아보기로 읽은 메타데이터는 한 시간 동안 다시 알아보거나
/// Download Job이 시작할 때 재사용하고, 한 시간이 지나면 새로 요청한다.
/// 캐시를 쓴 작업의 결과물·Metadata Sidecar·저장된 작업 정보는 새로 읽은
/// 메타데이터와 같다.
#[tokio::test]
async fn article_metadata_cache_lasts_one_hour_and_reused_job_matches_fresh_metadata() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = harness.site.clone();

    // 다시 알아보기의 유효 시간과 만료 뒤 새 요청.
    let validity_id = 9_957_001u64;
    let mut validity = publish_with_language(&site, validity_id, "中文");
    let validity_path = format!("/articles/{validity_id}");
    assert_eq!(
        harness
            .engine
            .resolve_language(validity_id, "cache-window-1")
            .await
            .expect("resolve before the hour"),
        mapped_language("中文", "zh")
    );
    advance_clock(Duration::from_secs(59 * 60)).await;
    assert_eq!(
        harness
            .engine
            .resolve_language(validity_id, "cache-window-2")
            .await
            .expect("resolve within the hour"),
        mapped_language("中文", "zh")
    );
    assert_eq!(
        request_count(&site, &validity_path),
        1,
        "a second resolution within one hour must not request the Article again"
    );
    validity.language = Some("日本語".to_string());
    site.serve_html(&validity_path, validity.article_html());
    advance_clock(Duration::from_secs(2 * 60)).await;
    assert_eq!(
        harness
            .engine
            .resolve_language(validity_id, "cache-window-3")
            .await
            .expect("resolve after the hour"),
        mapped_language("日本語", "ja")
    );
    assert_eq!(
        request_count(&site, &validity_path),
        2,
        "a resolution after one hour must request the Article again"
    );

    // 캐시를 쓴 Download Job의 메타데이터·결과물·Sidecar.
    let cached_id = 9_957_002u64;
    let mut cached = TestArticle::new(cached_id);
    cached.title = "Cached Metadata Output".to_string();
    cached.artists = vec![(11, "Cache Artist".to_string())];
    cached.tags = vec![(22, "Cache Tag".to_string())];
    cached.language = Some("Español".to_string());
    cached.category = Some((33, "Cache Category".to_string()));
    let cached_slide = format!("/cdn/{cached_id}/1.webp");
    site.serve(&cached_slide, TestResponse::bytes(VALID_WEBP.to_vec()));
    cached.slide_urls = vec![site.url(&cached_slide)];
    site.publish(&cached);
    let cached_path = format!("/articles/{cached_id}");
    assert_eq!(
        harness
            .engine
            .resolve_language(cached_id, "cache-job-warm")
            .await
            .expect("resolve the cached Article"),
        mapped_language("Español", "es")
    );
    advance_clock(Duration::from_secs(59 * 60)).await;
    let submitted = submit_one_article(&harness.engine, &article_url(&site, cached_id)).await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        request_count(&site, &cached_path),
        1,
        "a Download Job started within one hour must reuse the cached Article metadata"
    );
    let expected = ArticleMetadata {
        article_id: cached_id,
        title: "Cached Metadata Output".to_string(),
        artists: vec![TagRef {
            id: 11,
            name: "Cache Artist".to_string(),
        }],
        groups: Vec::new(),
        parodies: Vec::new(),
        characters: Vec::new(),
        tags: vec![TagRef {
            id: 22,
            name: "Cache Tag".to_string(),
        }],
        language: mapped_language("Español", "es"),
        category: Some(TagRef {
            id: 33,
            name: "Cache Category".to_string(),
        }),
        cover_url: Url::parse(&site.url(&format!("/covers/{cached_id}.webp")))
            .expect("valid cover URL"),
    };
    assert_eq!(completed.metadata.as_ref(), Some(&expected));
    let stored = harness
        .engine
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == submitted.id)
        .expect("stored job in snapshot");
    assert_eq!(stored.metadata.as_ref(), Some(&expected));
    let output_folder = completed.output_folder.expect("folder output");
    let comic_info = std::fs::read_to_string(output_folder.join("ComicInfo.xml"))
        .expect("ComicInfo.xml sidecar");
    assert!(
        comic_info.contains("<Title>Cached Metadata Output</Title>"),
        "{comic_info}"
    );
    assert!(
        comic_info.contains("<LanguageISO>es</LanguageISO>"),
        "{comic_info}"
    );
    let info: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(output_folder.join("info.json")).expect("info.json sidecar"),
    )
    .expect("valid info.json");
    assert_eq!(info["articleId"], serde_json::json!(cached_id));
    assert_eq!(info["title"], serde_json::json!("Cached Metadata Output"));
    assert_eq!(info["language"]["name"], serde_json::json!("Español"));
    assert_eq!(info["language"]["code"], serde_json::json!("es"));
    assert_eq!(info["slideCount"], serde_json::json!(1));
    assert_eq!(
        info["sourceUrl"],
        serde_json::json!(article_url(&site, cached_id))
    );

    // 한 시간이 지난 뒤 시작한 Download Job은 Article 문서를 새로 요청한다.
    let expired_id = 9_957_003u64;
    let mut expired = TestArticle::new(expired_id);
    expired.language = Some("中文".to_string());
    let expired_slide = format!("/cdn/{expired_id}/1.webp");
    site.serve(&expired_slide, TestResponse::bytes(VALID_WEBP.to_vec()));
    expired.slide_urls = vec![site.url(&expired_slide)];
    site.publish(&expired);
    let expired_path = format!("/articles/{expired_id}");
    harness
        .engine
        .resolve_language(expired_id, "cache-job-expiry-warm")
        .await
        .expect("resolve before expiry");
    expired.language = Some("日本語".to_string());
    site.serve_html(&expired_path, expired.article_html());
    advance_clock(Duration::from_secs(60 * 60 + 1)).await;
    let submitted = submit_one_article(&harness.engine, &article_url(&site, expired_id)).await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        request_count(&site, &expired_path),
        2,
        "a Download Job started after one hour must request the Article again"
    );
    assert_eq!(
        completed.metadata.expect("completed metadata").language,
        mapped_language("日本語", "ja")
    );
    harness.engine.shutdown().await;
}

/// 계약 11: 연결 실패 보류(`NetworkBlocked`)는 언어 알아보기에도 걸리고,
/// 확인 요청이 연결을 되찾으면 알아보기를 이어서 언어를 돌려준다.
#[tokio::test]
async fn an_unreachable_language_resolution_uses_the_network_hold_and_resumes_after_probes() {
    let harness = GateHarness::start(Duration::from_millis(30)).await;
    let article_id = 9_959_001u64;
    publish_with_language(&harness.site, article_id, "日本語");
    let path = format!("/articles/{article_id}");

    let engine = harness.engine.clone();
    let mut task = tokio::spawn(async move {
        engine
            .resolve_language(article_id, "network-hold-language")
            .await
    });
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;
    assert!(held.jobs.is_empty());
    assert_eq!(harness.clearance.calls(), 0);
    assert!(
        harness.gate.fetches.load(Ordering::SeqCst) >= 1,
        "the language request attempted the network"
    );
    assert!(
        harness.site.request_paths().is_empty(),
        "the failed connection never reached the site"
    );
    wait_for_condition("a language resolution connection probe", || {
        harness.gate.probes.load(Ordering::SeqCst) >= 1
    })
    .await;

    harness.gate.recover();
    let language = tokio::time::timeout(STALL_TIMEOUT, &mut task)
        .await
        .expect("the language resolution must resume after the connection recovers")
        .expect("join language request")
        .expect("resumed language resolution");
    assert_eq!(language, mapped_language("日本語", "ja"));
    assert_eq!(harness.engine.snapshot().hold, None);
    let paths = harness.site.request_paths();
    assert!(
        !paths.is_empty() && paths.iter().all(|requested| requested == &path),
        "the resumed request must be the waiting Article URL: {paths:?}"
    );
    harness.engine.shutdown().await;
}

/// 계약 7·#15 계약 4·9: 여러 작품을 각각 알아보라고 불러도 서버가 동시에 받는
/// 알아보기 요청은 2개를 넘지 않는다. 언어 알아보기도 앱 전체 요청 자리에 들고,
/// 기다리는 알아보기가 여럿 있어도 다른 종류의 요청이 자리를 얻는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn language_resolutions_share_app_wide_slots_without_starving_other_requests() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let other = TestSite::start().await;
    let mut resolve_gates = Vec::new();
    let resolve_ids = [
        9_958_001u64,
        9_958_002,
        9_958_003,
        9_958_004,
        9_958_005,
        9_958_006,
    ];
    for &article_id in &resolve_ids {
        publish_with_language(&site, article_id, "日本語");
        resolve_gates.push(site.hold_response(&format!("/articles/{article_id}")));
    }
    let mut resolve_tasks = Vec::new();
    for (index, &article_id) in resolve_ids.iter().enumerate() {
        let engine = harness.engine.clone();
        let request_id = format!("slot-resolve-{index}");
        resolve_tasks.push(tokio::spawn(async move {
            engine.resolve_language(article_id, &request_id).await
        }));
    }
    wait_for_condition("two language requests reach the server", || {
        site.active_requests() == 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    let language_requests = |site: &TestSite| {
        site.request_paths()
            .into_iter()
            .filter(|path| path.starts_with("/articles/"))
            .count()
    };
    assert_eq!(
        language_requests(&site),
        2,
        "only two language requests may run while six are waiting"
    );
    let active_at_server = site.max_active_requests();
    let requested = resolve_ids
        .iter()
        .filter(|article_id| request_count(&site, &format!("/articles/{article_id}")) == 1)
        .count();
    assert_eq!(
        requested, 2,
        "only two language requests may reach the server while both are held"
    );
    assert_eq!(
        active_at_server, 2,
        "the server must not see more than two simultaneous language requests"
    );

    // 남은 여섯 자리를 다른 요청으로 채우면 앱 전체 한도에 언어 알아보기가 포함된다.
    let mut filler_gates = Vec::new();
    let mut filler_tasks = Vec::new();
    for index in 0..6 {
        let path = format!("/slot-filler-{index}");
        other.serve(&path, TestResponse::bytes(b"fill".to_vec()));
        filler_gates.push(other.hold_response(&path));
        let transport = harness.transport.clone();
        let url = Url::parse(&other.url(&path)).expect("valid filler URL");
        filler_tasks.push(tokio::spawn(async move {
            transport.fetch(SiteRequest::document(url)).await
        }));
    }
    wait_for_condition("six filler documents fill the remaining seats", || {
        other.active_requests() == 6
    })
    .await;

    let listing_path = "/artists/100001";
    site.serve(listing_path, TestResponse::html(ARTIST_FIXTURE));
    let listing_gate = site.hold_response(listing_path);
    let engine = harness.engine.clone();
    let listing_url = site.url(listing_path);
    let listing_task = tokio::spawn(async move {
        engine
            .load_listing(&listing_url, "slot-listing", None)
            .await
    });
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        request_count(&site, listing_path),
        0,
        "with two language resolutions counted, all eight app-wide seats are full"
    );

    filler_gates.remove(0).release();
    wait_for_condition(
        "the waiting Listing takes the freed seat instead of another language request",
        || request_count(&site, listing_path) == 1,
    )
    .await;
    assert_eq!(
        language_requests(&site),
        2,
        "a third language request stays capped at two while another kind is waiting"
    );

    for gate in resolve_gates {
        gate.release();
    }
    listing_gate.release();
    for gate in filler_gates {
        gate.release();
    }
    let mut languages = Vec::new();
    for task in resolve_tasks {
        languages.push(
            tokio::time::timeout(Duration::from_secs(5), task)
                .await
                .expect("language request finishes after the gates release")
                .expect("join language request")
                .expect("resolve language"),
        );
    }
    let expected = mapped_language("日本語", "ja");
    assert!(
        languages.iter().all(|language| language == &expected),
        "every resolve returns the Article's language: {languages:?}"
    );
    tokio::time::timeout(Duration::from_secs(5), listing_task)
        .await
        .expect("Listing finishes")
        .expect("join Listing")
        .expect("Listing parses");
    for task in filler_tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task).await;
    }
    harness.engine.shutdown().await;
}
