use crate::support::{wait_for_terminal, EngineHarness, TestArticle, TestResponse, VALID_WEBP};
use hentaipaw_engine::{ClearanceOutcome, JobStatus};

#[tokio::test]
async fn submits_a_clean_article_url_and_returns_the_updated_snapshot() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let site = &harness.site;
    let article_id = 9_300_001;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![site.url(&slide_path)];
    site.publish(&article);

    let submitted = harness
        .engine
        .submit_text(&site.url(&format!("/articles/{article_id}")))
        .await
        .expect("submit Article URL in text");

    assert_eq!(submitted.added.len(), 1);
    assert_eq!(submitted.added[0].article_id, article_id);
    assert!(submitted.duplicates.is_empty());
    assert!(submitted.listings.is_empty());
    let added = &submitted.added[0];
    let job = submitted
        .snapshot
        .jobs
        .iter()
        .find(|job| job.id == added.job_id)
        .expect("the returned snapshot includes the added Download Job");
    assert_eq!(job.article_id, article_id);
    assert_eq!(
        job.source_url.as_str(),
        site.url(&format!("/articles/{article_id}")),
        "an Article always gets the canonical /articles/{{id}} source URL"
    );

    let job = wait_for_terminal(&harness.engine, &added.job_id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
}

#[tokio::test]
async fn text_without_any_usable_url_is_a_normal_result_with_empty_lists() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let base = harness.site.base_url().to_string();
    let before = harness.engine.snapshot();
    let cases = [
        String::new(),
        "   ".to_string(),
        "just chatting, no links here".to_string(),
        "https://example.com/articles/9000001".to_string(),
        format!("{base}articles/not-a-number"),
        format!("{base}articles/0"),
    ];

    for case in &cases {
        let result = harness
            .engine
            .submit_text(case)
            .await
            .unwrap_or_else(|error| {
                panic!("text without usable URLs is not an error ({case:?}): {error:?}")
            });
        assert!(result.added.is_empty(), "input {case:?}");
        assert!(result.duplicates.is_empty(), "input {case:?}");
        assert!(result.listings.is_empty(), "input {case:?}");
        assert_eq!(
            result.snapshot, before,
            "no snapshot is published for input {case:?}"
        );
    }

    assert!(harness.engine.snapshot().jobs.is_empty());
    assert!(
        harness.site.request_paths().is_empty(),
        "text without usable URLs must not touch the network"
    );
}
