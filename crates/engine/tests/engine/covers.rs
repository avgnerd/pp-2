//! 표지 저장소와 표지 요청(#41)의 엔진 통합 시험.

use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use hentaipaw_engine::{
    cover_path, CoverFormat, DownloaderEngine, EngineConfig, ErrorCode, FetchOutcome,
    ReqwestSiteTransport, SiteOrigin, SiteRequest, SiteTransport, TransportError, Url,
    COVERS_DIR_NAME, COVER_FAILURE_RETRY_DELAY, MAX_COVER_BYTES,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::support::{
    article_url, fast_response_retry_policy, large_webp, request_count, submit_one_article,
    viewer_path, wait_for_condition, wait_for_job, wait_for_terminal, DurableHarness,
    EngineHarness, TestArticle, TestClearanceProvider, TestResponse, TestSite, VALID_AVIF,
    VALID_GIF, VALID_JPEG, VALID_PNG, VALID_WEBP,
};
use hentaipaw_engine::JobStatus;

fn cover_route(article_id: u64) -> String {
    format!("/covers/{article_id}.webp")
}

fn url_for(site: &TestSite, route: &str) -> Url {
    Url::parse(&site.url(route)).expect("valid loopback cover URL")
}

fn publish_cover_article(site: &TestSite, article_id: u64, cover: &[u8]) {
    site.serve(
        &cover_route(article_id),
        TestResponse::bytes(cover.to_vec()),
    );
    let mut article = TestArticle::new(article_id);
    let slide = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide, TestResponse::bytes(VALID_WEBP.to_vec()));
    article.slide_urls = vec![site.url(&slide)];
    site.publish(&article);
}

async fn complete_cover_job(
    harness: &EngineHarness,
    article_id: u64,
    cover: &[u8],
) -> hentaipaw_engine::DownloadJob {
    publish_cover_article(&harness.site, article_id, cover);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    job
}

#[tokio::test]
async fn saved_cover_is_reused_after_restart_without_network() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_910_002u64;
    let route = cover_route(article_id);
    harness
        .site
        .serve(&route, TestResponse::bytes(VALID_PNG.to_vec()));
    let mut article = TestArticle::new(article_id);
    let slide = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide, TestResponse::bytes(VALID_WEBP.to_vec()));
    article.slide_urls = vec![harness.site.url(&slide)];
    harness.site.publish(&article);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let job = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);

    let first = harness
        .engine()
        .cover_for_article(article_id)
        .await
        .expect("completed job cover");
    assert_eq!(first.format, CoverFormat::Png);
    assert_eq!(first.bytes, VALID_PNG);
    assert_eq!(
        first.data_url(),
        format!("data:image/png;base64,{}", {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD.encode(VALID_PNG)
        })
    );
    assert_eq!(request_count(&harness.site, &route), 1);
    assert!(cover_path(&harness.data_root, article_id).is_file());

    harness.close().await;
    // 다시 켠 뒤 네트워크가 실패해도 저장된 파일은 그대로 보여야 한다.
    harness.site.serve(&route, TestResponse::status(500));
    harness.open().await;

    let stored = harness
        .engine()
        .stored_cover_for_article(article_id)
        .await
        .expect("stored cover after restart");
    assert_eq!(stored.bytes, VALID_PNG);
    let second = harness
        .engine()
        .cover_for_article(article_id)
        .await
        .expect("offline saved cover");
    assert_eq!(second.bytes, VALID_PNG);
    assert_eq!(
        request_count(&harness.site, &route),
        1,
        "restart must not fetch a saved cover again"
    );

    harness.close().await;
    fs::remove_file(cover_path(&harness.data_root, article_id)).expect("delete saved cover");
    harness
        .site
        .serve(&route, TestResponse::bytes(VALID_PNG.to_vec()));
    harness.open().await;
    let refetched = harness
        .engine()
        .cover_for_article(article_id)
        .await
        .expect("missing saved file is fetched again");
    assert_eq!(refetched.bytes, VALID_PNG);
    assert_eq!(request_count(&harness.site, &route), 2);
    harness.close().await;
}

#[tokio::test]
async fn missing_metadata_is_not_a_cover_failure_and_arrival_allows_immediate_fetch() {
    let harness = EngineHarness::start().await;
    let article_id = 9_910_101u64;
    let route = cover_route(article_id);
    harness
        .site
        .serve(&route, TestResponse::bytes(VALID_GIF.to_vec()));
    let mut article = TestArticle::new(article_id);
    let slide = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide, TestResponse::bytes(VALID_WEBP.to_vec()));
    article.slide_urls = vec![harness.site.url(&slide)];
    harness.site.publish(&article);
    let article_route = format!("/articles/{article_id}");
    let gate = harness.site.hold_response(&article_route);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    wait_for_condition("Article request reaches the server", || {
        request_count(&harness.site, &article_route) == 1
    })
    .await;

    let missing = harness
        .engine
        .cover_for_article(article_id)
        .await
        .expect_err("metadata is not stored yet");
    assert_eq!(missing.code, ErrorCode::NotFound);
    assert!(harness
        .engine
        .stored_cover_for_article(article_id)
        .await
        .is_none());
    assert_eq!(
        request_count(&harness.site, &route),
        0,
        "a missing metadata request must not fetch anything"
    );

    gate.release();
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    let immediate = harness
        .engine
        .cover_for_article(article_id)
        .await
        .expect("metadata arrival must not wait for the one-minute retry delay");
    assert_eq!(immediate.bytes, VALID_GIF);
    assert_eq!(request_count(&harness.site, &route), 1);
    assert!(harness
        .engine
        .stored_cover_for_article(article_id)
        .await
        .is_some());
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn cover_for_article_works_for_failed_and_cancelled_jobs_with_metadata() {
    let harness = EngineHarness::start().await;
    let failed_id = 9_910_111u64;
    harness.site.serve(
        &cover_route(failed_id),
        TestResponse::bytes(VALID_JPEG.to_vec()),
    );
    let mut failed_article = TestArticle::new(failed_id);
    let failed_slide = format!("/cdn/{failed_id}/1.webp");
    harness.site.serve(&failed_slide, TestResponse::status(500));
    failed_article.slide_urls = vec![harness.site.url(&failed_slide)];
    harness.site.publish(&failed_article);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, failed_id)).await;
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert!(failed.metadata.is_some());
    let failed_cover = harness
        .engine
        .cover_for_article(failed_id)
        .await
        .expect("failed job cover");
    assert_eq!(failed_cover.format, CoverFormat::Jpeg);

    let cancelled_id = 9_910_112u64;
    publish_cover_article(&harness.site, cancelled_id, VALID_JPEG);
    let slide_path = format!("/cdn/{cancelled_id}/1.webp");
    let gate = harness.site.hold_response(&slide_path);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, cancelled_id)).await;
    let _downloading = wait_for_job(&harness.engine, &submitted.id, |job| {
        job.metadata.is_some() && job.status == JobStatus::Downloading
    })
    .await;
    let snapshot = harness
        .engine
        .cancel_job(&submitted.id)
        .await
        .expect("cancel downloading job");
    let cancelled = snapshot
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("cancelled job");
    assert_eq!(cancelled.status, JobStatus::Cancelled);
    let cancelled_cover = harness
        .engine
        .cover_for_article(cancelled_id)
        .await
        .expect("cancelled job cover");
    assert_eq!(cancelled_cover.bytes, VALID_JPEG);
    gate.release();
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn saved_and_stored_covers_are_read_immediately_while_two_slow_fetches_hold_both_slots() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let saved_id = 9_910_201u64;
    complete_cover_job(&harness, saved_id, VALID_PNG).await;
    let saved_route = cover_route(saved_id);
    let saved = harness
        .engine
        .cover_for_article(saved_id)
        .await
        .expect("save cover for the fast read");
    assert_eq!(saved.bytes, VALID_PNG);
    assert_eq!(request_count(site, &saved_route), 1);

    let slow_a = 9_910_202u64;
    let slow_b = 9_910_203u64;
    for id in [slow_a, slow_b] {
        site.serve(&cover_route(id), TestResponse::bytes(VALID_WEBP.to_vec()));
    }
    let gate_a = site.hold_response(&cover_route(slow_a));
    let gate_b = site.hold_response(&cover_route(slow_b));
    let spawn_cover = |id: u64| {
        let engine = harness.engine.clone();
        let url = url_for(site, &cover_route(id));
        tokio::spawn(async move { engine.cover(id, &url).await })
    };
    let a = spawn_cover(slow_a);
    let b = spawn_cover(slow_b);
    wait_for_condition("both slow covers occupy the request slots", || {
        request_count(site, &cover_route(slow_a)) == 1
            && request_count(site, &cover_route(slow_b)) == 1
    })
    .await;

    let stored = tokio::time::timeout(
        Duration::from_millis(400),
        harness.engine.stored_cover_for_article(saved_id),
    )
    .await
    .expect("stored cover lookup must not wait for in-flight fetches")
    .expect("stored cover");
    assert_eq!(stored.bytes, VALID_PNG);
    let fetched = tokio::time::timeout(
        Duration::from_millis(400),
        harness.engine.cover_for_article(saved_id),
    )
    .await
    .expect("get_cover of a saved cover must not wait for in-flight fetches")
    .expect("saved cover");
    assert_eq!(fetched.bytes, VALID_PNG);
    assert_eq!(
        request_count(site, &saved_route),
        1,
        "saved reads must not touch the network"
    );
    let in_flight_stored = tokio::time::timeout(
        Duration::from_millis(400),
        harness.engine.stored_cover_for_article(slow_a),
    )
    .await
    .expect("stored lookup of an in-flight cover must return immediately");
    assert!(in_flight_stored.is_none());
    assert_eq!(
        request_count(site, &cover_route(slow_a)),
        1,
        "stored lookup must not create another request"
    );
    let unknown = tokio::time::timeout(
        Duration::from_millis(400),
        harness.engine.stored_cover_for_article(9_999_999),
    )
    .await
    .expect("stored lookup without metadata must return immediately");
    assert!(unknown.is_none());

    gate_a.release();
    gate_b.release();
    assert_eq!(
        a.await.expect("join slow cover").expect("slow cover").bytes,
        VALID_WEBP
    );
    assert_eq!(
        b.await.expect("join slow cover").expect("slow cover").bytes,
        VALID_WEBP
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn cover_fetches_are_capped_at_two_and_duplicate_requests_share_one_fetch() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let ids = [9_910_301u64, 9_910_302, 9_910_303, 9_910_304];
    for id in ids {
        site.serve(&cover_route(id), TestResponse::bytes(VALID_WEBP.to_vec()));
    }
    let gate_a = site.hold_response(&cover_route(ids[0]));
    let gate_b = site.hold_response(&cover_route(ids[1]));
    let gate_c = site.hold_response(&cover_route(ids[2]));
    let gate_d = site.hold_response(&cover_route(ids[3]));
    let spawn_cover = |id: u64| {
        let engine = harness.engine.clone();
        let url = url_for(site, &cover_route(id));
        tokio::spawn(async move { engine.cover(id, &url).await })
    };

    let a = spawn_cover(ids[0]);
    let b = spawn_cover(ids[1]);
    wait_for_condition("first two cover requests reach the server", || {
        request_count(site, &cover_route(ids[0])) == 1
            && request_count(site, &cover_route(ids[1])) == 1
    })
    .await;

    let a_duplicate = spawn_cover(ids[0]);
    let c = spawn_cover(ids[2]);
    let d = spawn_cover(ids[3]);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(
        request_count(site, &cover_route(ids[0])),
        1,
        "a duplicate request must join the in-flight fetch"
    );
    assert_eq!(
        request_count(site, &cover_route(ids[2])),
        0,
        "a third cover must wait for a request slot"
    );
    assert_eq!(request_count(site, &cover_route(ids[3])), 0);

    gate_a.release();
    let (a_result, duplicate_result) = tokio::join!(a, a_duplicate);
    assert_eq!(a_result.expect("join A").expect("A").bytes, VALID_WEBP);
    assert_eq!(
        duplicate_result
            .expect("join duplicate")
            .expect("duplicate")
            .bytes,
        VALID_WEBP
    );
    wait_for_condition("queued cover starts after a slot frees", || {
        request_count(site, &cover_route(ids[2])) == 1
    })
    .await;
    assert_eq!(
        request_count(site, &cover_route(ids[3])),
        0,
        "a fourth cover still waits while two are active"
    );

    gate_b.release();
    gate_c.release();
    assert_eq!(b.await.expect("join B").expect("B").bytes, VALID_WEBP);
    assert_eq!(c.await.expect("join C").expect("C").bytes, VALID_WEBP);
    wait_for_condition("fourth cover starts after both slots free", || {
        request_count(site, &cover_route(ids[3])) == 1
    })
    .await;
    gate_d.release();
    assert_eq!(d.await.expect("join D").expect("D").bytes, VALID_WEBP);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn dropping_cover_requests_releases_in_flight_state_and_request_slots() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let a_id = 9_910_701u64;
    let b_id = 9_910_702u64;
    let c_id = 9_910_703u64;
    let d_id = 9_910_704u64;
    for id in [a_id, b_id, c_id, d_id] {
        site.serve(&cover_route(id), TestResponse::bytes(VALID_WEBP.to_vec()));
    }
    let gate_a = site.hold_response(&cover_route(a_id));
    let gate_b = site.hold_response(&cover_route(b_id));
    let gate_d = site.hold_response(&cover_route(d_id));
    let spawn_cover = |id: u64| {
        let engine = harness.engine.clone();
        let url = url_for(site, &cover_route(id));
        tokio::spawn(async move { engine.cover(id, &url).await })
    };

    let a = spawn_cover(a_id);
    let b = spawn_cover(b_id);
    wait_for_condition("two slow covers occupy both slots", || {
        request_count(site, &cover_route(a_id)) == 1 && request_count(site, &cover_route(b_id)) == 1
    })
    .await;

    // 세 번째 요청은 자리를 기다리다 사라진다. 네트워크로 나가지 않아야 한다.
    let queued = tokio::time::timeout(
        Duration::from_millis(100),
        harness
            .engine
            .cover(c_id, &url_for(site, &cover_route(c_id))),
    )
    .await;
    assert!(
        queued.is_err(),
        "queued cover must not finish while both slots are held"
    );
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        request_count(site, &cover_route(c_id)),
        0,
        "a dropped queued request must not reach the server later"
    );

    // 진행 중이던 첫 요청을 취소하면 그 자리가 바로 비어야 한다.
    a.abort();
    let _ = a.await;
    let d = spawn_cover(d_id);
    wait_for_condition("dropped active request frees its slot", || {
        request_count(site, &cover_route(d_id)) == 1
    })
    .await;
    assert_eq!(request_count(site, &cover_route(b_id)), 1);

    // 끝난 뒤 같은 표지를 다시 요청하면 취소된 요청에 합류하지 않고 새로 받는다.
    gate_b.release();
    assert_eq!(b.await.expect("join B").expect("B").bytes, VALID_WEBP);
    let retry_a = harness
        .engine
        .cover(a_id, &url_for(site, &cover_route(a_id)))
        .await
        .expect("cover after cancelled request");
    assert_eq!(retry_a.bytes, VALID_WEBP);
    assert_eq!(
        request_count(site, &cover_route(a_id)),
        2,
        "cancelled in-flight state must be removed before the next request"
    );
    let retry_c = harness
        .engine
        .cover(c_id, &url_for(site, &cover_route(c_id)))
        .await
        .expect("cover after cancelled queued request");
    assert_eq!(retry_c.bytes, VALID_WEBP);
    assert_eq!(
        request_count(site, &cover_route(c_id)),
        1,
        "a cancelled queued request must not keep an in-flight entry"
    );
    gate_a.release();
    gate_d.release();
    assert_eq!(d.await.expect("join D").expect("D").bytes, VALID_WEBP);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn dropping_one_of_two_cover_waiters_keeps_the_shared_fetch_for_the_other() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let id = 9_910_711u64;
    site.serve(&cover_route(id), TestResponse::bytes(VALID_WEBP.to_vec()));
    let gate = site.hold_response(&cover_route(id));
    let url = url_for(site, &cover_route(id));
    let engine = harness.engine.clone();
    let first_engine = engine.clone();
    let first_url = url.clone();
    let first = tokio::spawn(async move { first_engine.cover(id, &first_url).await });
    wait_for_condition("shared cover reaches the server", || {
        request_count(site, &cover_route(id)) == 1
    })
    .await;
    let second_engine = engine.clone();
    let second_url = url.clone();
    let second = tokio::spawn(async move { second_engine.cover(id, &second_url).await });
    tokio::time::sleep(Duration::from_millis(80)).await;
    first.abort();
    let _ = first.await;
    gate.release();
    let result = tokio::time::timeout(Duration::from_secs(2), second)
        .await
        .expect("remaining waiter must finish")
        .expect("join second waiter")
        .expect("remaining waiter cover");
    assert_eq!(result.bytes, VALID_WEBP);
    assert_eq!(
        request_count(site, &cover_route(id)),
        1,
        "remaining waiter must keep sharing the one fetch"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn failed_cover_is_not_retried_within_the_delay_and_is_retried_after_it() {
    assert_eq!(COVER_FAILURE_RETRY_DELAY, Duration::from_secs(60));
    let site = TestSite::start().await;
    let delay = Duration::from_millis(400);
    let temp = tempfile::tempdir().expect("temp");
    let config =
        EngineConfig::new(site.base_url().clone(), temp.path().join("downloads")).expect("config");
    let transport = Arc::new(
        ReqwestSiteTransport::with_policy(
            SiteOrigin::from_url(site.base_url()).expect("origin"),
            Duration::from_secs(5),
            fast_response_retry_policy(),
        )
        .expect("transport"),
    );
    let engine = DownloaderEngine::open_with_cover_retry_delay(
        config,
        temp.path().join("data"),
        transport,
        TestClearanceProvider::new(),
        delay,
    )
    .await
    .expect("open engine");

    let id = 9_910_801u64;
    let route = cover_route(id);
    site.serve(&route, TestResponse::bytes(VALID_WEBP.to_vec()));
    site.serve_sequence(&route, vec![TestResponse::status(404)]);
    let url = url_for(&site, &route);
    let error = engine
        .cover(id, &url)
        .await
        .expect_err("first request fails");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(request_count(&site, &route), 1);

    let blocked = engine
        .cover(id, &url)
        .await
        .expect_err("retry within the delay must fail");
    assert_eq!(blocked.code, ErrorCode::NetworkError);
    assert_eq!(
        request_count(&site, &route),
        1,
        "retry within the delay must not reach the server"
    );

    // 다른 작품의 표지는 막히지 않는다.
    let other_id = 9_910_802u64;
    let other_route = cover_route(other_id);
    site.serve(&other_route, TestResponse::bytes(VALID_PNG.to_vec()));
    let other = engine
        .cover(other_id, &url_for(&site, &other_route))
        .await
        .expect("another article is not blocked");
    assert_eq!(other.format, CoverFormat::Png);

    tokio::time::sleep(delay + Duration::from_millis(100)).await;
    let retried = engine.cover(id, &url).await.expect("retry after the delay");
    assert_eq!(retried.bytes, VALID_WEBP);
    assert_eq!(request_count(&site, &route), 2);
    engine.shutdown().await;
}

#[tokio::test]
async fn restart_clears_in_memory_cover_failures() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let id = 9_910_811u64;
    let route = cover_route(id);
    harness
        .site
        .serve(&route, TestResponse::bytes(VALID_WEBP.to_vec()));
    harness
        .site
        .serve_sequence(&route, vec![TestResponse::status(404)]);
    let url = url_for(&harness.site, &route);
    let error = harness
        .engine()
        .cover(id, &url)
        .await
        .expect_err("first request fails");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(request_count(&harness.site, &route), 1);
    assert!(harness.engine().cover(id, &url).await.is_err());
    assert_eq!(request_count(&harness.site, &route), 1);

    harness.close().await;
    harness
        .site
        .serve(&route, TestResponse::bytes(VALID_WEBP.to_vec()));
    harness.open().await;
    let retried = harness
        .engine()
        .cover(id, &url)
        .await
        .expect("app restart must allow an immediate retry");
    assert_eq!(retried.bytes, VALID_WEBP);
    assert_eq!(request_count(&harness.site, &route), 2);
    harness.close().await;
}

#[tokio::test]
async fn supported_formats_are_saved_and_invalid_responses_are_neither_saved_nor_shown() {
    let harness = EngineHarness::start().await;
    let cases = [
        (CoverFormat::Jpeg, VALID_JPEG),
        (CoverFormat::Png, VALID_PNG),
        (CoverFormat::Gif, VALID_GIF),
        (CoverFormat::WebP, VALID_WEBP),
        (CoverFormat::Avif, VALID_AVIF),
    ];
    for (offset, (format, bytes)) in cases.iter().enumerate() {
        let id = 9_910_901u64 + offset as u64;
        let route = cover_route(id);
        harness
            .site
            .serve(&route, TestResponse::bytes(bytes.to_vec()));
        let cover = harness
            .engine
            .cover(id, &url_for(&harness.site, &route))
            .await
            .expect("supported cover format");
        assert_eq!(cover.format, *format);
        assert_eq!(cover.bytes, *bytes);
        assert_eq!(
            fs::read(cover_path(&harness.data_root(), id)).expect("saved file"),
            *bytes
        );
        assert!(cover
            .data_url()
            .starts_with(&format!("data:{};base64,", format.mime_type())));
    }

    let invalid_id = 9_910_911u64;
    let invalid_route = cover_route(invalid_id);
    harness.site.serve(
        &invalid_route,
        TestResponse::html("<html>not an image</html>"),
    );
    let invalid = harness
        .engine
        .cover(invalid_id, &url_for(&harness.site, &invalid_route))
        .await
        .expect_err("non-image body is rejected");
    assert_eq!(invalid.code, ErrorCode::UnexpectedContent);
    assert!(!cover_path(&harness.data_root(), invalid_id).exists());
    assert!(harness.engine.stored_cover(invalid_id).await.is_none());
    assert_eq!(request_count(&harness.site, &invalid_route), 1);
    // 같은 실패는 1분 안에 다시 요청하지 않는다.
    assert!(harness
        .engine
        .cover(invalid_id, &url_for(&harness.site, &invalid_route))
        .await
        .is_err());
    assert_eq!(request_count(&harness.site, &invalid_route), 1);

    // 저장된 파일이 손상되어 있으면 보여 주지 않고 네트워크로 다시 받지도 않는다.
    let corrupt_id = 9_910_912u64;
    let corrupt_path = cover_path(&harness.data_root(), corrupt_id);
    fs::create_dir_all(corrupt_path.parent().expect("covers dir")).expect("covers dir");
    fs::write(&corrupt_path, b"not an image").expect("write corrupt cover");
    assert!(harness
        .engine
        .stored_cover_for_article(corrupt_id)
        .await
        .is_none());
    assert!(harness.engine.stored_cover(corrupt_id).await.is_none());
    assert_eq!(
        request_count(&harness.site, &cover_route(corrupt_id)),
        0,
        "an unreadable stored cover is not fetched again"
    );
    fs::remove_file(&corrupt_path).expect("remove corrupt cover");
    harness.site.serve(
        &cover_route(corrupt_id),
        TestResponse::bytes(VALID_GIF.to_vec()),
    );
    let recovered = harness
        .engine
        .cover(
            corrupt_id,
            &url_for(&harness.site, &cover_route(corrupt_id)),
        )
        .await
        .expect("stored lookup failure must not start a retry delay");
    assert_eq!(recovered.bytes, VALID_GIF);
    assert_eq!(request_count(&harness.site, &cover_route(corrupt_id)), 1);

    let oversized_id = 9_910_913u64;
    let oversized_route = cover_route(oversized_id);
    let oversized = large_webp(MAX_COVER_BYTES + 1);
    harness
        .site
        .serve(&oversized_route, TestResponse::bytes(oversized));
    let started = Instant::now();
    let oversized_error = harness
        .engine
        .cover(oversized_id, &url_for(&harness.site, &oversized_route))
        .await
        .expect_err("cover over 10 MB is rejected");
    assert_eq!(oversized_error.code, ErrorCode::UnexpectedContent);
    assert!(!cover_path(&harness.data_root(), oversized_id).exists());
    assert!(harness.engine.stored_cover(oversized_id).await.is_none());
    assert_eq!(request_count(&harness.site, &oversized_route), 1);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "oversized response must be cut off while reading: {:?}",
        started.elapsed()
    );
    harness.engine.shutdown().await;
}

struct StallingCoverServer {
    base: url::Url,
    task: JoinHandle<()>,
}

impl Drop for StallingCoverServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// `Content-Length` 없이 chunked 본문을 10MB 넘게 보내다가 끝내지 않는다.
async fn start_stalling_cover_server() -> StallingCoverServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind stalling cover server");
    let port = listener.local_addr().expect("address").port();
    let task = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            tokio::spawn(async move {
                let mut buffer = [0u8; 4096];
                if stream.read(&mut buffer).await.unwrap_or(0) == 0 {
                    return;
                }
                let head = b"HTTP/1.1 200 OK\r\nContent-Type: image/webp\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                if stream.write_all(head).await.is_err() {
                    return;
                }
                let mut chunk = vec![0u8; 64 * 1024];
                chunk[..12].copy_from_slice(b"RIFF\x10\x00\x00\x00WEBP");
                let mut sent = 0usize;
                while sent < 11 * 1024 * 1024 {
                    let size = format!("{:x}\r\n", chunk.len());
                    if stream.write_all(size.as_bytes()).await.is_err()
                        || stream.write_all(&chunk).await.is_err()
                        || stream.write_all(b"\r\n").await.is_err()
                    {
                        return;
                    }
                    sent += chunk.len();
                }
                loop {
                    let mut discard = [0u8; 1024];
                    match stream.read(&mut discard).await {
                        Ok(0) | Err(_) => return,
                        Ok(_) => {}
                    }
                }
            });
        }
    });
    StallingCoverServer {
        base: url::Url::parse(&format!("http://127.0.0.1:{port}/")).expect("base URL"),
        task,
    }
}

#[tokio::test]
async fn cover_size_limit_stops_a_streaming_body_without_content_length() {
    let server = start_stalling_cover_server().await;
    let temp = tempfile::tempdir().expect("temp");
    let config =
        EngineConfig::new(server.base.clone(), temp.path().join("downloads")).expect("config");
    let transport = Arc::new(
        ReqwestSiteTransport::loopback_only(SiteOrigin::from_url(&server.base).expect("origin"))
            .expect("transport"),
    );
    let engine = DownloaderEngine::open(
        config,
        temp.path().join("data"),
        transport,
        TestClearanceProvider::new(),
    )
    .await
    .expect("open engine");
    let id = 9_910_951u64;
    let url = server
        .base
        .join(cover_route(id).trim_start_matches('/'))
        .expect("cover URL");
    let started = Instant::now();
    let error = tokio::time::timeout(Duration::from_secs(3), engine.cover(id, &url))
        .await
        .expect("the byte limit must end the request while the server is still sending")
        .expect_err("oversized streaming cover is rejected");
    assert_eq!(error.code, ErrorCode::UnexpectedContent);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "limit must apply during the body read, took {:?}",
        started.elapsed()
    );
    assert!(!cover_path(&temp.path().join("data"), id).exists());
    engine.shutdown().await;
}

#[tokio::test]
async fn failed_or_interrupted_cover_writes_are_never_visible() {
    let harness = EngineHarness::start().await;
    let covers_dir = harness.data_root().join(COVERS_DIR_NAME);
    fs::create_dir_all(&covers_dir).expect("covers dir");
    let leftover_id = 9_911_001u64;
    let leftover = covers_dir.join(format!(".cover-{leftover_id}-leftover.part"));
    fs::write(&leftover, VALID_PNG).expect("write leftover partial");
    harness.site.serve(
        &cover_route(leftover_id),
        TestResponse::bytes(VALID_WEBP.to_vec()),
    );
    let cover = harness
        .engine
        .cover(
            leftover_id,
            &url_for(&harness.site, &cover_route(leftover_id)),
        )
        .await
        .expect("leftover partial must not be shown");
    assert_eq!(cover.bytes, VALID_WEBP);
    assert_eq!(
        fs::read(cover_path(&harness.data_root(), leftover_id)).expect("final file"),
        VALID_WEBP
    );
    fs::remove_file(&leftover).expect("remove seeded leftover");
    harness.engine.shutdown().await;

    let broken = EngineHarness::start().await;
    let broken_covers = broken.data_root().join(COVERS_DIR_NAME);
    fs::write(&broken_covers, b"not a directory").expect("block covers folder");
    let failed_id = 9_911_002u64;
    let failed_route = cover_route(failed_id);
    broken
        .site
        .serve(&failed_route, TestResponse::bytes(VALID_WEBP.to_vec()));
    let error = broken
        .engine
        .cover(failed_id, &url_for(&broken.site, &failed_route))
        .await
        .expect_err("cover write failure");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert!(!cover_path(&broken.data_root(), failed_id).exists());
    assert!(broken.engine.stored_cover(failed_id).await.is_none());
    assert!(!leftover.exists());
    fs::remove_file(&broken_covers).expect("unblock covers folder");

    let ok_id = 9_911_003u64;
    let ok_route = cover_route(ok_id);
    broken
        .site
        .serve(&ok_route, TestResponse::bytes(VALID_PNG.to_vec()));
    let ok = broken
        .engine
        .cover(ok_id, &url_for(&broken.site, &ok_route))
        .await
        .expect("write succeeds after the blocker is removed");
    assert_eq!(ok.bytes, VALID_PNG);
    assert!(cover_path(&broken.data_root(), ok_id).is_file());
    let entries: Vec<_> = fs::read_dir(broken.data_root().join(COVERS_DIR_NAME))
        .expect("covers dir")
        .collect();
    assert!(
        entries.iter().all(|entry| !entry
            .as_ref()
            .expect("entry")
            .file_name()
            .to_string_lossy()
            .ends_with(".part")),
        "a successful write must leave no partial file"
    );
    broken.engine.shutdown().await;
}

struct CoverDownTransport {
    inner: Arc<ReqwestSiteTransport>,
    cover_calls: AtomicUsize,
}

#[async_trait]
impl SiteTransport for CoverDownTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        self.inner.fetch(request).await
    }

    async fn fetch_cover(&self, request: SiteRequest, max_body_bytes: usize) -> FetchOutcome {
        let _ = (request, max_body_bytes);
        self.cover_calls.fetch_add(1, Ordering::SeqCst);
        FetchOutcome {
            generation: self.inner.session_generation(),
            result: Err(TransportError::ConnectionResetExhausted),
        }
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

#[tokio::test]
async fn cover_challenge_failure_does_not_change_job_hold_state_or_clearance() {
    let harness = EngineHarness::start().await;
    let article_id = 9_911_101u64;
    let route = cover_route(article_id);
    harness.site.serve(&route, TestResponse::challenge());
    let mut article = TestArticle::new(article_id);
    let slide = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide, TestResponse::bytes(VALID_WEBP.to_vec()));
    article.slide_urls = vec![harness.site.url(&slide)];
    harness.site.publish(&article);
    let gate = harness.site.hold_response(&viewer_path(article_id));
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let resolving = wait_for_job(&harness.engine, &submitted.id, |job| {
        job.metadata.is_some() && job.status == JobStatus::Resolving
    })
    .await;
    assert!(resolving.error.is_none());
    let before = harness.engine.snapshot();
    assert_eq!(before.hold, None);
    let clearance_before = harness.clearance.calls();

    let error = harness
        .engine
        .cover_for_article(article_id)
        .await
        .expect_err("cover challenge fails");
    assert_eq!(error.code, ErrorCode::ChallengeRequired);
    assert_eq!(
        harness.engine.snapshot(),
        before,
        "cover challenge must not change job state, progress, error, or hold"
    );
    assert_eq!(harness.engine.snapshot().hold, None);
    assert_eq!(
        harness.clearance.calls(),
        clearance_before,
        "cover challenge must not start the clearance flow"
    );
    assert_eq!(request_count(&harness.site, &route), 1);

    gate.release();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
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
async fn cover_connection_failure_does_not_hold_or_change_a_downloading_job() {
    let site = TestSite::start().await;
    let inner = Arc::new(
        ReqwestSiteTransport::with_policy(
            SiteOrigin::from_url(site.base_url()).expect("origin"),
            Duration::from_secs(5),
            fast_response_retry_policy(),
        )
        .expect("inner transport"),
    );
    let transport = Arc::new(CoverDownTransport {
        inner,
        cover_calls: AtomicUsize::new(0),
    });
    let clearance = TestClearanceProvider::new();
    let temp = tempfile::tempdir().expect("temp");
    let config =
        EngineConfig::new(site.base_url().clone(), temp.path().join("downloads")).expect("config");
    let engine = DownloaderEngine::open(
        config,
        temp.path().join("data"),
        transport.clone(),
        clearance.clone(),
    )
    .await
    .expect("open engine");

    let article_id = 9_911_102u64;
    let mut article = TestArticle::new(article_id);
    let slide = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide, TestResponse::bytes(VALID_WEBP.to_vec()));
    article.slide_urls = vec![site.url(&slide)];
    site.publish(&article);
    let gate = site.hold_response(&slide);
    let submitted = submit_one_article(&engine, &article_url(&site, article_id)).await;
    let downloading = wait_for_job(&engine, &submitted.id, |job| {
        job.metadata.is_some() && job.status == JobStatus::Downloading
    })
    .await;
    assert!(downloading.error.is_none());
    let before = engine.snapshot();
    assert_eq!(before.hold, None);

    let error = engine
        .cover_for_article(article_id)
        .await
        .expect_err("cover connection failure");
    assert_eq!(error.code, ErrorCode::ConnectionResetExhausted);
    assert_eq!(transport.cover_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        engine.snapshot(),
        before,
        "cover connection failure must not hold or change the downloading job"
    );
    assert_eq!(engine.snapshot().hold, None);
    assert_eq!(
        clearance.calls(),
        0,
        "cover connection failure must not report a challenge"
    );

    gate.release();
    let completed = wait_for_terminal(&engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    engine.shutdown().await;
}

#[tokio::test]
async fn cover_repository_works_without_jobs_and_reuses_job_covers() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let standalone_id = 9_911_201u64;
    let standalone_route = cover_route(standalone_id);
    site.serve(&standalone_route, TestResponse::bytes(VALID_GIF.to_vec()));
    let url = url_for(site, &standalone_route);
    let first = harness
        .engine
        .cover(standalone_id, &url)
        .await
        .expect("cover without a job");
    assert_eq!(first.format, CoverFormat::Gif);
    assert_eq!(first.bytes, VALID_GIF);
    assert_eq!(request_count(site, &standalone_route), 1);
    let stored = harness
        .engine
        .stored_cover(standalone_id)
        .await
        .expect("stored cover without a job");
    assert_eq!(stored.bytes, VALID_GIF);
    assert!(harness
        .engine
        .stored_cover_for_article(standalone_id)
        .await
        .is_none());
    let second = harness
        .engine
        .cover(standalone_id, &url)
        .await
        .expect("second read without a job");
    assert_eq!(second.bytes, VALID_GIF);
    assert_eq!(request_count(site, &standalone_route), 1);

    let job_id = 9_911_202u64;
    let job = complete_cover_job(&harness, job_id, VALID_AVIF).await;
    let job_route = cover_route(job_id);
    let job_cover = harness
        .engine
        .cover_for_article(job_id)
        .await
        .expect("job cover");
    assert_eq!(job_cover.format, CoverFormat::Avif);
    assert_eq!(request_count(site, &job_route), 1);
    harness
        .engine
        .remove_job(&job.id)
        .await
        .expect("remove the completed job");
    assert!(harness.engine.snapshot().jobs.is_empty());
    let without_job = harness
        .engine
        .cover(job_id, &url_for(site, &job_route))
        .await
        .expect("cover fetched by a job is reused without the job");
    assert_eq!(without_job.bytes, VALID_AVIF);
    assert_eq!(
        request_count(site, &job_route),
        1,
        "removing the job must not cause the cover to be fetched again"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn shutdown_does_not_wait_for_slow_cover_requests_and_never_writes_afterward() {
    let harness = EngineHarness::start().await;
    let id = 9_911_301u64;
    let route = cover_route(id);
    harness
        .site
        .serve(&route, TestResponse::bytes(VALID_WEBP.to_vec()));
    let gate = harness.site.hold_response(&route);
    let engine = harness.engine.clone();
    let url = url_for(&harness.site, &route);
    let request = tokio::spawn(async move { engine.cover(id, &url).await });
    wait_for_condition("slow cover request reaches the server", || {
        request_count(&harness.site, &route) == 1
    })
    .await;

    let started = Instant::now();
    tokio::time::timeout(Duration::from_millis(700), harness.engine.shutdown())
        .await
        .expect("shutdown must not wait for a slow cover HTTP request");
    assert!(started.elapsed() < Duration::from_millis(700));
    let cancelled = tokio::time::timeout(Duration::from_millis(500), request)
        .await
        .expect("cover request must end at shutdown")
        .expect("join cover request");
    assert!(
        cancelled.is_err(),
        "cover request must be cancelled at shutdown, got {cancelled:?}"
    );
    gate.release();
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !cover_path(&harness.data_root(), id).exists(),
        "no cover file may be written after shutdown has finished"
    );
}
