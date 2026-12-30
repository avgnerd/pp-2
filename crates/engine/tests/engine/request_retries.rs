//! 문서와 Slide 요청의 자동 재시도, `Retry-After`, 재시도 대기 중 제어 시험.

use std::time::{Duration, Instant};

use time::format_description::well_known::Rfc2822;
use time::OffsetDateTime;

use crate::support::{
    article_url, fast_response_retry_policy, install_verified_session, publish_article,
    request_count, submit_one_article, verified_test_session, viewer_path, wait_for_condition,
    wait_for_hold, wait_for_terminal, EngineHarness, RawBodyServer, TestArticle, TestResponse,
};
use hentaipaw_engine::{ErrorCode, JobProgress, JobStatus, QueueHold, RetryPolicy, SiteTransport};

#[tokio::test]
async fn retries_document_and_slide_requests_on_5xx_429_and_response_timeout() {
    let retry = RetryPolicy {
        response_retry_initial_delay: Duration::from_millis(20),
        rate_limit_retry_initial_delay: Duration::from_millis(20),
        ..RetryPolicy::default()
    };
    let harness = EngineHarness::start_with_policy(Duration::from_millis(150), retry).await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_802_001u64;
    let paths = publish_article(site, article_id, 3);
    site.serve_sequence(
        &format!("/articles/{article_id}"),
        vec![TestResponse::status(503), TestResponse::status(503)],
    );
    site.serve_sequence(&viewer_path(article_id), vec![TestResponse::status(500)]);
    site.serve_sequence(
        &paths[0],
        vec![TestResponse::status(503), TestResponse::status(503)],
    );
    site.serve_sequence(&paths[1], vec![TestResponse::status(429)]);
    let _timeout_gate = site.hold_response(&paths[2]);

    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.progress,
        JobProgress {
            completed: 3,
            total: Some(3),
            bytes_per_second: None,
        }
    );
    assert_eq!(
        request_count(site, &format!("/articles/{article_id}")),
        3,
        "Article 문서의 5xx는 첫 시도 뒤 두 번 더 시도한다"
    );
    assert_eq!(
        request_count(site, &viewer_path(article_id)),
        2,
        "viewer 문서의 5xx도 다시 시도한다"
    );
    assert_eq!(request_count(site, &paths[0]), 3);
    assert_eq!(request_count(site, &paths[1]), 2);
    assert_eq!(
        request_count(site, &paths[2]),
        2,
        "응답 시간 초과 뒤 다시 시도해 성공한다"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn honors_short_retry_after_and_does_not_retry_non_retryable_failures() {
    let retry = RetryPolicy {
        response_retry_initial_delay: Duration::from_millis(10),
        ..RetryPolicy::default()
    };
    let harness = EngineHarness::start_with_policy(Duration::from_secs(5), retry).await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    let limited_id = 9_802_101u64;
    publish_article(site, limited_id, 1);
    site.serve_sequence(
        &format!("/articles/{limited_id}"),
        vec![TestResponse::status(429).with_header("retry-after", "1")],
    );
    let started = Instant::now();
    let submitted = submit_one_article(engine, &article_url(site, limited_id)).await;
    let completed = wait_for_terminal(engine, &submitted.id).await;
    let elapsed = started.elapsed();
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert!(
        elapsed >= Duration::from_millis(1000),
        "Retry-After 1초는 적어도 그만큼 기다려야 한다: {elapsed:?}"
    );
    assert_eq!(request_count(site, &format!("/articles/{limited_id}")), 2);

    // 404, 403, 챌린지, 잘못된 내용은 자동으로 다시 시도하지 않는다.
    let missing_id = 9_802_102u64;
    site.serve(
        &format!("/articles/{missing_id}"),
        TestResponse::status(404),
    );
    let missing = submit_one_article(engine, &article_url(site, missing_id)).await;
    let missing_job = wait_for_terminal(engine, &missing.id).await;
    assert_eq!(missing_job.status, JobStatus::Failed);
    assert_eq!(missing_job.error.unwrap().code, ErrorCode::NotFound);
    assert_eq!(request_count(site, &format!("/articles/{missing_id}")), 1);

    let denied_id = 9_802_103u64;
    site.serve(&format!("/articles/{denied_id}"), TestResponse::status(403));
    let denied = submit_one_article(engine, &article_url(site, denied_id)).await;
    let denied_job = wait_for_terminal(engine, &denied.id).await;
    assert_eq!(denied_job.status, JobStatus::Failed);
    assert_eq!(denied_job.error.unwrap().code, ErrorCode::AccessDenied);
    assert_eq!(request_count(site, &format!("/articles/{denied_id}")), 1);

    let invalid_id = 9_802_105u64;
    let invalid_paths = publish_article(site, invalid_id, 1);
    site.serve(
        &invalid_paths[0],
        TestResponse::bytes(b"this is not an image".to_vec()),
    );
    let invalid = submit_one_article(engine, &article_url(site, invalid_id)).await;
    let invalid_job = wait_for_terminal(engine, &invalid.id).await;
    assert_eq!(invalid_job.status, JobStatus::Failed);
    assert_eq!(
        invalid_job.error.unwrap().code,
        ErrorCode::UnexpectedContent
    );
    assert_eq!(request_count(site, &invalid_paths[0]), 1);

    let missing_slide_id = 9_802_106u64;
    let missing_slide_paths = publish_article(site, missing_slide_id, 1);
    site.serve(&missing_slide_paths[0], TestResponse::status(404));
    let missing_slide = submit_one_article(engine, &article_url(site, missing_slide_id)).await;
    let missing_slide_job = wait_for_terminal(engine, &missing_slide.id).await;
    assert_eq!(missing_slide_job.status, JobStatus::Failed);
    assert_eq!(missing_slide_job.error.unwrap().code, ErrorCode::NotFound);
    assert_eq!(request_count(site, &missing_slide_paths[0]), 1);

    // 챌린지는 응답 자동 재시도 대상이 아니다. 보류를 걸고 요청을 한 번만 보낸다.
    let challenged_id = 9_802_104u64;
    site.serve(
        &format!("/articles/{challenged_id}"),
        TestResponse::challenge(),
    );
    let calls_before = harness.clearance.calls();
    let challenged = submit_one_article(engine, &article_url(site, challenged_id)).await;
    let held = wait_for_hold(engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    let challenged_job = held
        .jobs
        .iter()
        .find(|job| job.id == challenged.id)
        .expect("challenged job");
    assert_eq!(
        challenged_job.status,
        JobStatus::Resolving,
        "a challenge holds the job instead of failing it"
    );
    assert!(challenged_job.error.is_none());
    assert_eq!(harness.clearance.calls(), calls_before + 1);
    assert_eq!(
        request_count(site, &format!("/articles/{challenged_id}")),
        1,
        "a challenge is not response-retried"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn response_retry_backoff_grows_and_exhausts_after_four_attempts() {
    let retry = RetryPolicy {
        response_retry_initial_delay: Duration::from_millis(80),
        ..RetryPolicy::default()
    };
    let harness = EngineHarness::start_with_policy(Duration::from_secs(5), retry).await;
    let site = &harness.site;
    let article_id = 9_802_201u64;
    site.serve(
        &format!("/articles/{article_id}"),
        TestResponse::status(503),
    );
    let started = Instant::now();
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    let elapsed = started.elapsed();
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::HttpError);
    assert_eq!(error.status, Some(503));
    assert_eq!(
        request_count(site, &format!("/articles/{article_id}")),
        4,
        "처음 1번 뒤 최대 3번 더 시도한다"
    );
    // 80ms의 80~100% + 160ms의 80~100% + 320ms의 80~100% = 최소 448ms.
    // 기본값(1초 시작)을 쓰면 5.6초 이상이므로, 부하가 있어도 4초 안에 끝나야 한다.
    assert!(
        elapsed >= Duration::from_millis(400),
        "재시도 대기 시간은 갈수록 늘어난다: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(4),
        "재시도 대기 시간은 정책에 맞게 제한된다: {elapsed:?}"
    );
    harness.engine.shutdown().await;
}

/// 응답 재시도를 기다리는 동안 다른 작업의 챌린지로 보류가 걸리면, 대기하던
/// 재시도도 보류가 풀릴 때까지 나가지 않는다(계약 2·3).
#[tokio::test]
async fn a_response_retry_waits_for_a_hold_that_starts_during_its_backoff() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(5),
        RetryPolicy {
            response_retry_initial_delay: Duration::from_millis(10),
            attempt_timeout: Duration::from_millis(100),
            ..fast_response_retry_policy()
        },
    )
    .await;
    harness.use_id_template().await;
    let site = &harness.site;
    let waiting_id = 9_802_401u64;
    let challenged_id = 9_802_402u64;
    let waiting_path = format!("/articles/{waiting_id}");
    let challenged_path = format!("/articles/{challenged_id}");
    publish_article(site, waiting_id, 1);
    publish_article(site, challenged_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.serve_sequence(
        &waiting_path,
        vec![TestResponse::status(429).with_header("retry-after", "3")],
    );
    site.challenge_path_next(&challenged_path, 1);

    let waiting_gate = site.hold_response(&waiting_path);
    let challenged_gate = site.hold_response(&challenged_path);
    let waiting = submit_one_article(&harness.engine, &article_url(site, waiting_id)).await;
    let challenged = submit_one_article(&harness.engine, &article_url(site, challenged_id)).await;
    wait_for_condition("both requests reach the server", || {
        request_count(site, &waiting_path) == 1 && request_count(site, &challenged_path) == 1
    })
    .await;

    // 작업 A가 429를 받아 재시도를 기다리는 동안 작업 B가 챌린지를 받아 보류를 건다.
    waiting_gate.release();
    challenged_gate.release();
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    assert_eq!(
        held.hold,
        Some(QueueHold::ClearanceRequired { rejected: false })
    );

    // 재시도 예정 시각(3초)이 지난 뒤에도 보류 중에는 요청이 나가지 않는다.
    tokio::time::sleep(Duration::from_millis(3400)).await;
    assert_eq!(
        request_count(site, &waiting_path),
        1,
        "보류 중에는 응답 재시도를 보내지 않는다"
    );
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::ClearanceRequired { rejected: false })
    );

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    for submitted in [&waiting, &challenged] {
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;
        assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    }
    assert_eq!(request_count(site, &waiting_path), 2);
    assert_eq!(request_count(site, &challenged_path), 2);
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

/// 응답 재시도를 기다리는 동안 새 세대가 설치되면, 그 세대로 보낸 재시도가 받은
/// 첫 챌린지는 rejected 보류다(계약 6·9).
#[tokio::test]
async fn a_challenge_on_a_response_retry_after_a_new_session_is_rejected() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(5),
        RetryPolicy {
            response_retry_initial_delay: Duration::from_millis(10),
            ..RetryPolicy::default()
        },
    )
    .await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_802_411u64;
    let article_path = format!("/articles/{article_id}");
    publish_article(site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.serve_sequence(
        &article_path,
        vec![
            TestResponse::status(429).with_header("retry-after", "3"),
            TestResponse::challenge(),
        ],
    );
    // 확인 요청도 같은 서버의 429 대기를 함께 기다리므로, 세션 확인은 작업을
    // 내보내기 전에 끝내 두고 대기 중에는 설치만 한다.
    let prepared =
        verified_test_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_for_condition("the first request receives its 429", || {
        request_count(site, &article_path) == 1
    })
    .await;

    // 첫 요청이 429를 기다리는 동안 세대 1이 설치된다.
    harness
        .transport
        .install_session(prepared)
        .expect("the prepared session installs");
    assert_eq!(harness.transport.session_generation(), 1);

    let outcome = tokio::time::timeout(Duration::from_secs(8), async {
        tokio::select! {
            held = wait_for_hold(&harness.engine, |hold| {
                matches!(hold, Some(QueueHold::ClearanceRequired { .. }))
            }) => Ok(held),
            job = wait_for_terminal(&harness.engine, &submitted.id) => Err(job),
        }
    })
    .await
    .expect("새 세대로 다시 보낸 첫 챌린지는 보류를 걸어야 한다");
    let held = match outcome {
        Ok(held) => held,
        Err(job) => panic!(
            "새 세대의 첫 챌린지가 보류 없이 지나갔다: status={:?} error={:?}",
            job.status, job.error
        ),
    };
    assert_eq!(
        held.hold,
        Some(QueueHold::ClearanceRequired { rejected: true }),
        "새 세대로 성공한 요청이 없는 상태의 첫 챌린지는 rejected다"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![true]);
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(
        request_count(site, &article_path),
        2,
        "429와 새 세대로 보낸 한 번의 재시도"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        request_count(site, &article_path),
        2,
        "rejected 보류는 저절로 다시 보내지 않는다"
    );
    harness.engine.shutdown().await;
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

/// 보류를 거치더라도 응답 자동 재시도 횟수는 이어진다. 503 세 번 뒤 연결 예산이
/// 소진돼 네트워크 보류가 걸리고, 보류가 풀린 뒤 다시 503을 받으면 바로 실패한다(계약 11).
#[tokio::test]
async fn response_retry_count_survives_a_network_hold() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(5),
        RetryPolicy {
            budget: Duration::from_millis(200),
            interval: Duration::from_millis(20),
            attempt_timeout: Duration::from_millis(50),
            response_retry_initial_delay: Duration::from_millis(10),
            connection_probe_interval: Duration::from_millis(20),
            ..RetryPolicy::default()
        },
    )
    .await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_802_421u64;
    let article_path = format!("/articles/{article_id}");
    publish_article(site, article_id, 1);
    let stalling = stalling_connections().await;
    let redirect = format!("https://127.0.0.1:{}/stall", stalling.port);
    site.serve_sequence(
        &article_path,
        vec![
            TestResponse::status(503),
            TestResponse::status(503),
            TestResponse::status(503),
            TestResponse::status(302).with_header("location", &redirect),
            TestResponse::status(503),
            TestResponse::status(503),
            TestResponse::status(503),
            TestResponse::status(503),
            TestResponse::status(503),
            TestResponse::status(503),
        ],
    );

    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::HttpError);
    assert_eq!(error.status, Some(503));
    assert_eq!(
        request_count(site, &article_path),
        6,
        "503 세 번, 연결 예산 소진, 확인 요청, 보류 뒤 503 한 번"
    );
    harness.engine.shutdown().await;
}

/// 본문 중간에 끊긴 응답은 다시 보내지 않고, 응답 헤더가 늦으면 세 번 더 시도한다.
#[tokio::test]
async fn body_failures_are_not_retried_but_response_timeouts_retry_three_more_times() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_millis(150),
        RetryPolicy {
            response_retry_initial_delay: Duration::from_millis(10),
            ..fast_response_retry_policy()
        },
    )
    .await;
    harness.use_id_template().await;
    let site = &harness.site;

    let broken_server = RawBodyServer::truncate().await;
    let broken_id = 9_802_431u64;
    let mut broken_article = TestArticle::new(broken_id);
    broken_article.slide_urls = vec![broken_server.url(&format!("/cdn/{broken_id}/1.webp"))];
    site.publish(&broken_article);
    let broken = submit_one_article(&harness.engine, &article_url(site, broken_id)).await;
    let broken_job = wait_for_terminal(&harness.engine, &broken.id).await;
    assert_eq!(broken_job.status, JobStatus::Failed);
    let broken_error = broken_job.error.expect("explicit job failure");
    assert_eq!(broken_error.code, ErrorCode::NetworkError);
    assert_eq!(
        broken_server.requests(),
        1,
        "a body read failure must not be retried"
    );

    let slow_server = RawBodyServer::stall_headers().await;
    let slow_id = 9_802_432u64;
    let mut slow_article = TestArticle::new(slow_id);
    slow_article.slide_urls = vec![slow_server.url(&format!("/cdn/{slow_id}/1.webp"))];
    site.publish(&slow_article);
    let started = Instant::now();
    let slow = submit_one_article(&harness.engine, &article_url(site, slow_id)).await;
    let slow_job = wait_for_terminal(&harness.engine, &slow.id).await;
    assert_eq!(slow_job.status, JobStatus::Failed);
    let slow_error = slow_job.error.expect("explicit job failure");
    assert_eq!(slow_error.code, ErrorCode::NetworkError);
    assert!(
        slow_error.message.to_lowercase().contains("timed out"),
        "response timeout must be identified: {}",
        slow_error.message
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the response retries must use the shortened response delays, not the default delays or connect budget; took {:?}",
        started.elapsed()
    );
    assert_eq!(
        slow_server.requests(),
        4,
        "a response timeout gets the initial attempt plus three retries"
    );
    harness.engine.shutdown().await;
}

/// 응답 본문을 읽다 시간 초과가 나면 세 번 더 시도한다.
#[tokio::test]
async fn a_stalled_response_body_times_out_and_is_retried_three_more_times() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_millis(120),
        RetryPolicy {
            response_retry_initial_delay: Duration::from_millis(10),
            ..fast_response_retry_policy()
        },
    )
    .await;
    harness.use_id_template().await;
    let stalled = RawBodyServer::stall().await;
    let article_id = 9_802_441u64;
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![stalled.url(&format!("/cdn/{article_id}/1.webp"))];
    harness.site.publish(&article);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert!(
        error.message.to_lowercase().contains("timed out"),
        "a stalled response body must be a response timeout: {}",
        error.message
    );
    assert_eq!(
        stalled.requests(),
        4,
        "a body-read timeout gets the initial attempt plus three retries"
    );
    harness.engine.shutdown().await;
}

/// 60초를 넘는 `Retry-After` HTTP 날짜도 그대로 따른다. 시험은 실제로 2060년까지
/// 기다리지 않고, 작업이 실패하지 않은 채 대기 상태와 재개 시각을 알리며
/// 취소가 바로 통하는지 확인한다.
#[tokio::test]
async fn retry_after_http_date_over_the_limit_is_honored_without_failing() {
    let started = Instant::now();
    for (index, (header_value, label)) in [
        ("Thu, 01 Jan 2060 00:00:00 GMT", "imf-fixdate"),
        ("Thursday, 01-Jan-60 00:00:00 GMT", "rfc850"),
        ("Thu Jan  1 00:00:00 2060", "asctime"),
    ]
    .into_iter()
    .enumerate()
    {
        let harness = EngineHarness::start_with_policy(
            Duration::from_secs(1),
            RetryPolicy {
                response_retry_initial_delay: Duration::from_millis(10),
                rate_limit_retry_initial_delay: Duration::from_millis(10),
                ..fast_response_retry_policy()
            },
        )
        .await;
        harness.use_id_template().await;
        let site = &harness.site;
        let article_id = 9_802_451u64 + index as u64;
        let article_path = format!("/articles/{article_id}");
        site.serve(
            &article_path,
            TestResponse::status(429).with_header("retry-after", header_value),
        );
        let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
        wait_for_condition(&format!("{label}: the long Retry-After wait"), || {
            harness
                .engine
                .snapshot()
                .rate_limit
                .as_ref()
                .is_some_and(|state| {
                    state
                        .jobs
                        .iter()
                        .any(|wait| wait.job_id == submitted.id && wait.resume_at.year() == 2060)
                })
        })
        .await;
        let waiting = harness.engine.snapshot();
        let job = waiting
            .jobs
            .iter()
            .find(|job| job.id == submitted.id)
            .expect("waiting job");
        assert_eq!(job.status, JobStatus::Resolving, "{label}");
        assert!(job.error.is_none(), "{label}: {job:?}");
        assert_eq!(
            request_count(site, &article_path),
            1,
            "{label}: a Retry-After over 60 seconds must wait instead of retrying immediately"
        );
        let cancelled = tokio::time::timeout(
            Duration::from_secs(10),
            harness.engine.cancel_job(&submitted.id),
        )
        .await
        .expect("cancelling a long rate-limit wait must be immediate")
        .expect("cancel is accepted");
        assert_eq!(
            cancelled
                .jobs
                .iter()
                .find(|job| job.id == submitted.id)
                .expect("cancelled job")
                .status,
            JobStatus::Cancelled,
            "{label}"
        );
        harness.engine.shutdown().await;
    }
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "the test must not sleep through a far-future Retry-After: {:?}",
        started.elapsed()
    );
}

/// `Retry-After` HTTP 날짜가 가리키는 시각 전에는 다시 보내지 않는다.
#[tokio::test]
async fn retry_after_http_date_waits_until_that_time() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(1),
        RetryPolicy {
            response_retry_initial_delay: Duration::from_millis(10),
            ..fast_response_retry_policy()
        },
    )
    .await;
    harness.use_id_template().await;
    let site = &harness.site;
    let retry_at =
        OffsetDateTime::from_unix_timestamp(OffsetDateTime::now_utc().unix_timestamp() + 2)
            .expect("valid future timestamp");
    let retry_after = retry_at
        .format(&Rfc2822)
        .expect("format Retry-After HTTP date")
        .replace(" +0000", " GMT");
    assert!(retry_after.ends_with(" GMT"), "{retry_after}");
    let article_id = 9_802_461u64;
    let article_path = format!("/articles/{article_id}");
    publish_article(site, article_id, 1);
    site.serve_sequence(
        &article_path,
        vec![TestResponse::status(429).with_header("retry-after", &retry_after)],
    );
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    let arrivals: Vec<_> = site
        .requests()
        .into_iter()
        .filter(|request| request.path == article_path)
        .map(|request| request.arrived_at)
        .collect();
    assert_eq!(arrivals.len(), 2, "the first request is retried once");
    assert!(
        arrivals[0] < retry_at,
        "test setup must send the first request before the Retry-After date"
    );
    assert!(
        arrivals[1] >= retry_at,
        "the retry must not arrive before the Retry-After date: {:?} < {:?}",
        arrivals[1],
        retry_at
    );
    harness.engine.shutdown().await;
}

/// 지난 `Retry-After` HTTP 날짜는 0으로 보고 정상 백오프만큼만 기다린다.
#[tokio::test]
async fn retry_after_past_http_date_is_treated_as_zero() {
    let harness = EngineHarness::start_with_policy(
        Duration::from_secs(1),
        RetryPolicy {
            response_retry_initial_delay: Duration::from_millis(10),
            ..fast_response_retry_policy()
        },
    )
    .await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_802_471u64;
    let article_path = format!("/articles/{article_id}");
    publish_article(site, article_id, 1);
    site.serve_sequence(
        &article_path,
        vec![TestResponse::status(429).with_header("retry-after", "Wed, 21 Oct 2015 07:28:00 GMT")],
    );
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    assert_eq!(request_count(site, &article_path), 2);
    let arrivals: Vec<_> = site
        .requests()
        .into_iter()
        .filter(|request| request.path == article_path)
        .map(|request| request.arrived_at)
        .collect();
    assert_eq!(arrivals.len(), 2, "the first request is retried once");
    let gap_ms = (arrivals[1] - arrivals[0]).whole_milliseconds();
    assert!(
        gap_ms < 1_000,
        "a past Retry-After date must not wait: requests arrived {gap_ms}ms apart"
    );
    harness.engine.shutdown().await;
}
