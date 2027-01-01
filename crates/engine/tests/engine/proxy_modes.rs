//! 프록시 경로 적용과 실행 중 전환의 엔진 통합 시험.
//!
//! 실제 `reqwest`와 로컬 서버, 로컬 HTTP 프록시, 로컬 SOCKS 프록시만 쓴다.
//! 실제 사이트나 개발자 PC의 Windows 프록시 설정에는 의존하지 않는다.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use hentaipaw_engine::{
    ClearanceSession, CoverFormat, DownloaderEngine, EngineConfig, EngineError, EngineUpdate,
    ErrorCode, FetchOutcome, JobStatus, ProxyMode, ProxyRoute, ProxySettings, QueueHold,
    RateLimitWaitSnapshot, RateLimitWaiter, ReqwestSiteTransport, RetryPolicy, SiteOrigin,
    SiteRequest, SiteTransport, SystemProxySettings, TransportError, Url, WindowsTrashBin,
};
use tokio::sync::watch;

use crate::support::{
    article_url, closed_local_address, fast_response_retry_policy, install_verified_session,
    open_test_engine, publish_article, request_count, submit_one_article, wait_for_hold,
    wait_for_terminal, DurableHarness, EngineHarness, SocksVersion, TestArticle,
    TestClearanceProvider, TestHttpProxy, TestResponse, TestSite, TestSocksProxy, VALID_JPEG,
    VALID_WEBP,
};

const ARTIST_FIXTURE: &str = include_str!("../../../../fixtures/hentaipaw/listing-artist.html");

fn http_proxy(address: &str) -> ProxySettings {
    ProxySettings {
        mode: ProxyMode::Http,
        address: address.to_string(),
    }
}

fn direct_proxy() -> ProxySettings {
    ProxySettings {
        mode: ProxyMode::Direct,
        address: String::new(),
    }
}

async fn save_proxy(engine: &DownloaderEngine, proxy: ProxySettings) {
    let mut settings = engine.settings();
    settings.proxy = proxy;
    tokio::time::timeout(Duration::from_secs(10), engine.update_settings(settings))
        .await
        .expect("update_settings timed out")
        .expect("save proxy settings");
}

async fn shutdown(engine: &DownloaderEngine) {
    tokio::time::timeout(Duration::from_secs(10), engine.shutdown())
        .await
        .expect("engine shutdown timed out");
}

fn proxy_policy() -> RetryPolicy {
    RetryPolicy {
        connection_probe_interval: Duration::from_millis(50),
        ..fast_response_retry_policy()
    }
}

/// 닫힌 loopback 포트의 연결 거부가 오기 전에 시도 제한이 끝나지 않도록 하되,
/// 연결 예산은 보류를 기다리는 시간보다 길게 둬 잘못 재시도하면 시험이 실패한다.
fn closed_proxy_policy() -> RetryPolicy {
    RetryPolicy {
        budget: Duration::from_secs(10),
        attempt_timeout: Duration::from_secs(5),
        ..proxy_policy()
    }
}

async fn wait_until(label: &str, timeout: Duration, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if condition() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {label}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn expect_hold(
    engine: &DownloaderEngine,
    predicate: impl FnMut(Option<QueueHold>) -> bool,
    label: &str,
) -> hentaipaw_engine::EngineSnapshot {
    let held = tokio::time::timeout(Duration::from_secs(3), wait_for_hold(engine, predicate))
        .await
        .ok();
    assert!(
        held.is_some(),
        "expected hold {label}; snapshot={:?}",
        engine.snapshot()
    );
    held.expect("checked above")
}

fn assert_proxy_saw(proxy: &TestHttpProxy, path: &str) {
    let targets = proxy.request_targets();
    assert!(
        targets.iter().any(|target| target.contains(path)),
        "proxy must see {path}; saw {targets:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn http_proxy_carries_documents_slides_cover_listing_language_verify_probe_and_redirects() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let proxy = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_001u64;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    let redirect_path = format!("/go/{article_id}/1.webp");
    let cover_path = format!("/covers/{article_id}.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    site.serve(
        &redirect_path,
        TestResponse::status(302).with_header("Location", &site.url(&slide_path)),
    );
    site.serve(&cover_path, TestResponse::bytes(VALID_JPEG.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.cover_url = site.url(&cover_path);
    article.slide_urls = vec![site.url(&redirect_path)];
    site.publish(&article);
    site.serve("/artists/100001", TestResponse::html(ARTIST_FIXTURE));
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.serve("/probe-ok", TestResponse::bytes(b"probe".to_vec()));
    save_proxy(&harness.engine, http_proxy(&proxy.address())).await;

    let cover = harness
        .engine
        .cover(article_id, &Url::parse(&site.url(&cover_path)).unwrap())
        .await
        .expect("cover through proxy");
    assert_eq!(cover.format, CoverFormat::Jpeg);
    harness
        .engine
        .load_listing(&site.url("/artists/100001"), "proxy-listing", None)
        .await
        .expect("listing through proxy");
    harness
        .engine
        .resolve_language(article_id, "proxy-language")
        .await
        .expect("language through proxy");
    let candidate = ClearanceSession::new([("cf_clearance", "value")], "TestAgent/1.0");
    harness
        .transport
        .verify_session(candidate, &Url::parse(&site.url("/verify-ok")).unwrap())
        .await
        .expect("verification through proxy");
    assert!(
        harness
            .transport
            .probe(SiteRequest::document(
                Url::parse(&site.url("/probe-ok")).unwrap()
            ))
            .await,
        "probe through proxy"
    );

    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    let saved = harness
        .download_root()
        .join(article_id.to_string())
        .join("001.webp");
    assert_eq!(
        std::fs::read(&saved).expect("read downloaded slide"),
        VALID_WEBP
    );
    for path in [
        &format!("/articles/{article_id}"),
        &format!("/viewer?articleId={article_id}&page=1"),
        &redirect_path,
        &slide_path,
        &cover_path,
        "/artists/100001",
        "/verify-ok",
        "/probe-ok",
    ] {
        assert_proxy_saw(&proxy, path);
    }
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn direct_and_loopback_transports_ignore_saved_proxy_settings() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let proxy = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_101u64;
    publish_article(site, article_id, 1);
    save_proxy(&harness.engine, http_proxy(&proxy.address())).await;
    save_proxy(&harness.engine, direct_proxy()).await;
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert!(
        proxy.request_targets().is_empty(),
        "direct mode must ignore the configured proxy; proxy saw {:?}",
        proxy.request_targets()
    );
    shutdown(&harness.engine).await;

    let loopback = EngineHarness::start_loopback_override().await;
    loopback.use_id_template().await;
    let loopback_proxy = TestHttpProxy::start().await;
    let loopback_id = 9_930_102u64;
    publish_article(&loopback.site, loopback_id, 1);
    save_proxy(&loopback.engine, http_proxy(&loopback_proxy.address())).await;
    let submitted =
        submit_one_article(&loopback.engine, &article_url(&loopback.site, loopback_id)).await;
    let job = wait_for_terminal(&loopback.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert!(
        loopback_proxy.request_targets().is_empty(),
        "loopback-only transport must ignore saved proxy settings; proxy saw {:?}",
        loopback_proxy.request_targets()
    );
    shutdown(&loopback.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_while_waiting_for_headers_resends_on_new_proxy_and_completes() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_201u64;
    let paths = publish_article(site, article_id, 1);
    save_proxy(&harness.engine, http_proxy(&first.address())).await;
    first.set_stall_headers_contains(Some(&format!("/articles/{article_id}")));
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_until(
        "old proxy holds the article request",
        Duration::from_secs(3),
        || {
            first
                .request_targets()
                .iter()
                .any(|target| target.contains(&format!("/articles/{article_id}")))
        },
    )
    .await;
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_proxy_saw(&second, &format!("/articles/{article_id}"));
    assert_proxy_saw(&second, &format!("/viewer?articleId={article_id}&page=1"));
    assert_proxy_saw(&second, &paths[0]);
    assert!(
        first
            .request_targets()
            .iter()
            .all(|target| !target.contains("/viewer") && !target.contains(&paths[0])),
        "after the switch no new request may use the old proxy: {:?}",
        first.request_targets()
    );
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_while_receiving_a_body_resends_on_new_proxy_and_saves_the_complete_slide() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_202u64;
    let paths = publish_article(site, article_id, 1);
    save_proxy(&harness.engine, http_proxy(&first.address())).await;
    first.set_slow_body_contains(Some(&paths[0]));
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_until(
        "old proxy starts streaming the slide body",
        Duration::from_secs(3),
        || first.relayed_bytes() > 2048,
    )
    .await;
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    let saved = harness
        .download_root()
        .join(article_id.to_string())
        .join("001.webp");
    assert_eq!(std::fs::read(&saved).expect("read slide"), VALID_WEBP);
    assert_proxy_saw(&second, &paths[0]);
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clearance_hold_clears_immediately_on_route_switch_and_retries_new_route() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_301u64;
    let paths = publish_article(site, article_id, 1);
    let article_path = format!("/articles/{article_id}");
    site.challenge_path_next(&article_path, 1);
    save_proxy(&harness.engine, http_proxy(&first.address())).await;
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    expect_hold(
        &harness.engine,
        |hold| hold == Some(QueueHold::ClearanceRequired { rejected: false }),
        "ClearanceRequired before switch",
    )
    .await;
    wait_until(
        "clearance notification for old route",
        Duration::from_secs(3),
        || harness.clearance.rejecteds().contains(&false),
    )
    .await;
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    let cleared = tokio::time::timeout(
        Duration::from_secs(2),
        wait_for_hold(&harness.engine, |hold| hold.is_none()),
    )
    .await
    .ok();
    assert!(
        cleared.is_some(),
        "route switch must clear the ClearanceRequired hold without waiting"
    );
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(
        harness.clearance.calls(),
        1,
        "new route must not create another auth challenge"
    );
    assert_proxy_saw(&second, &article_path);
    assert_proxy_saw(&second, &paths[0]);
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_after_a_session_route_makes_the_new_routes_first_challenge_not_rejected() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_302u64;
    publish_article(site, article_id, 1);
    let article_path = format!("/articles/{article_id}");
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.challenge_path_next(&article_path, 2);
    save_proxy(&harness.engine, http_proxy(&first.address())).await;
    install_verified_session(&harness.transport, &site.url("/verify-ok"), "old-route").await;
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    expect_hold(
        &harness.engine,
        |hold| hold == Some(QueueHold::ClearanceRequired { rejected: true }),
        "rejected ClearanceRequired on old route",
    )
    .await;
    wait_until(
        "rejected clearance notification",
        Duration::from_secs(3),
        || harness.clearance.rejecteds().contains(&true),
    )
    .await;
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    expect_hold(
        &harness.engine,
        |hold| hold == Some(QueueHold::ClearanceRequired { rejected: false }),
        "first challenge on new route",
    )
    .await;
    wait_until(
        "clearance notification for new route",
        Duration::from_secs(3),
        || harness.clearance.rejecteds().len() == 2,
    )
    .await;
    assert_eq!(
        harness.clearance.rejecteds(),
        vec![true, false],
        "old-route challenge history must not mark the new route's first challenge rejected"
    );
    assert_proxy_saw(&second, &article_path);
    assert!(
        harness
            .engine
            .snapshot()
            .jobs
            .iter()
            .find(|job| job.id == submitted.id)
            .is_some_and(|job| job.error.is_none() && !job.status.is_terminal()),
        "job must stay alive while waiting for the new route's clearance"
    );
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn closed_proxy_blocks_job_with_network_hold_until_route_switch() {
    let harness =
        EngineHarness::start_with_policy(Duration::from_secs(30), closed_proxy_policy()).await;
    harness.use_id_template().await;
    let closed = closed_local_address().await;
    let second = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_401u64;
    let paths = publish_article(site, article_id, 1);
    save_proxy(&harness.engine, http_proxy(&closed)).await;
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let held = expect_hold(
        &harness.engine,
        |hold| hold == Some(QueueHold::NetworkBlocked),
        "NetworkBlocked for a closed proxy",
    )
    .await;
    let job = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("blocked job");
    assert!(
        job.error.is_none(),
        "proxy failure must not fail the job: {:?}",
        job.error
    );
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_proxy_saw(&second, &format!("/articles/{article_id}"));
    assert_proxy_saw(&second, &paths[0]);
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn proxy_407_blocks_jobs_and_probes_until_the_proxy_recovers() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let proxy = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_402u64;
    publish_article(site, article_id, 1);
    save_proxy(&harness.engine, http_proxy(&proxy.address())).await;
    proxy.set_reject(Some(407));
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let held = expect_hold(
        &harness.engine,
        |hold| hold == Some(QueueHold::NetworkBlocked),
        "NetworkBlocked for HTTP 407",
    )
    .await;
    let job = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("blocked job");
    assert!(
        job.error.is_none(),
        "407 must not fail the job: {:?}",
        job.error
    );
    wait_until(
        "at least two proxy probes after the initial 407",
        Duration::from_secs(3),
        || proxy.request_targets().len() >= 3,
    )
    .await;
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::NetworkBlocked),
        "a 407 answer to probe must not clear NetworkBlocked"
    );
    proxy.set_reject(None);
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unrelated_settings_keep_the_network_hold_and_route_generation() {
    let harness =
        EngineHarness::start_with_policy(Duration::from_secs(30), closed_proxy_policy()).await;
    harness.use_id_template().await;
    let closed = closed_local_address().await;
    let site = &harness.site;
    let article_id = 9_930_501u64;
    publish_article(site, article_id, 1);
    save_proxy(&harness.engine, http_proxy(&closed)).await;
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    expect_hold(
        &harness.engine,
        |hold| hold == Some(QueueHold::NetworkBlocked),
        "NetworkBlocked before unrelated save",
    )
    .await;
    let generation = harness.transport.session_generation();
    let mut settings = harness.engine.settings();
    settings.max_concurrent_jobs = 3;
    harness
        .engine
        .update_settings(settings)
        .await
        .expect("save unrelated setting");
    assert_eq!(
        harness.transport.session_generation(),
        generation,
        "saving an unrelated setting must not switch network generations"
    );
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::NetworkBlocked),
        "saving an unrelated setting must keep the hold"
    );
    let job = harness
        .engine
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == submitted.id)
        .expect("blocked job");
    assert!(job.error.is_none() && !job.status.is_terminal());
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saved_proxy_settings_apply_to_the_first_request_after_restart() {
    let site = TestSite::start().await;
    let proxy = TestHttpProxy::start().await;
    let article_id = 9_930_601u64;
    let paths = publish_article(&site, article_id, 1);
    let temp = tempfile::tempdir().expect("create temp root");
    let download_root = temp.path().join("downloads");
    let data_root = temp.path().join("data");
    let origin = SiteOrigin::from_url(site.base_url()).expect("valid site origin");
    let config =
        EngineConfig::new(site.base_url().clone(), download_root.clone()).expect("engine config");
    {
        let transport =
            Arc::new(ReqwestSiteTransport::new(origin.clone()).expect("build first transport"));
        let engine = open_test_engine(
            config.clone(),
            data_root.clone(),
            transport,
            TestClearanceProvider::new(),
        )
        .await
        .expect("open first engine");
        let mut settings = engine.settings();
        settings.download_root = download_root.clone();
        settings.output_template = "{id}".to_string();
        settings.proxy = http_proxy(&proxy.address());
        engine.update_settings(settings).await.expect("save proxy");
        shutdown(&engine).await;
        drop(engine);
    }
    let transport = Arc::new(ReqwestSiteTransport::new(origin).expect("build second transport"));
    let engine = open_test_engine(config, data_root, transport, TestClearanceProvider::new())
        .await
        .expect("reopen engine");
    let submitted = submit_one_article(&engine, &article_url(&site, article_id)).await;
    let job = wait_for_terminal(&engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_proxy_saw(&proxy, &format!("/articles/{article_id}"));
    assert_proxy_saw(&proxy, &paths[0]);
    assert_eq!(
        std::fs::read(download_root.join(article_id.to_string()).join("001.webp"))
            .expect("read slide"),
        VALID_WEBP
    );
    shutdown(&engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_proxy_addresses_are_rejected_without_changing_the_saved_route() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let first = TestHttpProxy::start().await;
    let site = &harness.site;
    site.serve("/still-route", TestResponse::bytes(b"ok".to_vec()));
    save_proxy(&harness.engine, http_proxy(&first.address())).await;
    for (mode, address) in [
        (ProxyMode::Http, "999.999.999.999:8080"),
        (ProxyMode::Socks5, "999.999.999.999:1080"),
    ] {
        let mut settings = harness.engine.settings();
        settings.proxy = ProxySettings {
            mode,
            address: address.to_string(),
        };
        let error = harness
            .engine
            .update_settings(settings)
            .await
            .expect_err("전송 URL이 될 수 없는 프록시 주소는 거부해야 한다");
        assert_eq!(error.code, ErrorCode::ProxyAddressInvalid);
        assert_eq!(
            harness.engine.settings().proxy.address,
            first.address(),
            "거부한 주소는 저장되지 않고 이전 주소가 남아야 한다"
        );
        let base = site.base_url();
        assert!(
            proxy_uses_address(
                harness.transport.proxy_route_with_generation(base).0,
                &first.address()
            ),
            "거부한 뒤에도 이전 경로를 써야 한다"
        );
    }
    let response = tokio::time::timeout(
        Duration::from_secs(3),
        harness.transport.fetch(SiteRequest::document(
            Url::parse(&site.url("/still-route")).unwrap(),
        )),
    )
    .await
    .expect("기존 경로 요청이 끝나야 한다")
    .result
    .expect("기존 프록시 경로로 요청해야 한다");
    assert_eq!(response.bytes, b"ok");
    assert_proxy_saw(&first, "/still-route");
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn system_proxy_read_failure_keeps_the_last_route_and_retries_on_the_next_watch() {
    let site = TestSite::start().await;
    let base = site.base_url().clone();
    let probe_url = Url::parse("http://example.test/").expect("non-loopback URL");
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let current = Arc::new(Mutex::new(Ok(system_proxy(&first.address()))));
    let reader = {
        let calls = Arc::clone(&calls);
        let current = Arc::clone(&current);
        Arc::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            current.lock().expect("system proxy lock").clone()
        })
    };
    let harness =
        EngineHarness::with_site_base_and_proxy_reader(site, base.clone(), proxy_policy(), reader)
            .await;
    harness.use_id_template().await;
    assert!(
        proxy_uses_address(
            harness.transport.proxy_route_with_generation(&probe_url).0,
            &first.address()
        ),
        "시작 시 읽은 시스템 프록시를 써야 한다"
    );
    let before_failure = calls.load(Ordering::SeqCst);
    *current.lock().expect("system proxy lock") = Err("registry read failed".to_string());
    wait_until(
        "watcher retries the failing system proxy read",
        Duration::from_secs(3),
        || calls.load(Ordering::SeqCst) > before_failure,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        proxy_uses_address(
            harness.transport.proxy_route_with_generation(&probe_url).0,
            &first.address()
        ),
        "읽기 실패는 마지막으로 읽은 경로를 유지해야 한다"
    );
    let mut settings = harness.engine.settings();
    settings.max_concurrent_jobs = 3;
    harness
        .engine
        .update_settings(settings)
        .await
        .expect("unrelated save with failing system read");
    assert!(
        proxy_uses_address(
            harness.transport.proxy_route_with_generation(&probe_url).0,
            &first.address()
        ),
        "저장 중 읽기 실패도 마지막으로 읽은 경로를 유지해야 한다"
    );
    *current.lock().expect("system proxy lock") = Ok(system_proxy(&second.address()));
    wait_until(
        "watcher applies the recovered system proxy",
        Duration::from_secs(5),
        || {
            proxy_uses_address(
                harness.transport.proxy_route_with_generation(&probe_url).0,
                &second.address(),
            )
        },
    )
    .await;
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn startup_system_proxy_read_failure_does_not_block_and_the_watcher_recovers() {
    let site = TestSite::start().await;
    let base = site.base_url().clone();
    let probe_url = Url::parse("http://example.test/").expect("non-loopback URL");
    let proxy = TestHttpProxy::start().await;
    let calls = Arc::new(AtomicUsize::new(0));
    let current = Arc::new(Mutex::new(Err("registry read failed".to_string())));
    let reader = {
        let calls = Arc::clone(&calls);
        let current = Arc::clone(&current);
        Arc::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            current.lock().expect("system proxy lock").clone()
        })
    };
    let harness =
        EngineHarness::with_site_base_and_proxy_reader(site, base.clone(), proxy_policy(), reader)
            .await;
    assert!(
        matches!(
            harness.transport.proxy_route_with_generation(&probe_url).0,
            ProxyRoute::Direct
        ),
        "처음부터 읽지 못했으면 직접 연결로 시작해야 한다"
    );
    *current.lock().expect("system proxy lock") = Ok(system_proxy(&proxy.address()));
    wait_until(
        "watcher applies the system proxy after a failed startup read",
        Duration::from_secs(5),
        || {
            proxy_uses_address(
                harness.transport.proxy_route_with_generation(&probe_url).0,
                &proxy.address(),
            )
        },
    )
    .await;
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn verification_started_on_the_old_route_cannot_pass_or_install_after_a_switch() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_602u64;
    publish_article(site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    save_proxy(&harness.engine, http_proxy(&first.address())).await;
    let gate = site.hold_response("/verify-ok");
    let candidate = ClearanceSession::new([("cf_clearance", "old-route")], "TestAgent/1.0");
    let transport = Arc::clone(&harness.transport);
    let verify_url = Url::parse(&site.url("/verify-ok")).expect("verify URL");
    let task = tokio::spawn(async move {
        let verified = transport.verify_session(candidate, &verify_url).await;
        match verified {
            Ok(verified) => transport.install_session(verified).map(|()| true),
            Err(error) => Err(error),
        }
    });
    wait_until(
        "old route verify request reaches the site",
        Duration::from_secs(3),
        || request_count(site, "/verify-ok") == 1,
    )
    .await;
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    gate.release();
    let result = tokio::time::timeout(Duration::from_secs(3), task)
        .await
        .expect("verify task finished")
        .expect("verify task joined");
    assert!(
        result.is_err(),
        "verification or installation on the old route must fail after the switch: {result:?}"
    );
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn verified_session_from_the_old_route_is_rejected_after_a_switch() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_604u64;
    publish_article(site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    save_proxy(&harness.engine, http_proxy(&first.address())).await;
    let candidate = ClearanceSession::new([("cf_clearance", "old-route")], "TestAgent/1.0");
    let verify_url = Url::parse(&site.url("/verify-ok")).expect("verify URL");
    let verified = harness
        .transport
        .verify_session(candidate, &verify_url)
        .await
        .expect("verification passes on the old route before the switch");
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    let error = harness
        .transport
        .install_session(verified)
        .expect_err("a session verified on the old route must not install after the switch");
    assert!(
        matches!(error, TransportError::NetworkChanged),
        "old-route session installation must report a changed route: {error:?}"
    );
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unrelated_settings_do_not_clear_an_installed_session() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let proxy = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_930_603u64;
    publish_article(site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.serve("/cookie-check", TestResponse::bytes(b"ok".to_vec()));
    site.challenge_unless_cookie("cf_clearance", "session");
    save_proxy(&harness.engine, http_proxy(&proxy.address())).await;
    install_verified_session(&harness.transport, &site.url("/verify-ok"), "session").await;
    let before = harness.transport.session_generation();
    let mut settings = harness.engine.settings();
    settings.max_concurrent_jobs = 3;
    harness
        .engine
        .update_settings(settings)
        .await
        .expect("save unrelated setting");
    assert_eq!(
        harness.transport.session_generation(),
        before,
        "an unrelated save must not discard the installed session"
    );
    let response = tokio::time::timeout(
        Duration::from_secs(3),
        harness.transport.fetch(SiteRequest::document(
            Url::parse(&site.url("/cookie-check")).expect("cookie check URL"),
        )),
    )
    .await
    .expect("request with the retained session finishes")
    .result
    .expect("the retained session must satisfy the server cookie check");
    assert_eq!(response.bytes, b"ok");
    assert!(
        site.requests()
            .iter()
            .any(|request| request.path == "/cookie-check"
                && request.has_cookie("cf_clearance", "session")),
        "the server must actually receive the retained session cookie after an unrelated save"
    );
    shutdown(&harness.engine).await;
}

fn system_proxy(address: &str) -> SystemProxySettings {
    SystemProxySettings {
        enabled: true,
        proxy_server: address.to_string(),
        proxy_override: String::new(),
    }
}

fn proxy_uses_address(route: ProxyRoute, address: &str) -> bool {
    let ProxyRoute::Proxy(endpoint) = route else {
        return false;
    };
    let authority = format!("{}:{}", endpoint.host, endpoint.port);
    authority == address
}

fn stored_settings_row(database_path: &std::path::Path) -> Vec<String> {
    rusqlite::Connection::open(database_path)
        .expect("open database for stored settings")
        .query_row(
            "SELECT download_root, metadata_sidecars, output_template, output_mode,
                    max_concurrent_jobs, max_concurrent_slides_per_job,
                    max_concurrent_requests, listing_batch_pages,
                    proxy_mode, proxy_address
             FROM settings WHERE id = 1",
            [],
            |row| {
                (0..10)
                    .map(|index| {
                        row.get::<_, rusqlite::types::Value>(index)
                            .map(|value| format!("{value:?}"))
                    })
                    .collect()
            },
        )
        .expect("read stored settings")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn saving_system_mode_with_unreadable_windows_proxy_refuses_without_changing_state() {
    let site = TestSite::start().await;
    let base = site.base_url().clone();
    let probe_url = Url::parse("http://example.test/").expect("non-loopback URL");
    let first = TestHttpProxy::start().await;
    let current = Arc::new(Mutex::new(Ok(system_proxy(&first.address()))));
    let reader = {
        let current = Arc::clone(&current);
        Arc::new(move || current.lock().expect("system proxy lock").clone())
    };
    let harness =
        EngineHarness::with_site_base_and_proxy_reader(site, base.clone(), proxy_policy(), reader)
            .await;
    harness.use_id_template().await;
    save_proxy(&harness.engine, direct_proxy()).await;
    let site = &harness.site;
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.serve("/cookie-check", TestResponse::bytes(b"ok".to_vec()));
    site.challenge_unless_cookie("cf_clearance", "session");
    install_verified_session(&harness.transport, &site.url("/verify-ok"), "session").await;

    let settings_before = harness.engine.settings();
    let db_before = stored_settings_row(&harness.database_path());
    let route_before = harness.transport.proxy_route_with_generation(&probe_url);
    let session_before = harness.transport.session_generation();
    assert!(
        matches!(route_before.0, ProxyRoute::Direct),
        "the saved direct route must be active before the failed save"
    );

    *current.lock().expect("system proxy lock") = Err("registry read failed".to_string());
    let mut draft = settings_before.clone();
    draft.proxy = ProxySettings {
        mode: ProxyMode::System,
        address: String::new(),
    };
    draft.max_concurrent_jobs = if settings_before.max_concurrent_jobs == 3 {
        2
    } else {
        3
    };
    let result = harness.engine.update_settings(draft).await;
    assert_eq!(
        result.as_ref().map(|_| ()).map_err(|error| error.code),
        Err(ErrorCode::InternalError),
        "시스템 기본값으로 전환하며 Windows 프록시 설정을 읽지 못하면 internal_error로 저장을 거절해야 한다"
    );
    assert_eq!(
        harness.engine.settings(),
        settings_before,
        "a refused save must not change the in-memory Settings"
    );
    assert_eq!(
        stored_settings_row(&harness.database_path()),
        db_before,
        "a refused save must not change the stored Settings"
    );
    assert_eq!(
        harness.transport.proxy_route_with_generation(&probe_url),
        route_before,
        "a refused save must not change the route or its generation"
    );
    assert_eq!(
        harness.transport.session_generation(),
        session_before,
        "a refused save must not discard the installed session"
    );
    let response = tokio::time::timeout(
        Duration::from_secs(3),
        harness.transport.fetch(SiteRequest::document(
            Url::parse(&site.url("/cookie-check")).expect("cookie check URL"),
        )),
    )
    .await
    .expect("request with the retained session finishes")
    .result
    .expect("the retained session must satisfy the server cookie check");
    assert_eq!(response.bytes, b"ok");
    assert!(
        site.requests()
            .iter()
            .any(|request| request.path == "/cookie-check"
                && request.has_cookie("cf_clearance", "session")),
        "the server must still receive the retained session cookie after the refused save"
    );
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn socks5_sends_domain_names_to_the_proxy() {
    let site = TestSite::start().await;
    let port = site.base_url().port().expect("site port");
    let base = Url::parse(&format!("http://localhost:{port}/")).expect("localhost base");
    let article_id = 9_931_001u64;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![base.join(&slide_path).unwrap().to_string()];
    site.publish(&article);
    let proxy5 = TestSocksProxy::start(SocksVersion::V5).await;
    proxy5.redirect_to(std::net::SocketAddr::from(([127, 0, 0, 1], port)));
    let harness = EngineHarness::with_site_base_and_proxy_reader(
        site,
        base.clone(),
        proxy_policy(),
        Arc::new(|| Ok(SystemProxySettings::default())),
    )
    .await;
    harness.use_id_template().await;
    save_proxy(
        &harness.engine,
        ProxySettings {
            mode: ProxyMode::Socks5,
            address: proxy5.address(),
        },
    )
    .await;
    let submitted = submit_one_article(
        &harness.engine,
        base.join(&format!("articles/{article_id}"))
            .unwrap()
            .as_str(),
    )
    .await;
    let job = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_terminal(&harness.engine, &submitted.id),
    )
    .await
    .unwrap_or_else(|_| {
        panic!(
            "SOCKS5 job did not finish; snapshot={:?}, targets={:?}",
            harness.engine.snapshot(),
            proxy5.targets()
        )
    });
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    let targets = proxy5.targets();
    assert!(
        targets
            .iter()
            .any(|target| target.domain.as_deref() == Some("localhost") && target.port == port),
        "SOCKS5 must hand the hostname to the proxy: {targets:?}"
    );
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn system_socks4_resolves_the_hostname_locally_and_sends_an_address() {
    let host = "dualstack.test";
    let site4 = TestSite::start().await;
    let port4 = site4.base_url().port().expect("site port");
    let base4 = Url::parse(&format!("http://{host}:{port4}/")).expect("local hostname base");
    let article4 = 9_931_002u64;
    let slide_path4 = format!("/cdn/{article4}/1.webp");
    site4.serve(&slide_path4, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article4_data = TestArticle::new(article4);
    article4_data.slide_urls = vec![base4.join(&slide_path4).unwrap().to_string()];
    site4.publish(&article4_data);
    let proxy4 = TestSocksProxy::start(SocksVersion::V4).await;
    proxy4.redirect_to(std::net::SocketAddr::from(([127, 0, 0, 1], port4)));
    let address4 = proxy4.address();
    let live = Arc::new(Mutex::new(SystemProxySettings::default()));
    let reader = {
        let live = Arc::clone(&live);
        Arc::new(move || Ok(live.lock().expect("system proxy lock").clone()))
    };
    let harness4 = EngineHarness::with_site_base_and_proxy_reader(
        site4,
        base4.clone(),
        proxy_policy(),
        reader,
    )
    .await;
    harness4.use_id_template().await;
    harness4.transport.set_socks4_dns_lookup(move |name| {
        if name.eq_ignore_ascii_case("dualstack.test") {
            Ok(vec![
                std::net::SocketAddr::new(std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST), 0),
                std::net::SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0),
            ])
        } else if name.eq_ignore_ascii_case("ipv6only.test") {
            Ok(vec![std::net::SocketAddr::new(
                std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
                0,
            )])
        } else {
            std::net::ToSocketAddrs::to_socket_addrs(&(name, 0))
                .map(|addresses| addresses.collect())
        }
    });
    *live.lock().expect("system proxy lock") = SystemProxySettings {
        enabled: true,
        proxy_server: format!("socks={address4}"),
        proxy_override: String::new(),
    };
    let mut settings = harness4.engine.settings();
    settings.proxy = ProxySettings {
        mode: ProxyMode::System,
        address: String::new(),
    };
    harness4
        .engine
        .update_settings(settings)
        .await
        .expect("apply system SOCKS4 settings");
    let submitted = submit_one_article(
        &harness4.engine,
        base4
            .join(&format!("articles/{article4}"))
            .unwrap()
            .as_str(),
    )
    .await;
    let job = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_terminal(&harness4.engine, &submitted.id),
    )
    .await
    .unwrap_or_else(|_| {
        panic!(
            "SOCKS4 job did not finish; snapshot={:?}, targets={:?}",
            harness4.engine.snapshot(),
            proxy4.targets()
        )
    });
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    let targets = proxy4.targets();
    assert!(!targets.is_empty(), "system SOCKS4 must be used");
    assert!(
        targets.iter().all(|target| {
            target.version == SocksVersion::V4
                && target.domain.is_none()
                && target.ip.as_deref().is_some_and(|ip| ip == "127.0.0.1")
                && target.port == port4
        }),
        "system SOCKS4 must choose IPv4 even when IPv6 is listed first: {targets:?}"
    );
    let targets_before = targets.len();
    let ipv6_only_url =
        Url::parse(&format!("http://ipv6only.test:{port4}/articles/{article4}")).unwrap();
    let failed = tokio::time::timeout(
        Duration::from_secs(3),
        harness4
            .transport
            .fetch(SiteRequest::document(ipv6_only_url)),
    )
    .await
    .expect("SOCKS4 IPv6-only lookup must finish");
    assert!(
        matches!(failed.result, Err(TransportError::ProxyBlocked)),
        "a name without IPv4 must fail instead of using SOCKS4a: {:?}",
        failed.result
    );
    assert_eq!(
        proxy4.targets().len(),
        targets_before,
        "a name without IPv4 must not reach the SOCKS4 proxy"
    );
    shutdown(&harness4.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn socks5_rejection_blocks_the_job_with_a_network_hold_until_the_proxy_recovers() {
    let site = TestSite::start().await;
    let port = site.base_url().port().expect("site port");
    let base = Url::parse(&format!("http://localhost:{port}/")).expect("localhost base");
    let article_id = 9_931_003u64;
    publish_article(&site, article_id, 1);
    let proxy = TestSocksProxy::start(SocksVersion::V5).await;
    proxy.redirect_to(std::net::SocketAddr::from(([127, 0, 0, 1], port)));
    proxy.set_reject(true);
    let harness = EngineHarness::with_site_base_and_proxy_reader(
        site,
        base.clone(),
        proxy_policy(),
        Arc::new(|| Ok(SystemProxySettings::default())),
    )
    .await;
    harness.use_id_template().await;
    save_proxy(
        &harness.engine,
        ProxySettings {
            mode: ProxyMode::Socks5,
            address: proxy.address(),
        },
    )
    .await;
    let submitted = submit_one_article(
        &harness.engine,
        base.join(&format!("articles/{article_id}"))
            .unwrap()
            .as_str(),
    )
    .await;
    let held = expect_hold(
        &harness.engine,
        |hold| hold == Some(QueueHold::NetworkBlocked),
        "NetworkBlocked for a rejected SOCKS5 connection",
    )
    .await;
    let job = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("blocked job");
    assert!(job.error.is_none(), "SOCKS rejection must not fail the job");
    proxy.set_reject(false);
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn windows_proxy_changes_apply_within_ten_seconds_and_the_watcher_stops_with_the_engine() {
    let live = Arc::new(Mutex::new(SystemProxySettings::default()));
    let calls = Arc::new(AtomicUsize::new(0));
    let reader = {
        let live = Arc::clone(&live);
        let calls = Arc::clone(&calls);
        Arc::new(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(live.lock().expect("system proxy lock").clone())
        })
    };
    let site = TestSite::start().await;
    let harness = EngineHarness::with_site_base_and_proxy_reader(
        site,
        Url::parse("http://example.test/").expect("test site base"),
        proxy_policy(),
        reader,
    )
    .await;
    harness.use_id_template().await;
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let probe_url = Url::parse("http://example.test/").expect("non-loopback URL");

    *live.lock().expect("system proxy lock") = system_proxy(&first.address());
    wait_until(
        "Windows proxy change to first proxy",
        Duration::from_secs(10),
        || {
            proxy_uses_address(
                harness.transport.proxy_route_with_generation(&probe_url).0,
                &first.address(),
            )
        },
    )
    .await;

    *live.lock().expect("system proxy lock") = system_proxy(&second.address());
    wait_until(
        "Windows proxy change to second proxy",
        Duration::from_secs(10),
        || {
            proxy_uses_address(
                harness.transport.proxy_route_with_generation(&probe_url).0,
                &second.address(),
            )
        },
    )
    .await;

    save_proxy(&harness.engine, direct_proxy()).await;
    *live.lock().expect("system proxy lock") = system_proxy(&first.address());
    let switched_while_direct = tokio::time::timeout(Duration::from_millis(1500), async {
        loop {
            if matches!(
                harness.transport.proxy_route_with_generation(&probe_url).0,
                ProxyRoute::Proxy(_)
            ) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        switched_while_direct.is_err(),
        "Windows changes must be ignored while the saved mode is direct"
    );
    save_proxy(
        &harness.engine,
        ProxySettings {
            mode: ProxyMode::System,
            address: String::new(),
        },
    )
    .await;
    let reads_before_system_watch = calls.load(Ordering::SeqCst);
    *live.lock().expect("system proxy lock") = system_proxy(&second.address());
    wait_until(
        "watcher reads Windows settings in system mode",
        Duration::from_secs(10),
        || {
            calls.load(Ordering::SeqCst) > reads_before_system_watch
                && proxy_uses_address(
                    harness.transport.proxy_route_with_generation(&probe_url).0,
                    &second.address(),
                )
        },
    )
    .await;
    shutdown(&harness.engine).await;
    let reads_after_shutdown = calls.load(Ordering::SeqCst);
    *live.lock().expect("system proxy lock") = system_proxy(&first.address());
    let watched_after_shutdown = tokio::time::timeout(Duration::from_millis(1500), async {
        loop {
            if calls.load(Ordering::SeqCst) > reads_after_shutdown {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(
        watched_after_shutdown.is_err(),
        "the Windows proxy watcher must stop when the engine shuts down"
    );
}

struct BlockingReadGate {
    block_next: AtomicBool,
    started: Mutex<bool>,
    released: Mutex<bool>,
    cv: Condvar,
    finished: AtomicBool,
}

impl BlockingReadGate {
    fn new() -> Self {
        Self {
            block_next: AtomicBool::new(false),
            started: Mutex::new(false),
            released: Mutex::new(false),
            cv: Condvar::new(),
            finished: AtomicBool::new(false),
        }
    }

    fn arm(&self) {
        self.block_next.store(true, Ordering::SeqCst);
    }

    fn maybe_block(&self) {
        if !self.block_next.swap(false, Ordering::SeqCst) {
            return;
        }
        {
            let mut started = self.started.lock().expect("read gate lock");
            *started = true;
            self.cv.notify_all();
        }
        let mut released = self.released.lock().expect("read gate release lock");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !*released {
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                break;
            };
            let (next, _) = self
                .cv
                .wait_timeout(released, remaining)
                .expect("read gate wait");
            released = next;
        }
        self.finished.store(true, Ordering::SeqCst);
    }

    fn is_started(&self) -> bool {
        *self.started.lock().expect("read gate lock")
    }

    fn release(&self) {
        *self.released.lock().expect("read gate release lock") = true;
        self.cv.notify_all();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_windows_read_that_raced_a_saved_route_does_not_override_the_saved_route() {
    let gate = Arc::new(BlockingReadGate::new());
    let live = Arc::new(Mutex::new(system_proxy("127.0.0.1:1")));
    let reader = {
        let gate = Arc::clone(&gate);
        let live = Arc::clone(&live);
        Arc::new(move || {
            let value = live.lock().expect("system proxy lock").clone();
            gate.maybe_block();
            Ok(value)
        })
    };
    let site = TestSite::start().await;
    let base = site.base_url().clone();
    let harness =
        EngineHarness::with_site_base_and_proxy_reader(site, base.clone(), proxy_policy(), reader)
            .await;
    harness.use_id_template().await;
    let stale = TestHttpProxy::start().await;
    let saved = TestHttpProxy::start().await;
    *live.lock().expect("system proxy lock") = system_proxy(&stale.address());
    gate.arm();
    wait_until(
        "watcher begins reading Windows settings",
        Duration::from_secs(3),
        || gate.is_started(),
    )
    .await;
    let article_id = 9_931_201u64;
    publish_article(&harness.site, article_id, 1);
    save_proxy(&harness.engine, http_proxy(&saved.address())).await;
    assert!(
        proxy_uses_address(
            harness.transport.proxy_route_with_generation(&base).0,
            &saved.address(),
        ),
        "saved route must be active while the old Windows read is still blocked"
    );
    gate.release();
    wait_until("stale Windows read returns", Duration::from_secs(3), || {
        gate.finished.load(Ordering::SeqCst)
    })
    .await;
    tokio::task::yield_now().await;
    assert!(
        proxy_uses_address(
            harness.transport.proxy_route_with_generation(&base).0,
            &saved.address(),
        ),
        "stale Windows read must not override the saved HTTP route"
    );
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_proxy_saw(&saved, &format!("/articles/{article_id}"));
    assert!(
        stale.request_targets().is_empty(),
        "stale proxy must not receive requests: {:?}",
        stale.request_targets()
    );
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_proxy_saves_leave_the_saved_and_applied_route_equal() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let article_id = 9_931_301u64;
    publish_article(&harness.site, article_id, 1);
    let mut one = harness.engine().settings();
    one.proxy = http_proxy(&first.address());
    let mut two = harness.engine().settings();
    two.proxy = http_proxy(&second.address());
    let (r1, r2) = tokio::join!(
        harness.engine().update_settings(one),
        harness.engine().update_settings(two)
    );
    r1.expect("first save");
    r2.expect("second save");
    let saved_address = harness.engine().settings().proxy.address;
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let job = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    harness.close().await;
    harness.open().await;
    assert_eq!(
        harness.engine().settings().proxy.address,
        saved_address,
        "the database must keep the same last-saved proxy"
    );
    let (used, unused) = if saved_address == first.address() {
        (&first, &second)
    } else if saved_address == second.address() {
        (&second, &first)
    } else {
        panic!("unexpected saved proxy address {saved_address:?}");
    };
    let first_targets_before = used.request_targets().len();
    let second_article = 9_931_302u64;
    publish_article(&harness.site, second_article, 1);
    let submitted = submit_one_article(
        harness.engine(),
        &article_url(&harness.site, second_article),
    )
    .await;
    let job = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_proxy_saw(used, &format!("/articles/{second_article}"));
    assert!(
        used.request_targets().len() > first_targets_before
            || used
                .request_targets()
                .iter()
                .any(|target| target.contains(&second_article.to_string())),
        "the reopened engine must use the saved proxy"
    );
    assert!(
        unused.request_targets().is_empty(),
        "applied route must match the last saved settings; unused proxy saw {:?}",
        unused.request_targets()
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn switching_routes_clears_cover_failure_delay() {
    let harness = EngineHarness::start_with_policy(Duration::from_secs(30), proxy_policy()).await;
    harness.use_id_template().await;
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let site = &harness.site;
    let article_id = 9_931_401u64;
    let cover_path = format!("/covers/{article_id}.webp");
    site.serve(&cover_path, TestResponse::bytes(VALID_JPEG.to_vec()));
    let cover_url = Url::parse(&site.url(&cover_path)).unwrap();
    save_proxy(&harness.engine, http_proxy(&first.address())).await;
    first.set_reject(Some(407));
    assert!(
        harness.engine.cover(article_id, &cover_url).await.is_err(),
        "cover through rejecting proxy must fail"
    );
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    let cover = tokio::time::timeout(
        Duration::from_secs(3),
        harness.engine.cover(article_id, &cover_url),
    )
    .await
    .expect("route switch must clear cover failure delay")
    .expect("cover through new route");
    assert_eq!(cover.format, CoverFormat::Jpeg);
    assert_proxy_saw(&second, &cover_path);
    shutdown(&harness.engine).await;
}

struct FetchDelay {
    path: Mutex<Option<String>>,
    arrived: watch::Sender<bool>,
    release: watch::Sender<bool>,
}

impl FetchDelay {
    fn new() -> Self {
        let (arrived, _) = watch::channel(false);
        let (release, _) = watch::channel(false);
        Self {
            path: Mutex::new(None),
            arrived,
            release,
        }
    }

    fn arm(&self, path: &str) {
        self.arrived.send_replace(false);
        self.release.send_replace(false);
        *self.path.lock().expect("fetch delay path lock") = Some(path.to_string());
    }

    async fn wait_arrived(&self) {
        let mut arrived = self.arrived.subscribe();
        while !*arrived.borrow_and_update() {
            let _ = arrived.changed().await;
        }
    }

    fn release(&self) {
        self.release.send_replace(true);
    }

    async fn maybe_delay(&self, url: &Url) {
        let armed = {
            let mut path = self.path.lock().expect("fetch delay path lock");
            if path
                .as_deref()
                .is_some_and(|needle| url.as_str().contains(needle))
            {
                path.take()
            } else {
                None
            }
        };
        if armed.is_none() {
            return;
        }
        self.arrived.send_replace(true);
        let mut release = self.release.subscribe();
        while !*release.borrow_and_update() {
            if release.changed().await.is_err() {
                break;
            }
        }
    }
}

struct ApplyPause {
    armed: AtomicBool,
    state: Mutex<(bool, bool)>,
    cv: Condvar,
}

impl ApplyPause {
    fn new() -> Self {
        Self {
            armed: AtomicBool::new(false),
            state: Mutex::new((false, false)),
            cv: Condvar::new(),
        }
    }

    fn arm(&self) {
        *self.state.lock().expect("apply pause lock") = (false, false);
        self.armed.store(true, Ordering::SeqCst);
    }

    fn pause_if_armed(&self) {
        if !self.armed.swap(false, Ordering::SeqCst) {
            return;
        }
        let mut state = self.state.lock().expect("apply pause lock");
        state.0 = true;
        self.cv.notify_all();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !state.1 {
            let Some(remaining) = deadline.checked_duration_since(std::time::Instant::now()) else {
                break;
            };
            let (next, _) = self
                .cv
                .wait_timeout(state, remaining)
                .expect("apply pause wait");
            state = next;
        }
    }

    fn applied(&self) -> bool {
        self.state.lock().expect("apply pause lock").0
    }

    fn release(&self) {
        self.state.lock().expect("apply pause lock").1 = true;
        self.cv.notify_all();
    }
}

struct HookedTransport {
    inner: Arc<ReqwestSiteTransport>,
    delay: Arc<FetchDelay>,
    apply_pause: Option<Arc<ApplyPause>>,
    cutoff_after: Option<usize>,
    fetch_calls: AtomicUsize,
}

impl HookedTransport {
    fn cutoff(&self) -> Option<FetchOutcome> {
        let count = self.fetch_calls.fetch_add(1, Ordering::SeqCst) + 1;
        self.cutoff_after
            .is_some_and(|limit| count > limit)
            .then(|| FetchOutcome {
                generation: self.inner.generation_status().route_start_generation,
                result: Err(TransportError::NotFound),
            })
    }
}

#[async_trait]
impl SiteTransport for HookedTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        if let Some(outcome) = self.cutoff() {
            return outcome;
        }
        let url = request.url.clone();
        let outcome = self.inner.fetch(request).await;
        self.delay.maybe_delay(&url).await;
        outcome
    }

    async fn fetch_with_progress(
        &self,
        request: SiteRequest,
        on_body_bytes: &(dyn Fn(u64) + Send + Sync),
    ) -> FetchOutcome {
        if let Some(outcome) = self.cutoff() {
            return outcome;
        }
        let url = request.url.clone();
        let outcome = self.inner.fetch_with_progress(request, on_body_bytes).await;
        self.delay.maybe_delay(&url).await;
        outcome
    }

    async fn fetch_cover(&self, request: SiteRequest, max_body_bytes: usize) -> FetchOutcome {
        if let Some(outcome) = self.cutoff() {
            return outcome;
        }
        let url = request.url.clone();
        let outcome = self.inner.fetch_cover(request, max_body_bytes).await;
        self.delay.maybe_delay(&url).await;
        outcome
    }

    fn response_retry_delay(&self, retry_index: usize, error: &TransportError) -> Option<Duration> {
        self.inner.response_retry_delay(retry_index, error)
    }

    fn session_generation(&self) -> u64 {
        self.inner.session_generation()
    }

    fn generation_status(&self) -> hentaipaw_engine::TransportGeneration {
        self.inner.generation_status()
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.inner.session_changes()
    }

    fn connection_probe_interval(&self) -> Duration {
        self.inner.connection_probe_interval()
    }

    fn set_hold_gate(&self, hold: watch::Receiver<bool>) {
        self.inner.set_hold_gate(hold);
    }

    fn set_request_limits(&self, max_requests: u32, max_slides_per_job: u32) {
        self.inner
            .set_request_limits(max_requests, max_slides_per_job);
    }

    fn rate_limit_changes(&self) -> Option<watch::Receiver<u64>> {
        self.inner.rate_limit_changes()
    }

    fn rate_limit_waits(&self) -> Vec<RateLimitWaitSnapshot> {
        self.inner.rate_limit_waits()
    }

    fn register_rate_limit_waiter(&self, waiter: &RateLimitWaiter, request: u64, url: &Url) {
        self.inner.register_rate_limit_waiter(waiter, request, url);
    }

    fn unregister_rate_limit_waiter(&self, waiter: &RateLimitWaiter, request: u64) {
        self.inner.unregister_rate_limit_waiter(waiter, request);
    }

    async fn probe(&self, request: SiteRequest) -> bool {
        self.inner.probe(request).await
    }

    fn prepare_proxy_route(
        &self,
        settings: &ProxySettings,
        system: &SystemProxySettings,
    ) -> Result<(), EngineError> {
        self.inner.prepare_proxy_route(settings, system)
    }

    fn apply_proxy_route(&self) -> Option<u64> {
        let result = self.inner.apply_proxy_route();
        if result.is_some() {
            if let Some(pause) = &self.apply_pause {
                pause.pause_if_armed();
            }
        }
        result
    }
}

struct HookedHarness {
    engine: DownloaderEngine,
    transport: Arc<ReqwestSiteTransport>,
    clearance: Arc<TestClearanceProvider>,
    site: TestSite,
    downloads: PathBuf,
    _temp: tempfile::TempDir,
}

async fn start_hooked_harness(
    site: TestSite,
    proxy: ProxySettings,
    delay: Arc<FetchDelay>,
    apply_pause: Option<Arc<ApplyPause>>,
) -> HookedHarness {
    start_hooked_harness_inner(site, proxy, delay, apply_pause, None).await
}

async fn start_cutoff_harness(
    site: TestSite,
    proxy: ProxySettings,
    cutoff_after: usize,
) -> HookedHarness {
    start_hooked_harness_inner(
        site,
        proxy,
        Arc::new(FetchDelay::new()),
        None,
        Some(cutoff_after),
    )
    .await
}

async fn start_hooked_harness_inner(
    site: TestSite,
    proxy: ProxySettings,
    delay: Arc<FetchDelay>,
    apply_pause: Option<Arc<ApplyPause>>,
    cutoff_after: Option<usize>,
) -> HookedHarness {
    let origin = SiteOrigin::from_url(site.base_url()).expect("site origin");
    let transport = Arc::new(
        ReqwestSiteTransport::with_policy(origin, Duration::from_secs(30), proxy_policy())
            .expect("transport"),
    );
    let hooked: Arc<dyn SiteTransport> = Arc::new(HookedTransport {
        inner: Arc::clone(&transport),
        delay,
        apply_pause,
        cutoff_after,
        fetch_calls: AtomicUsize::new(0),
    });
    let temp = tempfile::tempdir().expect("temp root");
    let downloads = temp.path().join("downloads");
    let data_root = temp.path().join("data");
    let config =
        EngineConfig::new(site.base_url().clone(), downloads.clone()).expect("engine config");
    let clearance = TestClearanceProvider::new();
    let engine = tokio::time::timeout(
        Duration::from_secs(10),
        DownloaderEngine::open_with_trash_and_proxy_reader(
            config,
            data_root.clone(),
            hooked,
            clearance.clone(),
            Arc::new(WindowsTrashBin::new(data_root)),
            Arc::new(|| Ok(SystemProxySettings::default())),
        ),
    )
    .await
    .expect("open hooked engine timed out")
    .expect("open hooked engine");
    let mut settings = engine.settings();
    settings.download_root = downloads.clone();
    settings.output_template = "{id}".to_string();
    settings.proxy = proxy;
    tokio::time::timeout(Duration::from_secs(10), engine.update_settings(settings))
        .await
        .expect("save hooked proxy timed out")
        .expect("save hooked proxy");
    HookedHarness {
        engine,
        transport,
        clearance,
        site,
        downloads,
        _temp: temp,
    }
}

type ObservedHolds = Arc<Mutex<Vec<Option<QueueHold>>>>;

fn observe_holds(engine: &DownloaderEngine) -> (ObservedHolds, tokio::task::JoinHandle<()>) {
    let holds = Arc::new(Mutex::new(vec![engine.snapshot().hold]));
    let recorded = Arc::clone(&holds);
    let mut updates = engine.subscribe_updates();
    let handle = tokio::spawn(async move {
        loop {
            match updates.recv().await {
                Ok(EngineUpdate::Snapshot(snapshot)) => {
                    recorded
                        .lock()
                        .expect("observed holds lock")
                        .push(snapshot.hold);
                }
                Ok(EngineUpdate::Progress(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(_) => return,
            }
        }
    });
    (holds, handle)
}

fn no_hold_of(holds: &ObservedHolds, predicate: impl Fn(QueueHold) -> bool) {
    let seen = holds.lock().expect("observed holds lock").clone();
    assert!(
        !seen.iter().flatten().any(|hold| predicate(*hold)),
        "late old-route result changed new-route hold state: {seen:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_old_route_challenge_is_discarded_and_the_new_route_completes() {
    let site = TestSite::start().await;
    let article_id = 9_931_501u64;
    let article_path = format!("/articles/{article_id}");
    publish_article(&site, article_id, 1);
    site.challenge_path_next(&article_path, 1);
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let delay = Arc::new(FetchDelay::new());
    let harness =
        start_hooked_harness(site, http_proxy(&first.address()), Arc::clone(&delay), None).await;
    let (holds, observer) = observe_holds(&harness.engine);
    delay.arm(&article_path);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    tokio::time::timeout(Duration::from_secs(3), delay.wait_arrived())
        .await
        .expect("old route challenge was captured");
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    delay.release();
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(
        harness.clearance.calls(),
        0,
        "late old challenge must not notify auth"
    );
    assert_proxy_saw(&second, &article_path);
    no_hold_of(&holds, |hold| {
        matches!(hold, QueueHold::ClearanceRequired { .. })
    });
    observer.abort();
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_old_route_connection_failure_does_not_block_the_new_route() {
    let site = TestSite::start().await;
    let article_id = 9_931_502u64;
    let article_path = format!("/articles/{article_id}");
    publish_article(&site, article_id, 1);
    let first = TestHttpProxy::start().await;
    first.set_reject(Some(407));
    let second = TestHttpProxy::start().await;
    let delay = Arc::new(FetchDelay::new());
    let harness =
        start_hooked_harness(site, http_proxy(&first.address()), Arc::clone(&delay), None).await;
    let (holds, observer) = observe_holds(&harness.engine);
    delay.arm(&article_path);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    tokio::time::timeout(Duration::from_secs(3), delay.wait_arrived())
        .await
        .expect("old route proxy failure was captured");
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    delay.release();
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_proxy_saw(&second, &article_path);
    no_hold_of(&holds, |hold| hold == QueueHold::NetworkBlocked);
    observer.abort();
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_late_old_route_429_does_not_delay_or_rate_limit_the_new_route() {
    let site = TestSite::start().await;
    let article_id = 9_931_503u64;
    let article_path = format!("/articles/{article_id}");
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![site.url(&slide_path)];
    let html = article.article_html();
    site.publish(&article);
    site.serve_sequence(
        &article_path,
        vec![
            TestResponse::status(429).with_header("Retry-After", "60"),
            TestResponse::html(html),
        ],
    );
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let delay = Arc::new(FetchDelay::new());
    let harness =
        start_hooked_harness(site, http_proxy(&first.address()), Arc::clone(&delay), None).await;
    let (holds, observer) = observe_holds(&harness.engine);
    delay.arm(&article_path);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    tokio::time::timeout(Duration::from_secs(3), delay.wait_arrived())
        .await
        .expect("old route 429 was captured");
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    delay.release();
    let job = tokio::time::timeout(
        Duration::from_secs(3),
        wait_for_terminal(&harness.engine, &submitted.id),
    )
    .await
    .expect("late old 429 must not make the new route wait 60 seconds");
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_proxy_saw(&second, &article_path);
    assert_eq!(harness.engine.snapshot().rate_limit, None);
    no_hold_of(&holds, |_| true);
    observer.abort();
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_complete_old_route_success_body_is_used_but_not_reissued_on_the_new_route() {
    let site = TestSite::start().await;
    let article_id = 9_931_504u64;
    let article_path = format!("/articles/{article_id}");
    let paths = publish_article(&site, article_id, 1);
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let delay = Arc::new(FetchDelay::new());
    let harness =
        start_hooked_harness(site, http_proxy(&first.address()), Arc::clone(&delay), None).await;
    delay.arm(&article_path);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    tokio::time::timeout(Duration::from_secs(3), delay.wait_arrived())
        .await
        .expect("old route complete article response was captured");
    save_proxy(&harness.engine, http_proxy(&second.address())).await;
    delay.release();
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_proxy_saw(&first, &article_path);
    assert!(
        !second
            .request_targets()
            .iter()
            .any(|target| target.contains(&article_path)),
        "complete old-route article body must be used without a new-route retry: {:?}",
        second.request_targets()
    );
    assert_proxy_saw(&second, &format!("/viewer?articleId={article_id}&page=1"));
    assert_proxy_saw(&second, &paths[0]);
    assert_eq!(
        std::fs::read(
            harness
                .downloads
                .join(article_id.to_string())
                .join("001.webp")
        )
        .expect("read saved slide"),
        VALID_WEBP
    );
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_new_route_challenge_during_switch_cleanup_replaces_the_old_hold_without_being_cleared() {
    let site = TestSite::start().await;
    let article_id = 9_931_601u64;
    let article_path = format!("/articles/{article_id}");
    publish_article(&site, article_id, 1);
    site.challenge_path_next(&article_path, 2);
    let first = TestHttpProxy::start().await;
    let second = TestHttpProxy::start().await;
    let delay = Arc::new(FetchDelay::new());
    let pause = Arc::new(ApplyPause::new());
    let harness = start_hooked_harness(
        site,
        http_proxy(&first.address()),
        delay,
        Some(Arc::clone(&pause)),
    )
    .await;
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    expect_hold(
        &harness.engine,
        |hold| hold == Some(QueueHold::ClearanceRequired { rejected: false }),
        "old route clearance hold",
    )
    .await;
    wait_until(
        "old route clearance notification",
        Duration::from_secs(3),
        || harness.clearance.rejecteds().len() == 1,
    )
    .await;
    pause.arm();
    let engine = harness.engine.clone();
    let second_address = second.address();
    let save_task = tokio::spawn(async move {
        let mut settings = engine.settings();
        settings.proxy = http_proxy(&second_address);
        engine.update_settings(settings).await
    });
    wait_until(
        "new route challenge while switch cleanup is paused",
        Duration::from_secs(3),
        || pause.applied() && harness.clearance.rejecteds().len() == 2,
    )
    .await;
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::ClearanceRequired { rejected: false }),
        "new route challenge must publish a new hold"
    );
    assert_eq!(
        harness.clearance.rejecteds(),
        vec![false, false],
        "new route challenge must not be swallowed by the old hold"
    );
    pause.release();
    save_task
        .await
        .expect("save task joined")
        .expect("save task succeeded");
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::ClearanceRequired { rejected: false }),
        "switch cleanup must not clear the new route's hold"
    );
    assert_eq!(harness.clearance.calls(), 2);
    assert!(harness
        .engine
        .snapshot()
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .is_some_and(|job| job.error.is_none() && !job.status.is_terminal()));
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cover_rejected_before_sending_still_returns_rate_limited_after_a_route_was_applied() {
    let site = TestSite::start().await;
    let article_id = 9_931_701u64;
    let cover_path = format!("/covers/{article_id}.webp");
    site.serve(&cover_path, TestResponse::bytes(VALID_JPEG.to_vec()));
    site.serve(
        "/seed-429",
        TestResponse::status(429).with_header("Retry-After", "60"),
    );
    let proxy = TestHttpProxy::start().await;
    let harness = start_cutoff_harness(site, http_proxy(&proxy.address()), 1).await;
    let seed_url = Url::parse(&harness.site.url("/seed-429")).expect("seed URL");
    let seed = tokio::time::timeout(
        Duration::from_secs(3),
        harness.transport.fetch(SiteRequest::document(seed_url)),
    )
    .await
    .expect("seed 429 finishes");
    assert!(
        matches!(seed.result, Err(TransportError::RateLimited { .. })),
        "seed request must create a server 429 wait: {:?}",
        seed.result
    );
    let cover_url = Url::parse(&harness.site.url(&cover_path)).expect("cover URL");
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        harness.engine.cover(article_id, &cover_url),
    )
    .await
    .expect("unsent cover request must finish instead of retrying forever");
    let error = result.expect_err("a cover in 429 wait must be rejected, not fetched");
    assert_eq!(
        error.code,
        ErrorCode::RateLimited,
        "unsent cover must keep its original rate-limited result: {error:?}"
    );
    assert_eq!(error.status, None);
    shutdown(&harness.engine).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupported_request_still_returns_its_original_error_after_a_route_was_applied() {
    let site = TestSite::start().await;
    let proxy = TestHttpProxy::start().await;
    let harness = start_cutoff_harness(site, http_proxy(&proxy.address()), 1).await;
    let bad_url = Url::parse("ftp://example.test/file.webp").expect("unsupported URL");
    let result = tokio::time::timeout(
        Duration::from_secs(3),
        harness.engine.cover(9_931_702, &bad_url),
    )
    .await
    .expect("unsupported request must finish instead of retrying forever");
    let error = result.expect_err("an unsupported URL must fail");
    assert_eq!(
        error.code,
        ErrorCode::UnexpectedContent,
        "unsent unsupported request must keep its original error: {error:?}"
    );
    shutdown(&harness.engine).await;
}
