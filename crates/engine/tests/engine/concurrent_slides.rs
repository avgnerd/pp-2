//! 한 작업이 여러 **Slide**를 동시에 받는 동작(#15)의 통합 시험.

use std::sync::Arc;
use std::time::Duration;

use hentaipaw_engine::{
    ErrorCode, FetchOutcome, JobStatus, ListingSelection, QueueHold, Settings, SiteRequest,
    SiteTransport, TransportError, Url,
};
use tokio::task::JoinHandle;

use crate::support::{
    article_url, publish_article, request_count, save_slide_limit, slide_facts, staging_folder,
    submit_one_article, wait_for_condition, wait_for_hold, wait_for_terminal, EngineHarness,
    ResponseGate, TestArticle, TestResponse, TestSite, VALID_WEBP,
};

fn staging_snapshot(path: &std::path::Path) -> Vec<(String, Vec<u8>)> {
    let mut files = std::fs::read_dir(path)
        .expect("read staging folder")
        .map(|entry| {
            let entry = entry.expect("read staging entry");
            let name = entry.file_name().to_string_lossy().into_owned();
            (
                name,
                std::fs::read(entry.path()).expect("read staging file"),
            )
        })
        .collect::<Vec<_>>();
    files.sort_by(|left, right| left.0.cmp(&right.0));
    files
}

fn spawn_held_documents(
    site: &TestSite,
    transport: &Arc<hentaipaw_engine::ReqwestSiteTransport>,
    paths: &[String],
) -> (Vec<ResponseGate>, Vec<JoinHandle<FetchOutcome>>) {
    let mut gates = Vec::new();
    let mut tasks = Vec::new();
    for path in paths {
        site.serve(path, TestResponse::bytes(b"hold".to_vec()));
        gates.push(site.hold_response(path));
        let transport = transport.clone();
        let url = Url::parse(&site.url(path)).expect("valid local URL");
        tasks.push(tokio::spawn(async move {
            transport.fetch(SiteRequest::document(url)).await
        }));
    }
    (gates, tasks)
}

async fn release_held_documents(gates: Vec<ResponseGate>, tasks: Vec<JoinHandle<FetchOutcome>>) {
    for gate in gates {
        gate.release();
    }
    for task in tasks {
        let _ = tokio::time::timeout(Duration::from_secs(3), task)
            .await
            .expect("held request finishes");
    }
}

/// 동작 1: 기본값 4에서 한 작업의 앞 Slide 네 개가 함께 나가고 다섯 번째는
/// 나가지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_job_starts_at_most_the_default_four_slides_together() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let article_id = 9_950_001u64;
    let paths = publish_article(&site, article_id, 5);
    let gates: Vec<ResponseGate> = paths.iter().map(|path| site.hold_response(path)).collect();

    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_condition("the first four Slides", || {
        paths[..4]
            .iter()
            .all(|path| request_count(&site, path) == 1)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(request_count(&site, &paths[0]), 1);
    assert_eq!(request_count(&site, &paths[1]), 1);
    assert_eq!(request_count(&site, &paths[2]), 1);
    assert_eq!(request_count(&site, &paths[3]), 1);
    assert_eq!(
        request_count(&site, &paths[4]),
        0,
        "the fifth Slide must wait while the first four are in flight"
    );
    assert_eq!(site.active_requests(), 4);

    for gate in gates {
        gate.release();
    }
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    assert_eq!(request_count(&site, &paths[4]), 1);
    harness.engine.shutdown().await;
}

/// 동작 2: 받는 중에 Slide 수를 2에서 5로 올리면 붙잡힌 응답을 놓지 않아도
/// 다섯 개가 나가고, 다시 2로 내려도 나간 요청은 끊지 않으며 진행 중인 요청이
/// 둘로 줄 때까지 새 요청이 나가지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn raising_and_lowering_the_slide_limit_applies_to_a_running_job() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_slide_limit(&harness.engine, 2).await;
    let site = harness.site.clone();
    let article_id = 9_950_002u64;
    let paths = publish_article(&site, article_id, 6);
    let mut gates: Vec<ResponseGate> = paths.iter().map(|path| site.hold_response(path)).collect();

    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_condition("the first two Slides", || {
        paths[..2]
            .iter()
            .all(|path| request_count(&site, path) == 1)
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(request_count(&site, &paths[2]), 0);

    save_slide_limit(&harness.engine, 5).await;
    wait_for_condition("five Slides after raising the limit", || {
        paths[..5]
            .iter()
            .all(|path| request_count(&site, path) == 1)
    })
    .await;
    assert_eq!(site.active_requests(), 5);
    assert_eq!(request_count(&site, &paths[5]), 0);

    save_slide_limit(&harness.engine, 2).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        site.active_requests(),
        5,
        "lowering the limit must not abort already sent Slide requests"
    );
    for path in &paths[..5] {
        assert_eq!(request_count(&site, path), 1);
    }

    // 다섯 개 가운데 셋을 풀어 진행 중인 요청을 둘로 줄인다.
    for gate in gates.drain(..3) {
        gate.release();
    }
    wait_for_condition("the released three Slides finish", || {
        site.active_requests() == 2
    })
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        request_count(&site, &paths[5]),
        0,
        "no new Slide may start while two requests still fill the lowered limit"
    );

    gates.remove(0).release();
    wait_for_condition("the sixth Slide after one seat frees", || {
        request_count(&site, &paths[5]) == 1
    })
    .await;

    for gate in gates {
        gate.release();
    }
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    harness.engine.shutdown().await;
}

/// 다른 서버로 가는 뒤 Slide는 앞 Slide가 그 서버의 `429`를 기다리는 동안에도
/// 기다리지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_slide_on_another_server_is_not_blocked_by_an_earlier_429_wait() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let limited = TestSite::start().await;
    let other = TestSite::start().await;
    let article_id = 9_950_003u64;
    limited.serve(
        "/prime-429",
        TestResponse::status(429).with_header("retry-after", "60"),
    );
    let prime = harness
        .transport
        .fetch(SiteRequest::document(
            Url::parse(&limited.url("/prime-429")).expect("valid limited URL"),
        ))
        .await;
    assert!(
        matches!(prime.result, Err(TransportError::RateLimited { .. })),
        "the limited server must already be in its 429 wait: {:?}",
        prime.result
    );
    limited.serve("/slide-1.webp", TestResponse::bytes(VALID_WEBP.to_vec()));
    other.serve("/slide-2.webp", TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![limited.url("/slide-1.webp"), other.url("/slide-2.webp")];
    site.publish(&article);

    let _submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if request_count(&other, "/slide-2.webp") == 1 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "Slide 2 on another server waited behind Slide 1's 429 wait"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        request_count(&limited, "/slide-1.webp"),
        0,
        "Slide 1 must not be sent to its rate-limited server during the wait"
    );
    harness.engine.shutdown().await;
}

/// 실패한 Slide가 생겨도 먼저 시작한 파일 쓰기가 끝나기 전에는 시도가 끝나지
/// 않고, 끝난 뒤에는 staging이 바뀌지 않는다. 처음 난 오류 하나로 끝나며
/// 이미 검증한 Slide는 재시도에서 다시 요청하지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sibling_failure_waits_for_the_blocked_write_and_keeps_verified_slides() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_slide_limit(&harness.engine, 3).await;
    let site = harness.site.clone();
    let article_id = 9_950_010u64;
    let paths = publish_article(&site, article_id, 3);
    site.serve(&paths[2], TestResponse::bytes(b"not an image".to_vec()));
    let slide_two_gate = site.hold_response(&paths[1]);
    let slide_three_gate = site.hold_response(&paths[2]);

    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let database = harness.database_path();
    let job_id = submitted.id.clone();
    wait_for_condition("Slide 1 is verified", || {
        slide_facts(&database, &job_id)
            .iter()
            .any(|fact| fact.index == 1 && fact.byte_count.is_some())
    })
    .await;
    let staging = staging_folder(&database, &job_id);
    let stale_target = staging.join("002.webp");
    std::fs::write(&stale_target, b"stale unverified target").expect("write stale target");
    let original_permissions = std::fs::metadata(&stale_target)
        .expect("inspect stale target")
        .permissions();
    let mut permissions = original_permissions.clone();
    permissions.set_readonly(true);
    std::fs::set_permissions(&stale_target, permissions).expect("make stale target read-only");

    slide_two_gate.release();
    let part = staging.join("002.webp.part");
    wait_for_condition("Slide 2 write reaches the blocked rename", || {
        std::fs::metadata(&part)
            .map(|metadata| metadata.len() == VALID_WEBP.len() as u64)
            .unwrap_or(false)
    })
    .await;
    slide_three_gate.release();

    let failed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("Slide 3 error");
    assert_eq!(error.code, ErrorCode::UnexpectedContent, "{error:?}");
    assert_eq!(error.slide_index, Some(3));
    assert!(error.message.contains("Slide 3"), "{}", error.message);

    let facts = slide_facts(&database, &job_id);
    assert_eq!(facts.len(), 3);
    assert!(facts[0].byte_count.is_some(), "Slide 1 stays verified");
    assert!(facts[1].byte_count.is_none());
    assert!(facts[2].byte_count.is_none());

    std::fs::set_permissions(&stale_target, original_permissions)
        .expect("restore target permissions");
    std::fs::remove_file(&stale_target).expect("remove read-only target");
    let snapshot = staging_snapshot(&staging);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(
        staging_snapshot(&staging),
        snapshot,
        "no file from the finished attempt may appear or change after the job ends"
    );

    site.serve(&paths[2], TestResponse::bytes(VALID_WEBP.to_vec()));
    harness
        .engine
        .retry_job(&job_id)
        .await
        .expect("retry the failed job");
    let completed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        request_count(&site, &paths[0]),
        1,
        "the verified Slide must not be requested again on retry"
    );
    assert_eq!(request_count(&site, &paths[1]), 2);
    assert_eq!(request_count(&site, &paths[2]), 2);
    harness.engine.shutdown().await;
}

/// 챌린지를 받아 인증 요청을 알리는 도중에 형제 Slide가 실패해도, 보류가
/// 걸렸으면 인증 창 열기 알림이 정확히 한 번 나간다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_sibling_failure_does_not_drop_a_started_clearance_notification() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let article_id = 9_950_011u64;
    let paths = publish_article(&site, article_id, 2);
    site.serve(&paths[0], TestResponse::challenge());
    site.serve(&paths[1], TestResponse::status(404));
    let slide_two_gate = site.hold_response(&paths[1]);
    let challenge_gate = harness.clearance.hold_next_challenge();

    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_condition("the challenge notification starts", || {
        harness.clearance.started_calls() == 1
    })
    .await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    wait_for_condition("Slide 2 is held", || request_count(&site, &paths[1]) == 1).await;
    slide_two_gate.release();
    wait_for_condition("Slide 2 finishes failing", || site.active_requests() == 0).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        harness.clearance.calls(),
        0,
        "the clearance notification is still in progress"
    );

    challenge_gate
        .send(())
        .expect("release the challenge notification");
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("Slide 2 error");
    assert_eq!(error.code, ErrorCode::NotFound, "{error:?}");
    assert_eq!(error.slide_index, Some(2));
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(harness.clearance.started_calls(), 1);
    harness.engine.shutdown().await;
}

/// 세 한도가 모두 최대일 때 서버가 센 동시 요청은 12에 이르고 넘지 않으며,
/// Slide가 적은 작업도 끝난다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn maximum_limits_reach_twelve_requests_and_finish_small_jobs() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let current = harness.engine.settings();
    harness
        .engine
        .update_settings(Settings {
            max_concurrent_jobs: 5,
            max_concurrent_slides_per_job: 10,
            max_concurrent_requests: 12,
            ..current
        })
        .await
        .expect("save maximum limits");
    let site = harness.site.clone();
    let small_ids = [9_950_040u64, 9_950_041, 9_950_042];
    let big_ids = [9_950_043u64, 9_950_044];
    for &article_id in &small_ids {
        publish_article(&site, article_id, 1);
    }
    let mut big_article_gates = Vec::new();
    let mut big_slide_gates = Vec::new();
    for &article_id in &big_ids {
        let paths = publish_article(&site, article_id, 10);
        big_article_gates.push(site.hold_response(&format!("/articles/{article_id}")));
        for path in &paths {
            big_slide_gates.push(site.hold_response(path));
        }
    }
    let article_ids = small_ids.into_iter().chain(big_ids).collect::<Vec<_>>();
    let selections = article_ids
        .iter()
        .map(|&article_id| ListingSelection {
            article_id,
            redownload: false,
        })
        .collect::<Vec<_>>();
    let added = harness
        .engine
        .add_listing_selection(&selections)
        .await
        .expect("add five jobs together");
    assert_eq!(added.added.len(), 5);

    for &article_id in &article_ids[..3] {
        let job_id = &added
            .added
            .iter()
            .find(|job| job.article_id == article_id)
            .expect("small job was added")
            .job_id;
        let completed = wait_for_terminal(&harness.engine, job_id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{:?}",
            completed.error
        );
    }

    for gate in big_article_gates {
        gate.release();
    }
    wait_for_condition("twelve held Slide requests fill the app limit", || {
        site.active_requests() == 12
    })
    .await;
    assert_eq!(site.max_active_requests(), 12);

    for gate in big_slide_gates {
        gate.release();
    }
    for &article_id in &article_ids[3..] {
        let job_id = &added
            .added
            .iter()
            .find(|job| job.article_id == article_id)
            .expect("big job was added")
            .job_id;
        let completed = wait_for_terminal(&harness.engine, job_id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{:?}",
            completed.error
        );
    }
    assert!(
        site.max_active_requests() <= 12,
        "the server saw {} simultaneous requests with a limit of 12",
        site.max_active_requests()
    );
    harness.engine.shutdown().await;
}

/// 자리 하나만 비어 있어도 같은 서버의 Slide는 Slide Sequence 순서대로
/// 도착한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slides_arrive_in_sequence_order_with_one_free_seat() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let held_paths = (0..7)
        .map(|index| format!("/one-seat-{index}"))
        .collect::<Vec<_>>();
    let (doc_gates, doc_tasks) = spawn_held_documents(&site, &harness.transport, &held_paths);
    wait_for_condition("seven held requests leave one free seat", || {
        site.active_requests() == 7
    })
    .await;
    let article_id = 9_950_050u64;
    let paths = publish_article(&site, article_id, 4);
    let mut gates = paths
        .iter()
        .map(|path| site.hold_response(path))
        .collect::<Vec<_>>()
        .into_iter();
    let gate1 = gates.next().expect("Slide 1 gate");
    let gate2 = gates.next().expect("Slide 2 gate");
    let gate3 = gates.next().expect("Slide 3 gate");
    let gate4 = gates.next().expect("Slide 4 gate");

    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_condition("Slide 1 arrives", || request_count(&site, &paths[0]) == 1).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(request_count(&site, &paths[1]), 0);
    assert_eq!(request_count(&site, &paths[2]), 0);
    assert_eq!(request_count(&site, &paths[3]), 0);

    gate1.release();
    wait_for_condition("Slide 2 arrives after Slide 1", || {
        request_count(&site, &paths[1]) == 1
    })
    .await;
    assert_eq!(request_count(&site, &paths[2]), 0);
    assert_eq!(request_count(&site, &paths[3]), 0);

    gate2.release();
    wait_for_condition("Slide 3 arrives after Slide 2", || {
        request_count(&site, &paths[2]) == 1
    })
    .await;
    assert_eq!(request_count(&site, &paths[3]), 0);

    gate3.release();
    wait_for_condition("Slide 4 arrives after Slide 3", || {
        request_count(&site, &paths[3]) == 1
    })
    .await;
    gate4.release();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    release_held_documents(doc_gates, doc_tasks).await;
    harness.engine.shutdown().await;
}

/// 자리를 기다리던 Slide가 그 서버의 `429` 대기 시작으로 대기열에서 밀려나도,
/// 한 번도 보내지 않은 같은 서버의 Slide는 풀린 뒤에도 순서대로 나간다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn slides_evicted_by_a_429_still_send_in_order_after_the_wait() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = harness.site.clone();
    let held_paths = (0..7)
        .map(|index| format!("/evicted-seat-{index}"))
        .collect::<Vec<_>>();
    let (doc_gates, doc_tasks) = spawn_held_documents(&site, &harness.transport, &held_paths);
    wait_for_condition("seven held requests leave one free seat", || {
        site.active_requests() == 7
    })
    .await;

    let article_id = 9_950_051u64;
    let paths = publish_article(&site, article_id, 4);
    site.serve_sequence(
        &paths[0],
        vec![
            TestResponse::status(429).with_header("retry-after", "1"),
            TestResponse::bytes(VALID_WEBP.to_vec()),
        ],
    );
    let slide1_gate = site.hold_response(&paths[0]);
    let slide2_gate = site.hold_response(&paths[1]);
    let slide3_gate = site.hold_response(&paths[2]);
    let slide4_gate = site.hold_response(&paths[3]);
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    wait_for_condition("Slide 1 occupies the only free seat", || {
        request_count(&site, &paths[0]) == 1 && site.active_requests() == 8
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(request_count(&site, &paths[1]), 0);

    slide1_gate.release();
    wait_for_condition("the 429 wait starts", || {
        harness.engine.snapshot().rate_limit.is_some()
    })
    .await;
    assert_eq!(request_count(&site, &paths[1]), 0);
    assert_eq!(request_count(&site, &paths[2]), 0);
    assert_eq!(request_count(&site, &paths[3]), 0);

    wait_for_condition("Slide 2 arrives after the 429 wait", || {
        request_count(&site, &paths[1]) == 1
    })
    .await;
    assert_eq!(request_count(&site, &paths[2]), 0);
    assert_eq!(request_count(&site, &paths[3]), 0);

    slide2_gate.release();
    wait_for_condition("Slide 3 arrives after Slide 2", || {
        request_count(&site, &paths[2]) == 1
    })
    .await;
    assert_eq!(request_count(&site, &paths[3]), 0);

    slide3_gate.release();
    wait_for_condition("Slide 4 arrives after Slide 3", || {
        request_count(&site, &paths[3]) == 1
    })
    .await;
    slide4_gate.release();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    release_held_documents(doc_gates, doc_tasks).await;
    harness.engine.shutdown().await;
}

/// 여러 Slide 요청이 붙잡혀 있을 때 일시정지하면 새 요청을 보내지 않고 붙잡힌
/// 요청을 끊으며, 재개하면 검증하지 않은 Slide만 다시 받아 완료한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pausing_held_slides_cuts_them_and_resume_downloads_only_unverified_slides() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_slide_limit(&harness.engine, 2).await;
    let site = harness.site.clone();
    let article_id = 9_950_070u64;
    let paths = publish_article(&site, article_id, 4);
    let slide_two_gate = site.hold_response(&paths[1]);
    let slide_three_gate = site.hold_response(&paths[2]);
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let database = harness.database_path();
    let job_id = submitted.id.clone();
    wait_for_condition("Slide 1 is verified", || {
        slide_facts(&database, &job_id)
            .iter()
            .any(|fact| fact.index == 1 && fact.byte_count.is_some())
    })
    .await;
    wait_for_condition("Slides 2 and 3 are held", || {
        request_count(&site, &paths[1]) == 1 && request_count(&site, &paths[2]) == 1
    })
    .await;
    assert_eq!(request_count(&site, &paths[3]), 0);

    let paused = tokio::time::timeout(Duration::from_secs(2), harness.engine.pause_job(&job_id))
        .await
        .expect("pausing must cut the held Slide requests")
        .expect("pause succeeds");
    assert_eq!(
        paused
            .jobs
            .iter()
            .find(|job| job.id == job_id)
            .expect("paused job")
            .status,
        JobStatus::Paused
    );
    assert_eq!(request_count(&site, &paths[3]), 0);

    slide_two_gate.release();
    slide_three_gate.release();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        request_count(&site, &paths[3]),
        0,
        "no new request may be sent after pause"
    );
    assert_eq!(request_count(&site, &paths[1]), 1);
    assert_eq!(request_count(&site, &paths[2]), 1);

    harness
        .engine
        .resume_job(&job_id)
        .await
        .expect("resume the paused job");
    let completed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(request_count(&site, &paths[0]), 1);
    assert_eq!(request_count(&site, &paths[1]), 2);
    assert_eq!(request_count(&site, &paths[2]), 2);
    assert_eq!(request_count(&site, &paths[3]), 1);
    assert_eq!(
        request_count(&site, &format!("/viewer?articleId={article_id}&page=1")),
        2
    );
    harness.engine.shutdown().await;
}

/// 여러 Slide 요청이 붙잡혀 있을 때 취소하면 새 요청이 없고 staging이 정리된
/// 뒤 이전 시도의 파일이 다시 생기지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelling_held_slides_removes_staging_and_does_not_restart_requests() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    save_slide_limit(&harness.engine, 2).await;
    let site = harness.site.clone();
    let article_id = 9_950_071u64;
    let paths = publish_article(&site, article_id, 4);
    let slide_two_gate = site.hold_response(&paths[1]);
    let slide_three_gate = site.hold_response(&paths[2]);
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;
    let database = harness.database_path();
    let job_id = submitted.id.clone();
    wait_for_condition("Slide 1 is verified", || {
        slide_facts(&database, &job_id)
            .iter()
            .any(|fact| fact.index == 1 && fact.byte_count.is_some())
    })
    .await;
    wait_for_condition("Slides 2 and 3 are held", || {
        request_count(&site, &paths[1]) == 1 && request_count(&site, &paths[2]) == 1
    })
    .await;
    let staging = staging_folder(&database, &job_id);
    assert!(staging.join("001.webp").is_file());

    let cancelled =
        tokio::time::timeout(Duration::from_secs(2), harness.engine.cancel_job(&job_id))
            .await
            .expect("cancelling must cut the held Slide requests")
            .expect("cancel succeeds");
    assert_eq!(
        cancelled
            .jobs
            .iter()
            .find(|job| job.id == job_id)
            .expect("cancelled job")
            .status,
        JobStatus::Cancelled
    );
    assert!(!staging.exists(), "cancel removes the job's staging folder");

    slide_two_gate.release();
    slide_three_gate.release();
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !staging.exists(),
        "files from the cancelled attempt must not reappear"
    );
    assert_eq!(request_count(&site, &paths[3]), 0);
    assert_eq!(request_count(&site, &paths[1]), 1);
    assert_eq!(request_count(&site, &paths[2]), 1);
    harness.engine.shutdown().await;
}
