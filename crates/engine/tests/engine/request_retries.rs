//! 문서와 Slide 요청의 자동 재시도, `Retry-After`, 재시도 대기 중 제어 시험.

use std::time::{Duration, Instant};

use crate::support::{
    request_count, submit_one_article, wait_for_terminal, EngineHarness, TestArticle, TestResponse,
    TestSite, VALID_WEBP,
};
use hentaipaw_engine::{ClearanceOutcome, ErrorCode, JobProgress, JobStatus, RetryPolicy};

fn publish_article(site: &TestSite, article_id: u64, slide_count: u32) -> Vec<String> {
    let mut article = TestArticle::new(article_id);
    let mut paths = Vec::new();
    for number in 1..=slide_count {
        let path = format!("/cdn/{article_id}/{number}.webp");
        site.serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        article.slide_urls.push(site.url(&path));
        paths.push(path);
    }
    site.publish(&article);
    paths
}

fn article_url(site: &TestSite, article_id: u64) -> String {
    site.url(&format!("/articles/{article_id}"))
}

fn viewer_path(article_id: u64) -> String {
    format!("/viewer?articleId={article_id}&page=1")
}

#[tokio::test]
async fn retries_document_and_slide_requests_on_5xx_429_and_response_timeout() {
    let retry = RetryPolicy {
        response_retry_initial_delay: Duration::from_millis(20),
        response_retry_max_delay: Duration::from_millis(80),
        ..RetryPolicy::default()
    };
    let harness = EngineHarness::start_with_policy(
        ClearanceOutcome::Unavailable,
        Duration::from_millis(150),
        retry,
    )
    .await;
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

    // 최대 3번 더 시도한 뒤에는 실패한다.
    let failing_id = 9_802_002u64;
    site.serve(
        &format!("/articles/{failing_id}"),
        TestResponse::status(503),
    );
    let failing = submit_one_article(&harness.engine, &article_url(site, failing_id)).await;
    let failed = wait_for_terminal(&harness.engine, &failing.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::HttpError);
    assert_eq!(error.status, Some(503));
    assert_eq!(
        request_count(site, &format!("/articles/{failing_id}")),
        4,
        "처음 1번 뒤 최대 3번 더 시도한다"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn honors_short_retry_after_and_does_not_retry_non_retryable_failures() {
    let retry = RetryPolicy {
        response_retry_initial_delay: Duration::from_millis(10),
        response_retry_max_delay: Duration::from_millis(20),
        ..RetryPolicy::default()
    };
    let harness = EngineHarness::start_with_policy(
        ClearanceOutcome::Unavailable,
        Duration::from_secs(5),
        retry,
    )
    .await;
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

    let challenged_id = 9_802_104u64;
    site.serve(
        &format!("/articles/{challenged_id}"),
        TestResponse::challenge(),
    );
    let calls_before = harness.clearance.calls();
    let challenged = submit_one_article(engine, &article_url(site, challenged_id)).await;
    let challenged_job = wait_for_terminal(engine, &challenged.id).await;
    assert_eq!(challenged_job.status, JobStatus::Failed);
    assert_eq!(
        challenged_job.error.unwrap().code,
        ErrorCode::ClearanceUnavailable
    );
    assert_eq!(harness.clearance.calls(), calls_before + 1);
    assert_eq!(
        request_count(site, &format!("/articles/{challenged_id}")),
        1
    );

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
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn response_retry_backoff_grows_and_exhausts_after_four_attempts() {
    let retry = RetryPolicy {
        response_retry_initial_delay: Duration::from_millis(80),
        response_retry_max_delay: Duration::from_secs(2),
        ..RetryPolicy::default()
    };
    let harness = EngineHarness::start_with_policy(
        ClearanceOutcome::Unavailable,
        Duration::from_secs(5),
        retry,
    )
    .await;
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
    assert_eq!(request_count(site, &format!("/articles/{article_id}")), 4);
    // 80ms의 80~100% + 160ms의 80~100% + 320ms의 80~100% = 최소 448ms.
    assert!(
        elapsed >= Duration::from_millis(400),
        "재시도 대기 시간은 갈수록 늘어난다: {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_millis(1600),
        "재시도 대기 시간은 정책에 맞게 제한된다: {elapsed:?}"
    );
    harness.engine.shutdown().await;
}
