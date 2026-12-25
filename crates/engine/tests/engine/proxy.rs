use std::time::Duration;

use crate::support::{
    wait_for_terminal, EngineHarness, ProxyRecorder, TestArticle, TestResponse, VALID_WEBP,
};
use hentaipaw_engine::{ClearanceOutcome, DownloadJob, JobStatus};

async fn run_one_article(harness: &EngineHarness, article_id: u64) -> DownloadJob {
    let slide_path = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);
    let submitted = harness
        .engine
        .submit_article_url(&harness.site.url(&format!("/articles/{article_id}")))
        .await
        .expect("submit Article URL");
    tokio::time::timeout(
        Duration::from_secs(10),
        wait_for_terminal(&harness.engine, &submitted.id),
    )
    .await
    .expect("timed out waiting for the proxied Article to finish")
}

#[tokio::test]
async fn loopback_only_transport_ignores_the_configured_proxy() {
    let proxy = ProxyRecorder::start().await;
    let harness =
        EngineHarness::start_with_proxy(ClearanceOutcome::Unavailable, &proxy.url(), true).await;
    let article_id = 9_200_001;
    let job = run_one_article(&harness, article_id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert!(
        proxy.request_targets().is_empty(),
        "loopback mode must not send any request through a proxy: {:?}",
        proxy.request_targets()
    );
    assert_eq!(
        harness.site.request_paths(),
        vec![
            format!("/articles/{article_id}"),
            format!("/viewer?articleId={article_id}&page=1"),
            format!("/cdn/{article_id}/1.webp"),
        ],
        "the loopback fixture must receive the requests directly"
    );
}

#[tokio::test]
async fn normal_transport_still_uses_the_configured_proxy() {
    let proxy = ProxyRecorder::start().await;
    let harness =
        EngineHarness::start_with_proxy(ClearanceOutcome::Unavailable, &proxy.url(), false).await;
    let article_id = 9_200_002;
    let job = run_one_article(&harness, article_id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    let targets = proxy.request_targets();
    assert!(
        targets
            .iter()
            .any(|target| target.ends_with(&format!("/cdn/{article_id}/1.webp"))),
        "normal mode must keep sending requests through the proxy: {targets:?}"
    );
    assert_eq!(
        targets.len(),
        3,
        "article, viewer and Slide go via the proxy"
    );
    assert_eq!(
        harness.site.request_paths().len(),
        3,
        "the proxy forwarded the requests to the fixture"
    );
}
