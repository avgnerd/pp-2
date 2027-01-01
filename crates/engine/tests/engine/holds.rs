//! 대기열 보류 계약(#8)의 엔진 통합 시험.
//!
//! 실제 SQLite, 임시 폴더, 시험용 HTTP 서버를 쓴다. 네트워크 보류는 실제
//! `ReqwestSiteTransport`를 감싼 시험용 전송으로 "연결 수립 예산이 바닥났다"는
//! 결과(`ConnectionResetExhausted`)와 연결 확인 결과를 주입한다. 실제 연결
//! 재시도·단일 비행은 전송 시험이 따로 본다.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use hentaipaw_engine::{
    DownloadJob, DownloaderEngine, EngineConfig, EngineUpdate, ErrorCode, FetchOutcome, JobStatus,
    QueueHold, ReqwestSiteTransport, ResourceKind, RetryPolicy, SiteOrigin, SiteRequest,
    SiteTransport, TransportError, VerifiedSession,
};
use tokio::sync::watch;

use crate::support::{
    article_url, fast_response_retry_policy, install_verified_session, open_test_engine,
    publish_article, request_count, save_slide_limit, slide_facts, submit_one_article,
    verified_test_session, wait_for_hold, wait_for_terminal, EngineHarness, TestClearanceProvider,
    TestResponse, TestSite, STALL_TIMEOUT,
};

fn fast_retry_with_probe_interval(interval: Duration) -> RetryPolicy {
    RetryPolicy {
        connection_probe_interval: interval,
        ..fast_response_retry_policy()
    }
}

// ---------------------------------------------------------------------------
// 챌린지 보류
// ---------------------------------------------------------------------------

/// 여러 작업이 함께 챌린지를 받아도 인증 흐름은 하나다(계약 5).
#[tokio::test]
async fn concurrent_challenges_share_one_clearance_flow_and_one_hold() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let first = 9_820_001u64;
    let second = 9_820_002u64;
    let first_paths = publish_article(site, first, 1);
    let second_paths = publish_article(site, second, 1);
    let first_article = format!("/articles/{first}");
    let second_article = format!("/articles/{second}");
    site.challenge_path_next(&first_article, 1);
    site.challenge_path_next(&second_article, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    // 두 요청을 모두 서버에 붙잡아 두었다가 함께 챌린지로 돌려준다.
    let first_gate = site.hold_response(&first_article);
    let second_gate = site.hold_response(&second_article);

    let first_submitted = submit_one_article(&harness.engine, &article_url(site, first)).await;
    let second_submitted = submit_one_article(&harness.engine, &article_url(site, second)).await;
    wait_for_condition("both challenged requests are in flight", || {
        request_count(site, &first_article) == 1 && request_count(site, &second_article) == 1
    })
    .await;
    first_gate.release();
    second_gate.release();

    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    assert_eq!(
        harness.clearance.calls(),
        1,
        "여러 요청이 함께 챌린지를 받아도 인증 흐름은 하나다"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    for job_id in [&first_submitted.id, &second_submitted.id] {
        let job = held
            .jobs
            .iter()
            .find(|job| job.id == *job_id)
            .expect("challenged job");
        assert!(matches!(
            job.status,
            JobStatus::Resolving | JobStatus::Downloading
        ));
        assert!(job.error.is_none(), "보류 중 작업은 실패하지 않는다");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    for path in [&first_article, &second_article] {
        assert_eq!(
            request_count(site, path),
            1,
            "보류 중에는 새 요청을 보내지 않는다"
        );
    }

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    for (submitted, paths) in [
        (&first_submitted, &first_paths),
        (&second_submitted, &second_paths),
    ] {
        let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{:?}",
            completed.error
        );
        assert_eq!(request_count(site, &paths[0]), 1);
    }
    assert_eq!(
        request_count(site, &first_article),
        2,
        "챌린지 뒤 한 번만 다시 보낸다"
    );
    assert_eq!(request_count(site, &second_article), 2);
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

/// 한 작업의 여러 Slide가 함께 챌린지를 받아도 인증 흐름과 보류는 하나다(계약 14).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_slide_challenges_share_one_clearance_flow_and_one_hold() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_823_001u64;
    let paths = publish_article(site, article_id, 5);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    for path in &paths[..4] {
        site.challenge_path_next(path, 1);
    }
    // 네 Slide 요청을 모두 서버에 붙잡아 두었다가 함께 챌린지로 돌려준다.
    let gates: Vec<_> = paths[..4]
        .iter()
        .map(|path| site.hold_response(path))
        .collect();

    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_for_condition("all four Slide requests are in flight", || {
        paths[..4].iter().all(|path| request_count(site, path) == 1)
    })
    .await;
    assert_eq!(
        request_count(site, &paths[4]),
        0,
        "작업별 한도를 넘는 다섯 번째 Slide는 나가지 않는다"
    );
    for gate in gates {
        gate.release();
    }

    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert!(matches!(
        waiting.status,
        JobStatus::Resolving | JobStatus::Downloading
    ));
    assert!(waiting.error.is_none(), "보류 중 작업은 실패하지 않는다");

    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.clearance.calls(),
        1,
        "여러 Slide가 함께 챌린지를 받아도 인증 요청은 한 번이다"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    for path in &paths[..4] {
        assert_eq!(
            request_count(site, path),
            1,
            "보류 중에는 막힌 Slide를 다시 보내지 않는다"
        );
    }
    assert_eq!(
        request_count(site, &paths[4]),
        0,
        "보류 중에는 다음 Slide를 보내지 않는다"
    );

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 5);
    for path in &paths[..4] {
        assert_eq!(
            request_count(site, path),
            2,
            "챌린지 뒤 막혔던 Slide는 한 번만 다시 받는다"
        );
    }
    assert_eq!(
        request_count(site, &paths[4]),
        1,
        "다섯 번째 Slide는 한 번만 받는다"
    );
    assert_eq!(harness.clearance.calls(), 1, "인증 요청은 끝까지 한 번이다");
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

/// 이전 세대로 보낸 요청이 늦게 챌린지를 받으면 새 인증을 시작하지 않고 지금
/// 세션으로 다시 보낸다(계약 6).
#[tokio::test]
async fn a_late_challenge_from_an_old_generation_resends_with_the_current_session() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let first = 9_820_101u64;
    let second = 9_820_102u64;
    publish_article(site, first, 1);
    let second_paths = publish_article(site, second, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let first_article = format!("/articles/{first}");
    site.challenge_path_next(&first_article, 1);

    // 두 작업의 기사 요청을 모두 게이트에 붙잡아 두었다가, 두 요청이 서버에
    // 도착한 뒤 첫 응답을 풀어 보류를 건다. 두 번째 응답은 새 세션이 적용된 뒤에
    // 이전 세대로 보낸 챌린지로 돌려준다.
    let second_article = format!("/articles/{second}");
    site.challenge_path_next(&second_article, 1);
    let first_gate = site.hold_response(&first_article);
    let second_gate = site.hold_response(&second_article);

    let first_submitted = submit_one_article(&harness.engine, &article_url(site, first)).await;
    let second_submitted = submit_one_article(&harness.engine, &article_url(site, second)).await;
    wait_for_condition("both article requests reach the server", || {
        request_count(site, &first_article) == 1 && request_count(site, &second_article) == 1
    })
    .await;
    first_gate.release();
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    // 새 세션을 설치하면 보류가 풀리고 첫 작업이 다시 보낸 요청으로 성공한다.
    install_verified_session(&harness.transport, &site.url("/verify-ok"), "generation-1").await;
    let first_job = wait_for_terminal(&harness.engine, &first_submitted.id).await;
    assert_eq!(
        first_job.status,
        JobStatus::Completed,
        "{:?}",
        first_job.error
    );

    // 이제 늦게 도착한 이전 세대의 챌린지. 새 인증을 시작하지 않고 지금 세션으로
    // 다시 보낸다.
    second_gate.release();
    let second_job = wait_for_terminal(&harness.engine, &second_submitted.id).await;
    assert_eq!(
        second_job.status,
        JobStatus::Completed,
        "{:?}",
        second_job.error
    );
    assert_eq!(
        harness.clearance.calls(),
        1,
        "이전 세대의 늦은 챌린지로 새 인증을 시작하지 않는다"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    assert_eq!(
        request_count(site, &second_article),
        2,
        "이전 세대 요청의 챌린지 뒤 지금 세션으로 한 번 다시 보낸다"
    );
    assert_eq!(request_count(site, &second_paths[0]), 1);
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

/// 새 세션으로 아직 성공한 요청이 없는데 챌린지를 받으면 rejected다(계약 9).
#[tokio::test]
async fn a_challenge_before_any_success_with_the_new_session_is_rejected() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_820_201u64;
    let paths = publish_article(site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.challenge_path_next(&format!("/articles/{article_id}"), 1);

    // 아직 아무 요청도 성공하지 못한 새 세션을 사용자가 먼저 설치한다.
    install_verified_session(&harness.transport, &site.url("/verify-ok"), "unproven").await;
    assert_eq!(harness.transport.session_generation(), 1);

    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: true })
    })
    .await;
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(
        harness.clearance.rejecteds(),
        vec![true],
        "새 세션으로 성공이 없는 상태의 챌린지는 rejected 보류다"
    );
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert_eq!(waiting.status, JobStatus::Resolving);
    assert!(waiting.error.is_none());
    assert_eq!(
        request_count(site, &format!("/articles/{article_id}")),
        1,
        "rejected 보류는 저절로 다시 시도하지 않는다"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(request_count(site, &format!("/articles/{article_id}")), 1);

    // 사용자가 직접 다시 통과하면 풀리고 이어진다.
    install_verified_session(&harness.transport, &site.url("/verify-ok"), "proven").await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(request_count(site, &paths[0]), 1);
    harness.engine.shutdown().await;
}

/// 새 세션으로 성공한 뒤 세션이 만료돼 다시 챌린지를 받으면 rejected가 아니라
/// 새 보류다(계약 9 마지막 문장).
#[tokio::test]
async fn a_challenge_after_a_success_then_expiry_is_a_fresh_clearance_hold() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let first = 9_820_301u64;
    let second = 9_820_302u64;
    let first_paths = publish_article(site, first, 1);
    publish_article(site, second, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "session-1").await;
    let first_submitted = submit_one_article(&harness.engine, &article_url(site, first)).await;
    let first_job = wait_for_terminal(&harness.engine, &first_submitted.id).await;
    assert_eq!(
        first_job.status,
        JobStatus::Completed,
        "{:?}",
        first_job.error
    );
    assert_eq!(request_count(site, &first_paths[0]), 1);

    // 이제 세션이 만료된 것처럼 다음 기사에 챌린지를 보낸다.
    site.challenge_path_next(&format!("/articles/{second}"), 1);
    let second_submitted = submit_one_article(&harness.engine, &article_url(site, second)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    assert_eq!(
        harness.clearance.rejecteds(),
        vec![false],
        "성공 뒤 만료는 rejected가 아니라 새 보류다"
    );
    assert_eq!(harness.clearance.calls(), 1);

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "session-2").await;
    let second_job = wait_for_terminal(&harness.engine, &second_submitted.id).await;
    assert_eq!(
        second_job.status,
        JobStatus::Completed,
        "{:?}",
        second_job.error
    );
    harness.engine.shutdown().await;
}

/// 속도는 보류 전환에서 정상적으로 사라지므로, 작업 상태 비교 전에 양쪽의
/// `bytes_per_second`를 `None`으로 맞춘다.
fn without_speed(jobs: &[DownloadJob]) -> Vec<DownloadJob> {
    jobs.iter()
        .map(|job| {
            let mut job = job.clone();
            job.progress.bytes_per_second = None;
            job
        })
        .collect()
}

/// 받은 Slide와 진행률을 잃지 않고, 보류가 풀리면 기다리던 Slide 요청부터 잇는다.
#[tokio::test]
async fn a_mid_download_challenge_keeps_progress_and_resumes_from_the_waited_slide() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    // 앞 Slide를 검증한 뒤 다음 Slide에서 보류를 걸고 잇는 시험이라 한 번에
    // 한 Slide만 받는다.
    save_slide_limit(&harness.engine, 1).await;
    let site = &harness.site;
    let article_id = 9_820_401u64;
    let paths = publish_article(site, article_id, 3);
    site.challenge_path_next(&paths[1], 1);
    let first_slide_gate = site.hold_response(&paths[1]);

    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_for_condition("the challenged Slide request reaches the server", || {
        request_count(site, &paths[1]) == 1
    })
    .await;
    // 보류 전후의 갱신을 직접 받아, 보류가 생길 때 전체 스냅샷이 정확히 한 번
    // 발행되는지 확인한다. 구독을 먼저 만들고 현재 스냅샷을 읽는다.
    let mut updates = harness.engine.subscribe_updates();
    let before_hold = harness.engine.snapshot();
    assert_eq!(before_hold.hold, None);
    first_slide_gate.release();
    let mut prior_progress_revisions = Vec::new();
    let held = loop {
        let update = tokio::time::timeout(STALL_TIMEOUT, updates.recv())
            .await
            .expect("timed out waiting for the hold update")
            .expect("engine update channel closed before the hold was set");
        match update {
            EngineUpdate::Progress(progress) if progress.revision > before_hold.revision => {
                prior_progress_revisions.push(progress.revision);
            }
            // 구독 직후 읽은 스냅샷에 이미 반영된 오래된 갱신은 버린다.
            EngineUpdate::Progress(_) => {}
            EngineUpdate::Snapshot(snapshot) if snapshot.revision <= before_hold.revision => {}
            EngineUpdate::Snapshot(snapshot) => {
                assert_eq!(
                    snapshot.hold,
                    Some(QueueHold::ClearanceRequired { rejected: false }),
                    "보류 전환 전에 다른 전체 스냅샷이 발행되면 안 된다: before {} snapshot {}",
                    before_hold.revision,
                    snapshot.revision
                );
                break snapshot;
            }
        }
    };
    let last_prior_revision = prior_progress_revisions
        .last()
        .copied()
        .unwrap_or(before_hold.revision);
    assert_eq!(
        held.revision,
        last_prior_revision + 1,
        "보류 전환은 진행률 갱신 뒤 정확히 한 번의 전체 스냅샷으로 발행된다: before {} progress {:?} held {}",
        before_hold.revision,
        prior_progress_revisions,
        held.revision
    );
    assert_eq!(
        without_speed(&held.jobs),
        without_speed(&before_hold.jobs),
        "보류를 거는 전환은 속도 제거 말고 작업 상태를 바꾸지 않는다"
    );
    assert!(
        held.jobs
            .iter()
            .all(|job| job.progress.bytes_per_second.is_none()),
        "보류 중에는 이전 속도가 남아 보이지 않는다: {:?}",
        held.jobs
            .iter()
            .map(|job| (job.id.as_str(), job.progress))
            .collect::<Vec<_>>()
    );
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert_eq!(waiting.status, JobStatus::Downloading);
    assert_eq!(waiting.progress.completed, 1);
    assert_eq!(waiting.progress.total, Some(3));
    assert_eq!(waiting.error, None);
    assert_eq!(request_count(site, &paths[0]), 1);
    assert_eq!(request_count(site, &paths[1]), 1);
    assert_eq!(
        request_count(site, &paths[2]),
        0,
        "보류 중 새 Slide를 보내지 않는다"
    );
    let facts = slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(facts.len(), 3, "Slide Sequence 세 개가 유지된다");
    assert!(
        facts[0].byte_count.is_some(),
        "첫 Slide의 검증 기록을 잃지 않는다"
    );
    assert!(facts[1].byte_count.is_none());
    assert!(facts[2].byte_count.is_none());

    // 확인 요청은 보류 중에도 전송으로 직접 보낸다. 이어지는 재시도 요청만
    // 게이트에 붙잡아 두어, 보류가 풀린 직후의 스냅샷을 진행과 섞이지 않게 본다.
    let verified = verified_test_session(
        &harness.transport,
        &site.url(&paths[1]),
        "renewed-mid-download",
    )
    .await;
    let retry_gate = site.hold_response(&paths[1]);
    harness
        .transport
        .install_session(verified)
        .expect("the renewed session installs");
    let update = tokio::time::timeout(STALL_TIMEOUT, updates.recv())
        .await
        .expect("timed out waiting for the hold to clear")
        .expect("engine update channel closed before the hold cleared");
    let cleared = match update {
        EngineUpdate::Snapshot(snapshot)
            if snapshot.hold.is_none() && snapshot.revision > held.revision =>
        {
            snapshot
        }
        EngineUpdate::Progress(progress) => panic!(
            "보류 중에는 진행률·속도 갱신이 발행되면 안 된다: held {} progress {}",
            held.revision, progress.revision
        ),
        EngineUpdate::Snapshot(snapshot) => panic!(
            "보류가 풀리기 전에 다른 전체 스냅샷이 발행되면 안 된다: held {} snapshot {} hold {:?}",
            held.revision, snapshot.revision, snapshot.hold
        ),
    };
    assert_eq!(
        cleared.revision,
        held.revision + 1,
        "보류를 풀 때도 전체 스냅샷을 정확히 한 번만 발행한다: held {} cleared {}",
        held.revision,
        cleared.revision
    );
    assert_eq!(
        cleared.jobs, held.jobs,
        "보류를 푸는 전환은 작업 상태를 바꾸지 않는다"
    );
    retry_gate.release();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 3);
    assert_eq!(
        request_count(site, &paths[0]),
        1,
        "검증된 Slide 1은 다시 받지 않는다"
    );
    assert_eq!(request_count(site, &paths[1]), 3, "챌린지, 확인, 재시도");
    assert_eq!(request_count(site, &paths[2]), 1);
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 보류 중 작업 제어
// ---------------------------------------------------------------------------

/// 보류 중에 일시정지한 작업은 보류가 풀려도 일시정지로 남고, 남은 작업은 이어진다(계약 4).
#[tokio::test]
async fn a_job_paused_during_a_hold_stays_paused_when_the_hold_clears() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let paused_article = 9_820_501u64;
    let other_article = 9_820_502u64;
    publish_article(site, paused_article, 2);
    publish_article(site, other_article, 2);
    site.challenge_path_next(&format!("/articles/{paused_article}"), 1);
    site.challenge_path_next(&format!("/articles/{other_article}"), 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let paused_article_path = format!("/articles/{paused_article}");
    let other_article_path = format!("/articles/{other_article}");
    let paused_gate = site.hold_response(&paused_article_path);
    let other_gate = site.hold_response(&other_article_path);

    let paused_submitted =
        submit_one_article(&harness.engine, &article_url(site, paused_article)).await;
    let other_submitted =
        submit_one_article(&harness.engine, &article_url(site, other_article)).await;
    wait_for_condition("both challenged article requests reach the server", || {
        request_count(site, &paused_article_path) == 1
            && request_count(site, &other_article_path) == 1
    })
    .await;
    paused_gate.release();
    other_gate.release();
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    let paused_snapshot = tokio::time::timeout(
        Duration::from_secs(2),
        harness.engine.pause_job(&paused_submitted.id),
    )
    .await
    .expect("일시정지는 보류 중에도 바로 통한다")
    .expect("pause is accepted");
    let paused_job = paused_snapshot
        .jobs
        .iter()
        .find(|job| job.id == paused_submitted.id)
        .expect("paused job");
    assert_eq!(paused_job.status, JobStatus::Paused);
    assert_eq!(
        paused_snapshot.hold,
        Some(QueueHold::ClearanceRequired { rejected: false })
    );

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let other_job = wait_for_terminal(&harness.engine, &other_submitted.id).await;
    assert_eq!(
        other_job.status,
        JobStatus::Completed,
        "{:?}",
        other_job.error
    );
    let after_clear = harness.engine.snapshot();
    assert_eq!(after_clear.hold, None);
    let still_paused = after_clear
        .jobs
        .iter()
        .find(|job| job.id == paused_submitted.id)
        .expect("paused job");
    assert_eq!(
        still_paused.status,
        JobStatus::Paused,
        "보류가 풀려도 일시정지한 작업은 그대로다"
    );
    assert!(still_paused.error.is_none());

    harness
        .engine
        .resume_job(&paused_submitted.id)
        .await
        .unwrap();
    let resumed = wait_for_terminal(&harness.engine, &paused_submitted.id).await;
    assert_eq!(resumed.status, JobStatus::Completed, "{:?}", resumed.error);
    harness.engine.shutdown().await;
}

/// 보류 중에 대기하던 작업을 취소하고 새 URL을 추가해도 남은 작업은 보류가
/// 풀리면 이어진다(계약 4).
#[tokio::test]
async fn cancel_and_a_new_url_during_a_hold_leave_the_remaining_job_to_continue() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let cancelled_article = 9_820_601u64;
    let added_article = 9_820_602u64;
    publish_article(site, cancelled_article, 1);
    publish_article(site, added_article, 1);
    site.challenge_path_next(&format!("/articles/{cancelled_article}"), 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));

    let cancelled_submitted =
        submit_one_article(&harness.engine, &article_url(site, cancelled_article)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    // 보류 중에도 새 URL 추가는 바로 받아들여진다. 다만 보류 중에는 요청하지 않는다.
    let added_submitted =
        submit_one_article(&harness.engine, &article_url(site, added_article)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        request_count(site, &format!("/articles/{added_article}")),
        0
    );
    assert!(
        harness
            .engine
            .snapshot()
            .jobs
            .iter()
            .any(|job| job.id == added_submitted.id),
        "새 URL이 작업 목록에 들어온다"
    );

    let cancelled = tokio::time::timeout(
        Duration::from_secs(2),
        harness.engine.cancel_job(&cancelled_submitted.id),
    )
    .await
    .expect("취소는 보류 중에도 바로 통한다")
    .expect("cancel is accepted");
    assert_eq!(
        cancelled
            .jobs
            .iter()
            .find(|job| job.id == cancelled_submitted.id)
            .expect("cancelled job")
            .status,
        JobStatus::Cancelled
    );
    assert_eq!(
        cancelled.hold,
        Some(QueueHold::ClearanceRequired { rejected: false })
    );

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let added_job = wait_for_terminal(&harness.engine, &added_submitted.id).await;
    assert_eq!(
        added_job.status,
        JobStatus::Completed,
        "{:?}",
        added_job.error
    );
    let snapshot = harness.engine.snapshot();
    assert_eq!(snapshot.hold, None);
    assert_eq!(
        snapshot
            .jobs
            .iter()
            .find(|job| job.id == cancelled_submitted.id)
            .expect("cancelled job")
            .status,
        JobStatus::Cancelled
    );
    harness.engine.shutdown().await;
}

/// 보류 중에도 앱 종료가 바로 통한다(계약 4).
#[tokio::test]
async fn shutdown_is_immediate_during_a_clearance_hold() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let article_id = 9_820_701u64;
    publish_article(site, article_id, 1);
    site.challenge_path_next(&format!("/articles/{article_id}"), 1);

    let _submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    tokio::time::timeout(Duration::from_secs(3), harness.engine.shutdown())
        .await
        .expect("보류 중에도 종료가 바로 통한다");
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::ClearanceRequired { rejected: false }),
        "종료는 보류 상태를 저장하지 않는다"
    );
}

// ---------------------------------------------------------------------------
// 네트워크 보류: 실제 전송을 감싸 예산 소진과 확인 결과를 주입한다.
// ---------------------------------------------------------------------------

pub(crate) struct NetworkGate {
    inner: Arc<ReqwestSiteTransport>,
    down: AtomicBool,
    /// 켜면 보류 중에도 문서 요청은 실제 서버로 통과시킨다.
    pass_documents: AtomicBool,
    /// 예산 소진을 돌려주기 전에 모든 Slide 요청이 모일 때까지 기다리는 문.
    slide_exhaustion_barrier: Mutex<Option<Arc<tokio::sync::Barrier>>>,
    pub(crate) fetches: AtomicUsize,
    pub(crate) probes: AtomicUsize,
    probe_paths: Mutex<Vec<String>>,
    probe_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

impl NetworkGate {
    fn new(inner: Arc<ReqwestSiteTransport>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            down: AtomicBool::new(true),
            pass_documents: AtomicBool::new(false),
            slide_exhaustion_barrier: Mutex::new(None),
            fetches: AtomicUsize::new(0),
            probes: AtomicUsize::new(0),
            probe_paths: Mutex::new(Vec::new()),
            probe_gate: Mutex::new(None),
        })
    }

    pub(crate) fn recover(&self) {
        self.down.store(false, Ordering::SeqCst);
    }

    /// 문서 요청은 통과시키고 Slide 요청만 예산 소진으로 막는다.
    pub(crate) fn exhaust_slides_only(&self) {
        self.pass_documents.store(true, Ordering::SeqCst);
    }

    /// 다음 예산 소진 Slide 요청 `count`개가 모두 도착해야 함께 돌려준다.
    pub(crate) fn gather_exhausted_slides(&self, count: usize) {
        *self
            .slide_exhaustion_barrier
            .lock()
            .expect("slide barrier lock") = Some(Arc::new(tokio::sync::Barrier::new(count)));
    }

    fn probe_paths(&self) -> Vec<String> {
        self.probe_paths.lock().expect("probe paths lock").clone()
    }

    fn hold_probes(&self, gate: Arc<tokio::sync::Notify>) {
        *self.probe_gate.lock().expect("probe gate lock") = Some(gate);
    }

    fn release_probes(&self) {
        *self.probe_gate.lock().expect("probe gate lock") = None;
    }
}

#[async_trait]
impl SiteTransport for NetworkGate {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        if self.down.load(Ordering::SeqCst) {
            if !self.pass_documents.load(Ordering::SeqCst) {
                return FetchOutcome {
                    generation: self.inner.session_generation(),
                    result: Err(TransportError::ConnectionResetExhausted),
                };
            }
            if request.kind == ResourceKind::Document {
                return self.inner.fetch(request).await;
            }
            // 실제 전송의 차례 표와 요청 자리를 지나 서버까지 도착하게 한 뒤
            // 네 Slide 요청이 모두 모이면 결과만 예산 소진으로 돌려준다.
            let outcome = self.inner.fetch(request).await;
            let barrier = self
                .slide_exhaustion_barrier
                .lock()
                .expect("slide barrier lock")
                .clone();
            if let Some(barrier) = barrier {
                barrier.wait().await;
            }
            return FetchOutcome {
                generation: outcome.generation,
                result: Err(TransportError::ConnectionResetExhausted),
            };
        }
        self.inner.fetch(request).await
    }

    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration> {
        self.inner.response_retry_delay(retry_index, error)
    }

    fn session_generation(&self) -> u64 {
        self.inner.session_generation()
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.inner.session_changes()
    }

    fn connection_probe_interval(&self) -> Duration {
        self.inner.connection_probe_interval()
    }

    async fn probe(&self, request: SiteRequest) -> bool {
        self.probes.fetch_add(1, Ordering::SeqCst);
        self.probe_paths
            .lock()
            .expect("probe paths lock")
            .push(request.url.path().to_string());
        let gate = self.probe_gate.lock().expect("probe gate lock").clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        if self.down.load(Ordering::SeqCst) {
            return false;
        }
        if self.pass_documents.load(Ordering::SeqCst) {
            // 이 모드의 확인은 서버에 새 Slide 요청을 만들지 않고 회복만 알린다.
            return true;
        }
        self.inner.probe(request).await
    }
}

pub(crate) struct GateHarness {
    pub(crate) engine: DownloaderEngine,
    pub(crate) site: TestSite,
    pub(crate) gate: Arc<NetworkGate>,
    pub(crate) clearance: Arc<TestClearanceProvider>,
    _downloads: tempfile::TempDir,
}

impl GateHarness {
    pub(crate) async fn start(probe_interval: Duration) -> Self {
        let site = TestSite::start().await;
        let inner = Arc::new(
            ReqwestSiteTransport::with_policy(
                SiteOrigin::from_url(site.base_url()).expect("site origin"),
                Duration::from_secs(5),
                fast_retry_with_probe_interval(probe_interval),
            )
            .expect("test transport"),
        );
        let gate = NetworkGate::new(inner);
        let downloads = tempfile::tempdir().expect("temp root");
        let config = EngineConfig::new(site.base_url().clone(), downloads.path().join("downloads"))
            .expect("engine config");
        let clearance = TestClearanceProvider::new();
        let engine = open_test_engine(
            config,
            downloads.path().join("data"),
            gate.clone(),
            clearance.clone(),
        )
        .await
        .expect("open engine");
        Self {
            engine,
            site,
            gate,
            clearance,
            _downloads: downloads,
        }
    }

    fn download_root(&self) -> std::path::PathBuf {
        self._downloads.path().join("downloads")
    }
}

async fn wait_for_condition(label: &str, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    loop {
        if condition() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {label}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// 예산이 바닥나면 작업을 실패시키지 않고 네트워크 보류를 건다. 보류 중에는
/// 확인 요청만 보내고, 연결되면 보류를 풀고 기다리던 요청부터 이어간다(계약 10).
#[tokio::test]
async fn an_exhausted_connection_budget_holds_the_queue_and_recovers_through_probes() {
    let harness = GateHarness::start(Duration::from_millis(30)).await;
    harness
        .engine
        .update_settings(hentaipaw_engine::Settings {
            download_root: harness.download_root(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
            output_mode: Default::default(),
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        })
        .await
        .expect("save test settings");
    let article_id = 9_821_001u64;
    let paths = publish_article(&harness.site, article_id, 3);

    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert!(
        matches!(
            waiting.status,
            JobStatus::Resolving | JobStatus::Downloading
        ),
        "보류 중 작업은 실패하지 않는다: {:?}",
        waiting.status
    );
    assert!(waiting.error.is_none());
    assert_eq!(
        harness.clearance.calls(),
        0,
        "네트워크 보류는 인증 흐름을 부르지 않는다"
    );
    assert_eq!(
        harness.gate.fetches.load(Ordering::SeqCst),
        1,
        "보류 중에는 새 요청을 보내지 않는다"
    );
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        0
    );

    // 확인 요청이 일정 간격으로 나가고, 실패하는 동안 보류가 유지된다.
    wait_for_condition("the first probe", || {
        harness.gate.probes.load(Ordering::SeqCst) >= 1
    })
    .await;
    let probes_after_first = harness.gate.probes.load(Ordering::SeqCst);
    wait_for_condition("a later probe", || {
        harness.gate.probes.load(Ordering::SeqCst) > probes_after_first
    })
    .await;
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::NetworkBlocked)
    );
    assert_eq!(harness.gate.fetches.load(Ordering::SeqCst), 1);
    assert!(
        harness
            .gate
            .probe_paths()
            .iter()
            .all(|path| path == &format!("/articles/{article_id}")),
        "확인 요청은 기다리는 작업의 요청이다"
    );

    // 연결이 돌아오면 다음 확인이 보류를 풀고, 기다리던 요청부터 이어진다.
    harness.gate.recover();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 3);
    assert_eq!(harness.engine.snapshot().hold, None);
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[2]), 1);
    assert!(harness.gate.probes.load(Ordering::SeqCst) >= 2);
    harness.engine.shutdown().await;
}

/// 한 작업의 여러 Slide가 함께 연결 예산을 다 써도 보류와 확인은 하나다(계약 14).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_slide_connection_exhaustion_shares_one_hold_and_one_probe() {
    let harness = GateHarness::start(Duration::from_millis(30)).await;
    harness.gate.exhaust_slides_only();
    harness.gate.gather_exhausted_slides(4);
    harness
        .engine
        .update_settings(hentaipaw_engine::Settings {
            download_root: harness.download_root(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
            output_mode: Default::default(),
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        })
        .await
        .expect("save test settings");
    let article_id = 9_823_101u64;
    let paths = publish_article(&harness.site, article_id, 5);
    let probe_gate = Arc::new(tokio::sync::Notify::new());
    harness.gate.hold_probes(Arc::clone(&probe_gate));

    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert!(
        matches!(
            waiting.status,
            JobStatus::Resolving | JobStatus::Downloading
        ),
        "보류 중 작업은 실패하지 않는다: {:?}",
        waiting.status
    );
    assert!(waiting.error.is_none());
    assert_eq!(
        harness.clearance.calls(),
        0,
        "네트워크 보류는 인증 흐름을 부르지 않는다"
    );
    for path in &paths[..4] {
        assert_eq!(
            request_count(&harness.site, path),
            1,
            "막히기 전 네 Slide 요청은 서버에 한 번씩 도착한다"
        );
    }
    assert_eq!(
        request_count(&harness.site, &paths[4]),
        0,
        "다섯 번째 Slide는 나가지 않는다"
    );

    wait_for_condition("the first probe is in flight", || {
        harness.gate.probes.load(Ordering::SeqCst) >= 1
    })
    .await;
    let fetches_at_hold = harness.gate.fetches.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        harness.gate.probes.load(Ordering::SeqCst),
        1,
        "연결 확인 요청은 동시에 둘 이상 나가지 않는다"
    );
    assert_eq!(
        harness.gate.fetches.load(Ordering::SeqCst),
        fetches_at_hold,
        "보류 중에는 새 Slide 요청을 보내지 않는다"
    );
    for path in &paths[..4] {
        assert_eq!(
            request_count(&harness.site, path),
            1,
            "보류 중에는 막힌 Slide의 요청 수가 늘지 않는다"
        );
    }
    assert_eq!(request_count(&harness.site, &paths[4]), 0);
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::NetworkBlocked)
    );

    harness.gate.recover();
    harness.gate.release_probes();
    probe_gate.notify_one();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 5);
    assert_eq!(harness.engine.snapshot().hold, None);
    for path in &paths[..4] {
        assert_eq!(
            request_count(&harness.site, path),
            2,
            "막힌 Slide는 막히기 전과 회복 뒤 한 번씩 받는다"
        );
    }
    assert_eq!(
        request_count(&harness.site, &paths[4]),
        1,
        "다섯 번째 Slide는 한 번만 받는다"
    );
    harness.engine.shutdown().await;
}

/// 확인하던 작업을 사용자가 멈추면 기다리는 다른 작업이 이어서 확인한다(계약 10).
#[tokio::test]
async fn pausing_the_probing_job_hands_the_connection_check_to_another_waiting_job() {
    let harness = GateHarness::start(Duration::from_millis(30)).await;
    harness
        .engine
        .update_settings(hentaipaw_engine::Settings {
            download_root: harness.download_root(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
            output_mode: Default::default(),
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        })
        .await
        .expect("save test settings");
    let first = 9_821_101u64;
    let second = 9_821_102u64;
    let first_paths = publish_article(&harness.site, first, 1);
    let second_paths = publish_article(&harness.site, second, 1);
    let probe_gate = Arc::new(tokio::sync::Notify::new());
    harness.gate.hold_probes(Arc::clone(&probe_gate));

    let first_submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, first)).await;
    let second_submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, second)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;

    // 첫 확인 요청이 어느 작업의 요청인지 보고, 그 작업을 일시정지한다.
    wait_for_condition("the first probe is held", || {
        harness.gate.probes.load(Ordering::SeqCst) >= 1
    })
    .await;
    let probing_path = harness.gate.probe_paths()[0].clone();
    let probing_job = harness
        .engine
        .snapshot()
        .jobs
        .iter()
        .find(|job| probing_path.ends_with(&format!("/{}", job.article_id)))
        .expect("the probe belongs to a waiting job")
        .id
        .clone();
    let other_job = if probing_job == first_submitted.id {
        second_submitted.id.clone()
    } else {
        first_submitted.id.clone()
    };

    let paused_snapshot = tokio::time::timeout(
        Duration::from_secs(3),
        harness.engine.pause_job(&probing_job),
    )
    .await
    .expect("확인 중인 작업도 바로 일시정지된다")
    .expect("pause is accepted");
    assert_eq!(paused_snapshot.hold, Some(QueueHold::NetworkBlocked));
    assert_eq!(
        paused_snapshot
            .jobs
            .iter()
            .find(|job| job.id == probing_job)
            .expect("paused job")
            .status,
        JobStatus::Paused
    );

    // 이제 다른 작업이 이어서 확인한다. 연결을 돌려주면 그 작업이 이어서 끝난다.
    harness.gate.recover();
    harness.gate.release_probes();
    probe_gate.notify_one();
    let completed_other = wait_for_terminal(&harness.engine, &other_job).await;
    assert_eq!(
        completed_other.status,
        JobStatus::Completed,
        "{:?}",
        completed_other.error
    );
    assert_eq!(harness.engine.snapshot().hold, None);
    assert!(
        harness.gate.probes.load(Ordering::SeqCst) >= 2,
        "멈춘 확인을 다른 작업이 이어서 한다"
    );
    assert!(
        harness
            .gate
            .probe_paths()
            .iter()
            .any(|path| probing_path != *path),
        "다른 작업의 요청으로 확인한다"
    );

    // 일시정지한 작업은 보류가 풀려도 일시정지로 남는다.
    let paused = harness
        .engine
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == probing_job)
        .expect("paused job");
    assert_eq!(paused.status, JobStatus::Paused);
    let other_paths = if other_job == first_submitted.id {
        &first_paths
    } else {
        &second_paths
    };
    assert_eq!(request_count(&harness.site, &other_paths[0]), 1);
    harness.engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// rejected 판정과 세션 세대 경합
// ---------------------------------------------------------------------------

/// 시험용 전송을 끼운 엔진. 실제 SQLite와 임시 폴더를 쓴다.
struct ScriptedEngine {
    engine: DownloaderEngine,
    clearance: Arc<TestClearanceProvider>,
    _downloads: tempfile::TempDir,
}

impl ScriptedEngine {
    async fn start(site: &TestSite, transport: Arc<dyn SiteTransport>) -> Self {
        let downloads = tempfile::tempdir().expect("temp root");
        let config = EngineConfig::new(site.base_url().clone(), downloads.path().join("downloads"))
            .expect("engine config");
        let clearance = TestClearanceProvider::new();
        let engine = open_test_engine(
            config,
            downloads.path().join("data"),
            transport,
            clearance.clone(),
        )
        .await
        .expect("open engine");
        engine
            .update_settings(hentaipaw_engine::Settings {
                download_root: downloads.path().join("downloads"),
                metadata_sidecars: true,
                output_template: "{id}".to_string(),
                output_mode: Default::default(),
                max_concurrent_jobs: 2,
                max_concurrent_slides_per_job: 4,
                max_concurrent_requests: 8,
                listing_batch_pages: 10,
                proxy: Default::default(),
            })
            .await
            .expect("save test settings");
        Self {
            engine,
            clearance,
            _downloads: downloads,
        }
    }
}

fn scripted_inner_transport(
    site: &TestSite,
    probe_interval: Duration,
) -> Arc<ReqwestSiteTransport> {
    Arc::new(
        ReqwestSiteTransport::with_policy(
            SiteOrigin::from_url(site.base_url()).expect("site origin"),
            Duration::from_secs(5),
            fast_retry_with_probe_interval(probe_interval),
        )
        .expect("test transport"),
    )
}

/// 챌린지를 받은 뒤 세대를 비교하는 순간 새 세션을 설치해, 챌린지 보고 직전에
/// 세대가 바뀌는 경합을 만든다. 챌린지 뒤의 첫 `session_generation` 호출은 예전
/// 세대 값을 돌려주면서 준비해 둔 세션을 설치한다.
struct RaceInstallTransport {
    inner: Arc<ReqwestSiteTransport>,
    pending_session: Mutex<Option<VerifiedSession>>,
    challenge_returned: AtomicBool,
    challenged: AtomicBool,
}

#[async_trait]
impl SiteTransport for RaceInstallTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        if !self.challenged.swap(true, Ordering::SeqCst) {
            self.challenge_returned.store(true, Ordering::SeqCst);
            return FetchOutcome {
                generation: self.inner.session_generation(),
                result: Err(TransportError::ChallengeRequired(request.url)),
            };
        }
        self.inner.fetch(request).await
    }

    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration> {
        self.inner.response_retry_delay(retry_index, error)
    }

    fn session_generation(&self) -> u64 {
        if self.challenge_returned.swap(false, Ordering::SeqCst) {
            let generation = self.inner.session_generation();
            let session = self
                .pending_session
                .lock()
                .expect("pending session lock")
                .take()
                .expect("the race session is prepared");
            self.inner
                .install_session(session)
                .expect("the raced session installs");
            return generation;
        }
        self.inner.session_generation()
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.inner.session_changes()
    }

    fn connection_probe_interval(&self) -> Duration {
        self.inner.connection_probe_interval()
    }

    async fn probe(&self, request: SiteRequest) -> bool {
        self.inner.probe(request).await
    }
}

/// 챌린지 보고 직전에 새 세션이 설치되어도 지나간 세대를 기다리는 보류를 걸지
/// 않고 지금 세션으로 다시 보낸다.
#[tokio::test]
async fn a_session_installed_before_the_challenge_report_does_not_leave_a_stale_hold() {
    let site = TestSite::start().await;
    let article_id = 9_822_101u64;
    publish_article(&site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let inner = scripted_inner_transport(&site, Duration::from_millis(30));
    let pending_session = verified_test_session(&inner, &site.url("/verify-ok"), "raced").await;
    let transport = Arc::new(RaceInstallTransport {
        inner: Arc::clone(&inner),
        pending_session: Mutex::new(Some(pending_session)),
        challenge_returned: AtomicBool::new(false),
        challenged: AtomicBool::new(false),
    });
    let harness = ScriptedEngine::start(&site, transport).await;
    let submitted = submit_one_article(&harness.engine, &article_url(&site, article_id)).await;

    let completed = tokio::time::timeout(
        Duration::from_secs(3),
        wait_for_terminal(&harness.engine, &submitted.id),
    )
    .await
    .expect("세션 설치가 챌린지 보고 전에 지나가도 보류에 멈추면 안 된다");
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(inner.session_generation(), 1);
    assert_eq!(
        harness.clearance.calls(),
        0,
        "이미 지나간 세대의 챌린지로 새 인증을 시작하지 않는다"
    );
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

/// 연결 예산을 다 쓴 뒤 새 세대가 설치되고 다른 요청이 성공한 다음에야 이 요청이
/// 챌린지를 받도록 시험한다. `recovered` 전에는 모든 `fetch`가 예산 소진으로 끝나고,
/// 세대가 바뀐 뒤 `challenged_path` 요청은 `challenge_release`를 기다렸다가
/// 챌린지로 끝난다.
struct ExhaustedThenChallengeTransport {
    inner: Arc<ReqwestSiteTransport>,
    challenged_path: String,
    recovered: AtomicBool,
    challenge_release: tokio::sync::Notify,
    waiting_for_challenge: AtomicBool,
}

#[async_trait]
impl SiteTransport for ExhaustedThenChallengeTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        if request.url.path() == self.challenged_path && self.inner.session_generation() > 0 {
            // 실제 전송을 거쳐 전송 단계에서 차례 표를 넘긴 뒤, 챌린지 응답만
            // 시험자가 놓을 때까지 늦춘다.
            let sent = self.inner.fetch(request.clone()).await;
            assert!(
                sent.result.is_ok(),
                "챌린지를 돌려주기 전에 요청이 실제 전송을 거쳐야 한다: {:?}",
                sent.result
            );
            self.waiting_for_challenge.store(true, Ordering::SeqCst);
            self.challenge_release.notified().await;
            return FetchOutcome {
                generation: self.inner.session_generation(),
                result: Err(TransportError::ChallengeRequired(request.url)),
            };
        }
        if !self.recovered.load(Ordering::SeqCst) {
            return FetchOutcome {
                generation: self.inner.session_generation(),
                result: Err(TransportError::ConnectionResetExhausted),
            };
        }
        self.inner.fetch(request).await
    }

    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration> {
        self.inner.response_retry_delay(retry_index, error)
    }

    fn session_generation(&self) -> u64 {
        self.inner.session_generation()
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.inner.session_changes()
    }

    fn connection_probe_interval(&self) -> Duration {
        self.inner.connection_probe_interval()
    }

    async fn probe(&self, _request: SiteRequest) -> bool {
        self.recovered.load(Ordering::SeqCst)
    }
}

/// 연결 예산을 다 쓴 뒤 세대가 바뀌고 새 세대로 성공한 요청이 있는 상태의
/// 챌린지는 rejected가 아니라 새 보류다(계약 9).
#[tokio::test]
async fn a_challenge_after_network_exhaustion_and_a_new_session_success_is_a_fresh_hold() {
    let site = TestSite::start().await;
    let challenged_id = 9_822_201u64;
    let successful_id = 9_822_202u64;
    publish_article(&site, challenged_id, 1);
    publish_article(&site, successful_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let inner = scripted_inner_transport(&site, Duration::from_millis(30));
    let transport = Arc::new(ExhaustedThenChallengeTransport {
        inner: Arc::clone(&inner),
        challenged_path: format!("/articles/{challenged_id}"),
        recovered: AtomicBool::new(false),
        challenge_release: tokio::sync::Notify::new(),
        waiting_for_challenge: AtomicBool::new(false),
    });
    let harness =
        ScriptedEngine::start(&site, Arc::clone(&transport) as Arc<dyn SiteTransport>).await;

    let _challenged = submit_one_article(&harness.engine, &article_url(&site, challenged_id)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;
    assert_eq!(harness.clearance.calls(), 0);

    // 네트워크 보류 중에 새 세대를 설치하고, 보류가 풀린 뒤 다른 작업이 새 세대로
    // 성공한다. 챌린지 받은 요청은 그 성공을 기다렸다가 다시 챌린지를 받는다.
    let successful = submit_one_article(&harness.engine, &article_url(&site, successful_id)).await;
    install_verified_session(&inner, &site.url("/verify-ok"), "renewed").await;
    assert_eq!(inner.session_generation(), 1);
    transport.recovered.store(true, Ordering::SeqCst);

    let successful_done = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_terminal(&harness.engine, &successful.id),
    )
    .await
    .expect("보류가 풀리면 기다리던 다른 작업이 새 세대로 성공한다");
    assert_eq!(
        successful_done.status,
        JobStatus::Completed,
        "{:?}",
        successful_done.error
    );
    wait_for_condition(
        "the challenged request is retried and waits for its challenge",
        || transport.waiting_for_challenge.load(Ordering::SeqCst),
    )
    .await;
    assert_eq!(
        harness.clearance.calls(),
        0,
        "새 세대로 성공한 요청이 있으면 지난 연결 예산 소진은 rejected의 근거가 아니다"
    );

    transport.challenge_release.notify_one();
    let held = wait_for_hold(&harness.engine, |hold| {
        matches!(hold, Some(QueueHold::ClearanceRequired { .. }))
    })
    .await;
    assert_eq!(
        held.hold,
        Some(QueueHold::ClearanceRequired { rejected: false }),
        "이 요청은 이전에 챌린지를 받은 적이 없고 새 세대에 성공이 있으므로 rejected가 아니다"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    assert_eq!(harness.clearance.calls(), 1);
    harness.engine.shutdown().await;
}

/// 같은 세대에서 챌린지를 두 번 받는 시험용 전송. `challenged_path`의 첫 요청은
/// `first_release`를 기다렸다가 챌린지로 끝나고 두 번째 요청도 챌린지로 끝난다.
/// `recovered` 전에는 `exhausted_path` 요청이 예산 소진으로 끝나 네트워크 보류를
/// 만든다.
struct SameGenerationChallengeTransport {
    inner: Arc<ReqwestSiteTransport>,
    challenged_path: String,
    exhausted_path: String,
    challenged_fetches: AtomicUsize,
    first_challenge_waiting: AtomicBool,
    first_release: tokio::sync::Notify,
    recovered: AtomicBool,
}

#[async_trait]
impl SiteTransport for SameGenerationChallengeTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        if request.url.path() == self.challenged_path {
            if self.challenged_fetches.fetch_add(1, Ordering::SeqCst) == 0 {
                self.first_challenge_waiting.store(true, Ordering::SeqCst);
                self.first_release.notified().await;
            }
            return FetchOutcome {
                generation: self.inner.session_generation(),
                result: Err(TransportError::ChallengeRequired(request.url)),
            };
        }
        if request.url.path() == self.exhausted_path && !self.recovered.load(Ordering::SeqCst) {
            return FetchOutcome {
                generation: self.inner.session_generation(),
                result: Err(TransportError::ConnectionResetExhausted),
            };
        }
        self.inner.fetch(request).await
    }

    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration> {
        self.inner.response_retry_delay(retry_index, error)
    }

    fn session_generation(&self) -> u64 {
        self.inner.session_generation()
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.inner.session_changes()
    }

    fn connection_probe_interval(&self) -> Duration {
        self.inner.connection_probe_interval()
    }

    async fn probe(&self, _request: SiteRequest) -> bool {
        self.recovered.load(Ordering::SeqCst)
    }
}

/// 네트워크 보류 중에 같은 세대에서 챌린지를 두 번 받은 것은 rejected가 아니다.
/// 이전에 챌린지를 받았더라도 그 세대가 지금 세대와 같으면 다시 인증을 거부하지
/// 않는다.
#[tokio::test]
async fn two_challenges_in_the_same_generation_during_a_network_hold_are_not_rejected() {
    let site = TestSite::start().await;
    let proven_id = 9_822_301u64;
    let challenged_id = 9_822_302u64;
    let exhausted_id = 9_822_303u64;
    publish_article(&site, proven_id, 1);
    publish_article(&site, challenged_id, 1);
    publish_article(&site, exhausted_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let inner = scripted_inner_transport(&site, Duration::from_millis(30));
    let transport = Arc::new(SameGenerationChallengeTransport {
        inner: Arc::clone(&inner),
        challenged_path: format!("/articles/{challenged_id}"),
        exhausted_path: format!("/articles/{exhausted_id}"),
        challenged_fetches: AtomicUsize::new(0),
        first_challenge_waiting: AtomicBool::new(false),
        first_release: tokio::sync::Notify::new(),
        recovered: AtomicBool::new(false),
    });
    let harness =
        ScriptedEngine::start(&site, Arc::clone(&transport) as Arc<dyn SiteTransport>).await;

    // 세대 1을 설치하고 그 세대로 성공한 요청을 만든다.
    install_verified_session(&inner, &site.url("/verify-ok"), "proven").await;
    assert_eq!(inner.session_generation(), 1);
    let proven = submit_one_article(&harness.engine, &article_url(&site, proven_id)).await;
    let proven_done = wait_for_terminal(&harness.engine, &proven.id).await;
    assert_eq!(
        proven_done.status,
        JobStatus::Completed,
        "{:?}",
        proven_done.error
    );

    // 첫 챌린지를 받을 요청을 보내 두고, 다른 요청의 연결 예산 소진으로 네트워크
    // 보류를 건다.
    let _challenged = submit_one_article(&harness.engine, &article_url(&site, challenged_id)).await;
    wait_for_condition("the first challenge request is in flight", || {
        transport.first_challenge_waiting.load(Ordering::SeqCst)
    })
    .await;
    let _exhausted = submit_one_article(&harness.engine, &article_url(&site, exhausted_id)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;

    // 네트워크 보류가 남아 있는 동안 첫 챌린지를 처리하게 한다.
    transport.first_release.notify_one();
    tokio::time::sleep(Duration::from_millis(20)).await;
    assert_eq!(
        harness.clearance.calls(),
        0,
        "네트워크 보류 중에 받은 첫 챌린지는 새 인증 흐름을 시작하지 않는다"
    );

    // 연결이 돌아오면 같은 세대에서 다시 시도하고 또 챌린지를 받는다.
    transport.recovered.store(true, Ordering::SeqCst);
    let held = wait_for_hold(&harness.engine, |hold| {
        matches!(hold, Some(QueueHold::ClearanceRequired { .. }))
    })
    .await;
    assert_eq!(
        held.hold,
        Some(QueueHold::ClearanceRequired { rejected: false }),
        "같은 세대에서 받은 두 번째 챌린지는 rejected가 아니다"
    );
    assert_eq!(transport.challenged_fetches.load(Ordering::SeqCst), 2);
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    assert_eq!(harness.clearance.calls(), 1);
    harness.engine.shutdown().await;
}

/// 이전 세대에서 챌린지를 받은 요청이 새 세대에서 다시 챌린지를 받도록 시험한다.
/// `challenged_path` 요청은 세대 0과 새 세대 모두 챌린지로 끝나고, 새 세대의
/// 재시도는 `retry_release`를 기다렸다가 챌린지로 끝난다.
struct PriorGenerationChallengeTransport {
    inner: Arc<ReqwestSiteTransport>,
    challenged_path: String,
    retry_waiting: AtomicBool,
    retry_release: tokio::sync::Notify,
}

#[async_trait]
impl SiteTransport for PriorGenerationChallengeTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        if request.url.path() == self.challenged_path {
            if self.inner.session_generation() > 0 {
                self.retry_waiting.store(true, Ordering::SeqCst);
                self.retry_release.notified().await;
            }
            return FetchOutcome {
                generation: self.inner.session_generation(),
                result: Err(TransportError::ChallengeRequired(request.url)),
            };
        }
        self.inner.fetch(request).await
    }

    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration> {
        self.inner.response_retry_delay(retry_index, error)
    }

    fn session_generation(&self) -> u64 {
        self.inner.session_generation()
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.inner.session_changes()
    }

    fn connection_probe_interval(&self) -> Duration {
        self.inner.connection_probe_interval()
    }

    async fn probe(&self, request: SiteRequest) -> bool {
        self.inner.probe(request).await
    }
}

/// 이전 세대에서 챌린지를 받은 요청이 새 세대에서 다시 챌린지를 받으면, 새 세대에
/// 성공한 요청이 있어도 rejected다(계약 9).
#[tokio::test]
async fn a_challenge_after_a_previous_generation_challenge_is_rejected_despite_a_new_session_success(
) {
    let site = TestSite::start().await;
    let challenged_id = 9_822_401u64;
    let successful_id = 9_822_402u64;
    publish_article(&site, challenged_id, 1);
    publish_article(&site, successful_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let inner = scripted_inner_transport(&site, Duration::from_millis(30));
    let transport = Arc::new(PriorGenerationChallengeTransport {
        inner: Arc::clone(&inner),
        challenged_path: format!("/articles/{challenged_id}"),
        retry_waiting: AtomicBool::new(false),
        retry_release: tokio::sync::Notify::new(),
    });
    let harness =
        ScriptedEngine::start(&site, Arc::clone(&transport) as Arc<dyn SiteTransport>).await;

    let _challenged = submit_one_article(&harness.engine, &article_url(&site, challenged_id)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    assert_eq!(harness.clearance.rejecteds(), vec![false]);

    // 보류 중에 다른 작업을 넣어 두고 새 세대를 설치한다. 새 세대에서 그 작업이
    // 먼저 성공한 뒤 챌린지 받은 요청이 다시 챌린지를 받는다.
    let successful = submit_one_article(&harness.engine, &article_url(&site, successful_id)).await;
    install_verified_session(&inner, &site.url("/verify-ok"), "renewed").await;
    assert_eq!(inner.session_generation(), 1);
    let successful_done = wait_for_terminal(&harness.engine, &successful.id).await;
    assert_eq!(
        successful_done.status,
        JobStatus::Completed,
        "{:?}",
        successful_done.error
    );
    wait_for_condition("the challenged request is retried", || {
        transport.retry_waiting.load(Ordering::SeqCst)
    })
    .await;

    transport.retry_release.notify_one();
    let held = wait_for_hold(&harness.engine, |hold| {
        matches!(hold, Some(QueueHold::ClearanceRequired { .. }))
    })
    .await;
    assert_eq!(
        held.hold,
        Some(QueueHold::ClearanceRequired { rejected: true }),
        "이전 세대에서 챌린지를 받아 다시 보낸 요청이 또 챌린지를 받으면 새 세대에 성공이 있어도 rejected다"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false, true]);
    assert_eq!(harness.clearance.calls(), 2);
    harness.engine.shutdown().await;
}

#[derive(Clone, Copy)]
enum CancelBeforeResult {
    Challenge,
    Exhausted,
}

/// 전송 결과를 돌려주기 직전에 같은 요청을 취소하는 전송. `wait_unless_cancelled`가
/// 취소를 먼저 보지 못한 채 이 결과가 도착하는 경합을 만든다.
struct CancelBeforeResultTransport {
    inner: Arc<ReqwestSiteTransport>,
    engine: Arc<OnceLock<DownloaderEngine>>,
    request_id: String,
    outcome: CancelBeforeResult,
}

#[async_trait]
impl SiteTransport for CancelBeforeResultTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        self.engine
            .get()
            .expect("the engine handle is installed")
            .cancel_listing(&self.request_id);
        let generation = self.inner.session_generation();
        let result = match self.outcome {
            CancelBeforeResult::Challenge => Err(TransportError::ChallengeRequired(request.url)),
            CancelBeforeResult::Exhausted => Err(TransportError::ConnectionResetExhausted),
        };
        FetchOutcome { generation, result }
    }

    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration> {
        self.inner.response_retry_delay(retry_index, error)
    }

    fn session_generation(&self) -> u64 {
        self.inner.session_generation()
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.inner.session_changes()
    }

    fn connection_probe_interval(&self) -> Duration {
        self.inner.connection_probe_interval()
    }

    async fn probe(&self, request: SiteRequest) -> bool {
        self.inner.probe(request).await
    }
}

/// N2: 등록된 목록 요청의 전송을 처리하는 도중 취소가 끝나고 같은 poll에서
/// 챌린지나 연결 예산 소진이 돌아와도 새 보류·스냅샷·인증 흐름을 만들지 않고
/// 취소 오류로 끝난다.
#[tokio::test]
async fn cancellation_during_the_final_transport_poll_leaves_no_hold_snapshot_or_clearance() {
    for (outcome, label) in [
        (CancelBeforeResult::Challenge, "challenge"),
        (CancelBeforeResult::Exhausted, "connection exhausted"),
    ] {
        let site = TestSite::start().await;
        let inner = scripted_inner_transport(&site, Duration::from_millis(30));
        let engine_slot = Arc::new(OnceLock::new());
        let request_id = "cancel-before-transport-result";
        let transport = Arc::new(CancelBeforeResultTransport {
            inner,
            engine: Arc::clone(&engine_slot),
            request_id: request_id.to_string(),
            outcome,
        });
        let harness =
            ScriptedEngine::start(&site, Arc::clone(&transport) as Arc<dyn SiteTransport>).await;
        assert!(
            engine_slot.set(harness.engine.clone()).is_ok(),
            "the engine handle installs once"
        );
        let before = harness.engine.snapshot();
        let listing_url = site.url("/artists/100001?page=2");

        let error = tokio::time::timeout(
            Duration::from_secs(2),
            harness.engine.load_listing(&listing_url, request_id, None),
        )
        .await
        .unwrap_or_else(|_| panic!("{label}: cancelled listing must end promptly"))
        .expect_err("a cancelled listing request must be rejected");
        assert_eq!(
            error.code,
            ErrorCode::InternalError,
            "{label}: unexpected error code: {}",
            error.message
        );
        assert!(
            error.message.to_lowercase().contains("cancel"),
            "{label}: cancelled message: {}",
            error.message
        );
        let after = harness.engine.snapshot();
        assert_eq!(
            after.hold, None,
            "{label}: a cancelled request must not leave a hold"
        );
        assert_eq!(
            after.revision, before.revision,
            "{label}: a cancelled request must not publish a snapshot"
        );
        assert_eq!(after, before, "{label}: state must remain unchanged");
        assert_eq!(
            harness.clearance.calls(),
            0,
            "{label}: a cancelled request must not start the clearance flow"
        );
        assert!(
            harness.clearance.received_urls().is_empty(),
            "{label}: no challenged URL may be reported"
        );
        harness.engine.shutdown().await;
    }
}
