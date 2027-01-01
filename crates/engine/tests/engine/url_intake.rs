use std::sync::Arc;

use crate::support::{
    open_test_engine, wait_for_terminal, EngineHarness, TestArticle, TestClearanceProvider,
    TestResponse, TestSite, VALID_WEBP,
};
use hentaipaw_engine::{
    DownloaderEngine, DuplicateArticle, DuplicateReason, EngineConfig, ErrorCode, JobStatus,
    Listing, ListingKind, ReqwestSiteTransport, SiteOrigin, SubmissionResult, Url,
};

fn site_base(site: &TestSite) -> String {
    site.base_url().as_str().trim_end_matches('/').to_string()
}

#[tokio::test]
async fn submits_a_clean_article_url_and_returns_the_updated_snapshot() {
    let harness = EngineHarness::start().await;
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
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn text_without_any_usable_url_is_a_normal_result_with_empty_lists() {
    let harness = EngineHarness::start().await;

    let base = site_base(&harness.site);
    let before = harness.engine.snapshot();
    let cases = [
        String::new(),
        "   ".to_string(),
        "just chatting, no links here".to_string(),
        "https://example.com/articles/9000001".to_string(),
        format!("{base}/articles/not-a-number"),
        format!("{base}/articles/0"),
    ];

    for case in &cases {
        let result = submit_text_or_panic(&harness.engine, "unusable input", case).await;
        assert!(
            result.added.is_empty() && result.duplicates.is_empty() && result.listings.is_empty(),
            "input {case:?}: {result:?}"
        );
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
    harness.engine.shutdown().await;
}

fn render_case(template: &str, site: &TestSite, first_id: u64) -> String {
    let base_url = site.base_url();
    let base = base_url.as_str().trim_end_matches('/');
    let host = base_url.host_str().expect("site host");
    let port = base_url.port().expect("site port");
    let authority = format!("{host}:{port}");
    let other_port = if port == u16::MAX { port - 1 } else { port + 1 };
    let other_base = format!("http://{host}:{other_port}");
    template
        .replace("{base}", base)
        .replace("{authority}", &authority)
        .replace("{otherbase}", &other_base)
        .replace("{a}", &first_id.to_string())
        .replace("{b}", &(first_id + 1).to_string())
        .replace("{c}", &(first_id + 2).to_string())
}

async fn wait_for_all_added(harness: &EngineHarness, result: &SubmissionResult) {
    for added in &result.added {
        wait_for_terminal(&harness.engine, &added.job_id).await;
    }
}

async fn wait_for_request(site: &TestSite, path: &str) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if site
            .request_paths()
            .iter()
            .any(|requested| requested == path)
        {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for the fixture to receive {path}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

async fn submit_text_or_panic(
    engine: &DownloaderEngine,
    name: &str,
    input: &str,
) -> SubmissionResult {
    engine
        .submit_text(input)
        .await
        .unwrap_or_else(|error| panic!("{name}: submit_text failed: {error:?}"))
}

#[tokio::test]
async fn treats_article_and_viewer_url_forms_as_the_same_article() {
    let harness = EngineHarness::start().await;
    let cases = [
        ("viewer with page", "{base}/viewer?articleId={a}&page=1"),
        (
            "viewer with page before articleId",
            "{base}/viewer?page=2&articleId={a}",
        ),
        (
            "viewer with extra parameters",
            "{base}/viewer?foo=1&articleId={a}&page=4&bar=2",
        ),
        (
            "viewer with a non-numeric page value",
            "{base}/viewer?articleId={a}&page=abc",
        ),
        (
            "viewer with HTML-escaped ampersand",
            "{base}/viewer?articleId={a}&amp;page=1",
        ),
        (
            "viewer with a fragment",
            "{base}/viewer?articleId={a}&page=1#comments",
        ),
        (
            "angle-bracketed viewer URL",
            "<{base}/viewer?articleId={a}&page=1>",
        ),
        (
            "Markdown viewer link",
            "[viewer]({base}/viewer?page=2&articleId={a})",
        ),
        (
            "viewer URL followed directly by Korean",
            "{base}/viewer?articleId={a}입니다",
        ),
    ];

    for (index, (label, template)) in cases.iter().enumerate() {
        let article_id = 9_600_000 + index as u64 + 1;
        let input = render_case(template, &harness.site, article_id);
        let result = submit_text_or_panic(&harness.engine, label, &input).await;
        assert_eq!(result.added.len(), 1, "{label}: input {input:?}");
        assert_eq!(
            result.added[0].article_id, article_id,
            "{label}: input {input:?}"
        );
        assert!(result.duplicates.is_empty(), "{label}: {input:?}");
        assert!(result.listings.is_empty(), "{label}: {input:?}");
        let job = result
            .snapshot
            .jobs
            .iter()
            .find(|job| job.id == result.added[0].job_id)
            .expect("added job is present in the returned snapshot");
        assert_eq!(job.article_id, article_id, "{label}");
        assert_eq!(
            job.source_url.as_str(),
            harness.site.url(&format!("/articles/{article_id}")),
            "{label}: every Article form resolves to the canonical Article URL"
        );
        wait_for_all_added(&harness, &result).await;
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn classifies_listing_urls_with_kind_and_preserves_query_parameters() {
    let harness = EngineHarness::start().await;
    let before = harness.engine.snapshot();
    let cases = [
        (
            "artist with query parameters",
            "{base}/artists/100001?page=2&sort=name",
            ListingKind::Artist,
            "/artists/100001?page=2&sort=name",
        ),
        (
            "tag with keyword and type filters",
            "{base}/tags/100003?keyword=full+color&type=popular",
            ListingKind::Tag,
            "/tags/100003?keyword=full+color&type=popular",
        ),
        (
            "tag with filters in reverse order",
            "{base}/tags/100003?type=popular&keyword=full%20color",
            ListingKind::Tag,
            "/tags/100003?type=popular&keyword=full%20color",
        ),
        (
            "tag with repeated query keys",
            "{base}/tags/100003?keyword=a&keyword=b&page=2",
            ListingKind::Tag,
            "/tags/100003?keyword=a&keyword=b&page=2",
        ),
        (
            "tag with a trailing slash",
            "{base}/tags/100003/",
            ListingKind::Tag,
            "/tags/100003/",
        ),
        (
            "parody path",
            "{base}/parodies/100002?page=2",
            ListingKind::Parody,
            "/parodies/100002?page=2",
        ),
        (
            "group path",
            "{base}/groups/42?page=1",
            ListingKind::Group,
            "/groups/42?page=1",
        ),
        (
            "character path",
            "{base}/characters/7",
            ListingKind::Character,
            "/characters/7",
        ),
        (
            "category path",
            "{base}/categories/1?type=popular",
            ListingKind::Category,
            "/categories/1?type=popular",
        ),
        (
            "search with keyword and type",
            "{base}/articles/search?keyword=full+color&type=popular",
            ListingKind::Search,
            "/articles/search?keyword=full+color&type=popular",
        ),
        (
            "search with HTML-escaped ampersands",
            "{base}/articles/search?keyword=full+color&amp;page=2&amp;type=popular",
            ListingKind::Search,
            "/articles/search?keyword=full+color&page=2&type=popular",
        ),
        (
            "search without a query",
            "{base}/articles/search",
            ListingKind::Search,
            "/articles/search",
        ),
        (
            "rank with query parameters",
            "{base}/articles/rank?type=popular&page=2",
            ListingKind::Rank,
            "/articles/rank?type=popular&page=2",
        ),
        (
            "home with page",
            "{base}/?page=1",
            ListingKind::Home,
            "/?page=1",
        ),
        (
            "home with filters before page",
            "{base}/?type=popular&page=4",
            ListingKind::Home,
            "/?type=popular&page=4",
        ),
        (
            "home without a slash before the query",
            "{base}?page=5",
            ListingKind::Home,
            "/?page=5",
        ),
        (
            "home with an HTML-escaped ampersand",
            "{base}/?page=2&amp;sort=asc",
            ListingKind::Home,
            "/?page=2&sort=asc",
        ),
    ];

    for (index, (label, template, kind, expected_path)) in cases.iter().enumerate() {
        let input = render_case(template, &harness.site, 9_700_000 + index as u64);
        let result = submit_text_or_panic(&harness.engine, label, &input).await;
        assert!(result.added.is_empty(), "{label}: input {input:?}");
        assert!(result.duplicates.is_empty(), "{label}: input {input:?}");
        assert_eq!(
            result.snapshot, before,
            "{label}: a Listing must not publish a snapshot (input {input:?})"
        );
        assert_eq!(
            result.listings,
            vec![Listing {
                kind: *kind,
                url: harness.site.url(expected_path),
            }],
            "{label}: input {input:?}"
        );
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn deduplicates_listings_by_normalized_url_in_order_of_appearance() {
    let harness = EngineHarness::start().await;

    let base = site_base(&harness.site);
    let input = format!(
        "first {base}/tags/100003?page=2&type=popular\n\
         second {base}/articles/search?keyword=full+color&amp;type=popular\n\
         again {base}/tags/100003?page=2&amp;type=popular\n\
         home {base}/?page=2&sort=asc\n\
         repeat {base}/tags/100003?page=2&type=popular"
    );
    let before = harness.engine.snapshot();
    let result = harness
        .engine
        .submit_text(&input)
        .await
        .expect("text is always accepted");
    assert!(result.added.is_empty());
    assert!(result.duplicates.is_empty());
    assert_eq!(result.snapshot, before);
    let kinds = result
        .listings
        .iter()
        .map(|listing| listing.kind)
        .collect::<Vec<_>>();
    assert_eq!(
        kinds,
        vec![ListingKind::Tag, ListingKind::Search, ListingKind::Home],
        "normalized duplicate listings are dropped in favour of the first appearance"
    );
    let urls = result
        .listings
        .iter()
        .map(|listing| listing.url.as_str())
        .collect::<Vec<_>>();
    assert_eq!(
        urls,
        vec![
            harness.site.url("/tags/100003?page=2&type=popular"),
            harness
                .site
                .url("/articles/search?keyword=full+color&type=popular"),
            harness.site.url("/?page=2&sort=asc"),
        ]
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn reports_listings_together_with_added_articles() {
    let harness = EngineHarness::start().await;
    let article_id = 9_300_003u64;
    let base = site_base(&harness.site);
    let input = format!(
        "tags: {base}/tags/100003?type=popular\n\
         article: {base}/articles/{article_id}\n\
         home: {base}/?page=2"
    );
    let result = harness
        .engine
        .submit_text(&input)
        .await
        .expect("text is always accepted");
    assert_eq!(result.added.len(), 1);
    assert_eq!(result.added[0].article_id, article_id);
    assert!(result.duplicates.is_empty());
    assert!(
        result
            .snapshot
            .jobs
            .iter()
            .any(|job| job.id == result.added[0].job_id),
        "the returned snapshot includes the added Download Job"
    );
    assert_eq!(
        result
            .listings
            .iter()
            .map(|listing| listing.kind)
            .collect::<Vec<_>>(),
        vec![ListingKind::Tag, ListingKind::Home],
        "listings keep their order of appearance alongside Article URLs"
    );
    wait_for_all_added(&harness, &result).await;
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn deduplicates_equivalent_articles_in_one_submission_with_one_snapshot() {
    let harness = EngineHarness::start().await;

    let base = site_base(&harness.site);
    let first_id = 9_300_010u64;
    let second_id = first_id + 1;
    let input = format!(
        "{base}/articles/{first_id} {base}/viewer?articleId={first_id}&page=2 \
         {base}/articles/{first_id}\n\
         {base}/viewer?page=3&articleId={first_id} {base}/articles/{second_id} \
         {base}/viewer?articleId={second_id}&page=1 {base}/articles/{second_id}"
    );
    let before = harness.engine.snapshot();
    let result = harness
        .engine
        .submit_text(&input)
        .await
        .expect("text is always accepted");

    assert_eq!(
        result.snapshot.revision,
        before.revision + 1,
        "all new Download Jobs and their start state are published in one snapshot"
    );
    assert_eq!(result.snapshot.jobs.len(), before.jobs.len() + 2);
    assert_eq!(
        result
            .added
            .iter()
            .map(|added| added.article_id)
            .collect::<Vec<_>>(),
        vec![first_id, second_id],
        "new Articles become jobs in order of first appearance"
    );
    assert_eq!(
        result
            .snapshot
            .jobs
            .iter()
            .map(|job| (job.id.clone(), job.article_id))
            .collect::<Vec<_>>(),
        result
            .added
            .iter()
            .map(|added| (added.job_id.clone(), added.article_id))
            .collect::<Vec<_>>(),
        "the snapshot lists the added jobs in the same order"
    );
    assert_eq!(
        result.duplicates,
        vec![
            DuplicateArticle {
                article_id: first_id,
                reason: DuplicateReason::RepeatedInSubmission,
            },
            DuplicateArticle {
                article_id: second_id,
                reason: DuplicateReason::RepeatedInSubmission,
            },
        ],
        "an Article added and then repeated appears in both added and duplicates, once in duplicates"
    );
    assert_eq!(
        result
            .duplicates
            .iter()
            .filter(|duplicate| duplicate.article_id == first_id)
            .count(),
        1,
        "duplicates has at most one entry per Article id"
    );

    wait_for_all_added(&harness, &result).await;
    assert_eq!(
        harness.engine.snapshot().jobs.len(),
        2,
        "repeated URLs must never create extra Download Jobs"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn reports_already_active_once_and_still_adds_a_new_article() {
    let harness = EngineHarness::start().await;

    let base = site_base(&harness.site);
    let active_id = 9_300_020u64;
    let new_id = active_id + 1;
    let active_path = format!("/articles/{active_id}");
    let gate = harness.site.hold_response(&active_path);

    let first = harness
        .engine
        .submit_text(&format!("{base}/articles/{active_id}"))
        .await
        .expect("text is always accepted");
    assert_eq!(first.added.len(), 1);
    wait_for_request(&harness.site, &active_path).await;

    let active_before = harness.engine.snapshot();
    let duplicates_only = harness
        .engine
        .submit_text(&format!(
            "{base}/viewer?articleId={active_id}&page=4 {base}/articles/{active_id}"
        ))
        .await
        .expect("text is always accepted");
    assert!(duplicates_only.added.is_empty());
    assert_eq!(
        duplicates_only.duplicates,
        vec![DuplicateArticle {
            article_id: active_id,
            reason: DuplicateReason::AlreadyActive,
        }],
        "already_active wins and is reported once even when the Article repeats"
    );
    assert_eq!(
        duplicates_only.snapshot, active_before,
        "an all-duplicate submission publishes no snapshot"
    );

    let with_new = harness
        .engine
        .submit_text(&format!(
            "{base}/articles/{active_id} {base}/articles/{new_id}"
        ))
        .await
        .expect("text is always accepted");
    assert_eq!(with_new.added.len(), 1);
    assert_eq!(with_new.added[0].article_id, new_id);
    assert_eq!(
        with_new.duplicates,
        vec![DuplicateArticle {
            article_id: active_id,
            reason: DuplicateReason::AlreadyActive,
        }]
    );
    assert_eq!(
        with_new.snapshot.revision,
        active_before.revision + 1,
        "only the new Article and its start state are published"
    );
    assert_eq!(with_new.snapshot.jobs.len(), 2);
    assert_eq!(
        with_new
            .snapshot
            .jobs
            .iter()
            .map(|job| job.article_id)
            .collect::<Vec<_>>(),
        vec![active_id, new_id]
    );

    gate.release();
    for added in first.added.iter().chain(with_new.added.iter()) {
        wait_for_terminal(&harness.engine, &added.job_id).await;
    }

    assert_eq!(
        harness
            .engine
            .snapshot()
            .jobs
            .iter()
            .filter(|job| job.article_id == active_id)
            .count(),
        1,
        "the active Article never gets a second Download Job"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn rejects_resubmitting_an_article_while_its_job_is_downloading() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let article_id = 9_300_040u64;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![site.url(&slide_path)];
    site.publish(&article);
    let gate = site.hold_response(&slide_path);

    let first = harness
        .engine
        .submit_text(&site.url(&format!("/articles/{article_id}")))
        .await
        .expect("text is always accepted");
    assert_eq!(first.added.len(), 1);
    wait_for_request(site, &slide_path).await;

    let downloading = harness.engine.snapshot();
    assert_eq!(downloading.jobs.len(), 1);
    assert_eq!(
        downloading.jobs[0].status,
        JobStatus::Downloading,
        "the held Slide response keeps the job in the downloading state"
    );

    let duplicate = harness
        .engine
        .submit_text(&site.url(&format!("/viewer?articleId={article_id}&page=3")))
        .await
        .expect("text is always accepted");
    assert!(duplicate.added.is_empty());
    assert_eq!(
        duplicate.duplicates,
        vec![DuplicateArticle {
            article_id,
            reason: DuplicateReason::AlreadyActive,
        }],
        "a downloading job blocks a duplicate submitted through the viewer form"
    );
    assert_eq!(
        duplicate.snapshot, downloading,
        "the downloading duplicate check publishes no snapshot"
    );
    assert_eq!(
        harness.engine.snapshot().jobs.len(),
        1,
        "no second job may be created while the first is downloading"
    );

    gate.release();
    let job = wait_for_terminal(&harness.engine, &first.added[0].job_id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(harness.engine.snapshot().jobs.len(), 1);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn completed_articles_need_force_redownload_and_failed_jobs_do_not_block_a_new_submission() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let completed_id = 9_300_030u64;
    let slide_path = format!("/cdn/{completed_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(completed_id);
    article.slide_urls = vec![site.url(&slide_path)];
    site.publish(&article);

    let first = harness
        .engine
        .submit_text(&site.url(&format!("/articles/{completed_id}")))
        .await
        .expect("text is always accepted");
    let first_job = wait_for_terminal(&harness.engine, &first.added[0].job_id).await;
    assert_eq!(
        first_job.status,
        JobStatus::Completed,
        "error: {:?}",
        first_job.error
    );

    let second = harness
        .engine
        .submit_text(&site.url(&format!("/viewer?articleId={completed_id}&page=2")))
        .await
        .expect("text is always accepted");
    assert!(second.added.is_empty());
    assert!(second.duplicates.is_empty());
    assert_eq!(second.already_downloaded.len(), 1);
    assert_eq!(second.already_downloaded[0].article_id, completed_id);
    assert_eq!(
        harness.engine.snapshot().jobs.len(),
        1,
        "an already completed Article creates no Download Job from submit_text"
    );

    let forced = harness
        .engine
        .force_redownload(&[completed_id])
        .await
        .expect("force redownload is accepted");
    assert_eq!(forced.added.len(), 1);
    assert_eq!(forced.added[0].article_id, completed_id);
    assert_ne!(forced.added[0].job_id, first.added[0].job_id);
    assert!(forced.duplicates.is_empty());
    assert!(forced.already_downloaded.is_empty());
    let second_job = wait_for_terminal(&harness.engine, &forced.added[0].job_id).await;
    assert_eq!(
        second_job.status,
        JobStatus::Completed,
        "error: {:?}",
        second_job.error
    );
    assert!(second_job.is_replacement);
    assert_eq!(
        harness
            .engine
            .snapshot()
            .jobs
            .iter()
            .filter(|job| job.article_id == completed_id)
            .count(),
        1,
        "a completed replacement removes the superseded completed job from the list"
    );
    assert_eq!(
        harness.engine.snapshot().jobs[0].id,
        forced.added[0].job_id,
        "the replacement job is the remaining completed job"
    );

    let failed_id = completed_id + 1;
    let failed_first = harness
        .engine
        .submit_text(&site.url(&format!("/articles/{failed_id}")))
        .await
        .expect("text is always accepted");
    let failed_first_job = wait_for_terminal(&harness.engine, &failed_first.added[0].job_id).await;
    assert_eq!(failed_first_job.status, JobStatus::Failed);

    let failed_second = harness
        .engine
        .submit_text(&site.url(&format!("/articles/{failed_id}")))
        .await
        .expect("text is always accepted");
    assert_eq!(failed_second.added.len(), 1);
    assert_eq!(failed_second.added[0].article_id, failed_id);
    assert_ne!(failed_second.added[0].job_id, failed_first.added[0].job_id);
    assert!(failed_second.duplicates.is_empty());
    let failed_second_job =
        wait_for_terminal(&harness.engine, &failed_second.added[0].job_id).await;
    assert_eq!(failed_second_job.status, JobStatus::Failed);
    assert_eq!(
        harness
            .engine
            .snapshot()
            .jobs
            .iter()
            .filter(|job| job.article_id == failed_id)
            .count(),
        2,
        "a failed job does not block a new Download Job for the same Article"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn ignores_look_alike_origins_and_unroutable_site_paths() {
    let harness = EngineHarness::start().await;
    let cases = [
        (
            "site host only in the userinfo",
            "http://{authority}@evil.test/articles/{a}",
        ),
        (
            "wrong scheme for the configured origin",
            "https://{authority}/articles/{a}",
        ),
        (
            "wrong port for the configured origin",
            "{otherbase}/articles/{a}",
        ),
        (
            "site path with an extra segment",
            "{base}/articles/{a}/extra",
        ),
        ("zero Article id", "{base}/articles/0"),
        ("non-numeric Article id", "{base}/articles/not-an-id"),
        (
            "Article id above the JavaScript-safe range",
            "{base}/articles/9007199254740992",
        ),
        ("bare home page", "{base}/"),
        ("unrelated site path", "{base}/articles-foo/{a}"),
        ("viewer without articleId", "{base}/viewer?page=1"),
        ("viewer with zero articleId", "{base}/viewer?articleId=0"),
        (
            "viewer with non-numeric articleId",
            "{base}/viewer?articleId=abc&page=1",
        ),
        (
            "viewer with out-of-range articleId",
            "{base}/viewer?articleId=9007199254740992",
        ),
        ("viewer path with an extra segment", "{base}/viewer/{a}"),
        ("home without a page parameter", "{base}/?foo=bar"),
        ("home with a non-numeric page", "{base}/?page=abc"),
        ("home with an empty page", "{base}/?page="),
        (
            "search with an extra path segment",
            "{base}/articles/search/extra",
        ),
        (
            "rank with an extra path segment",
            "{base}/articles/rank/extra",
        ),
        ("singular artist path", "{base}/artist/{a}"),
    ];

    let before = harness.engine.snapshot();
    for (index, (label, template)) in cases.iter().enumerate() {
        let input = render_case(template, &harness.site, 9_500_000 + index as u64 * 10 + 1);
        let result = submit_text_or_panic(&harness.engine, label, &input).await;
        assert!(result.added.is_empty(), "{label}: input {input:?}");
        assert!(result.duplicates.is_empty(), "{label}: input {input:?}");
        assert!(result.listings.is_empty(), "{label}: input {input:?}");
        assert_eq!(
            result.snapshot, before,
            "{label}: an ignored URL must not publish a snapshot (input {input:?})"
        );
    }

    assert!(
        harness.site.request_paths().is_empty(),
        "ignored URLs must never touch the network: {:?}",
        harness.site.request_paths()
    );
    harness.engine.shutdown().await;
}

struct ProductionHarness {
    engine: DownloaderEngine,
    _downloads: tempfile::TempDir,
    _clearance: Arc<TestClearanceProvider>,
}

/// Production origin configured, with the loopback-only transport so an
/// accidental extraction can never reach the live site.
async fn production_harness() -> ProductionHarness {
    let downloads = tempfile::tempdir().expect("temporary download root");
    let base_url = Url::parse("https://hentaipaw.com/").expect("production origin");
    let origin = SiteOrigin::from_url(&base_url).expect("production origin");
    let config = EngineConfig::new(base_url, downloads.path().join("downloads"))
        .expect("valid production engine config");
    let transport = Arc::new(
        ReqwestSiteTransport::loopback_only(origin).expect("build loopback-only transport"),
    );
    let clearance = TestClearanceProvider::new();
    let engine = open_test_engine(
        config,
        downloads.path().join("data"),
        transport,
        clearance.clone(),
    )
    .await
    .expect("open production-origin engine");
    ProductionHarness {
        engine,
        _downloads: downloads,
        _clearance: clearance,
    }
}

#[tokio::test]
async fn ignores_look_alikes_of_the_production_origin() {
    let harness = production_harness().await;
    let input = [
        "https://hentaipaw.com.evil.test/articles/1",
        "https://evil-hentaipaw.com/articles/2",
        "https://hentaipaw.com@evil.test/articles/3",
        "https://user@hentaipaw.com/articles/4",
        "http://hentaipaw.com/articles/5",
        "https://hentaipaw.com:8443/articles/6",
        "https://hentaipaw.com/articles/7/extra",
        "https://hentaipaw.com/",
    ]
    .join("\n");

    let result = harness
        .engine
        .submit_text(&input)
        .await
        .expect("text is always accepted");
    assert!(result.added.is_empty(), "added: {:?}", result.added);
    assert!(result.duplicates.is_empty());
    assert!(result.listings.is_empty());
    assert!(result.snapshot.jobs.is_empty());
    harness.engine.shutdown().await;
}

#[derive(Clone, Copy)]
enum Expected {
    Nothing,
    Articles(&'static [u64]),
    Listing(
        ListingKind,
        &'static str,
        &'static [(&'static str, &'static str)],
    ),
}

const fn articles(ids: &'static [u64]) -> Expected {
    Expected::Articles(ids)
}

const fn listing(
    kind: ListingKind,
    path: &'static str,
    query: &'static [(&'static str, &'static str)],
) -> Expected {
    Expected::Listing(kind, path, query)
}

const NOTHING: Expected = Expected::Nothing;

const SEARCH_CAT: Expected = listing(
    ListingKind::Search,
    "/articles/search",
    &[("keyword", "cat")],
);

const TAG_CAT: Expected = listing(ListingKind::Tag, "/tags/100003", &[("keyword", "cat")]);

fn case(
    label: &'static str,
    input: impl Into<String>,
    expected: Expected,
) -> (&'static str, String, Expected) {
    (label, input.into(), expected)
}

async fn assert_boundary_case(label: &str, input: &str, expected: Expected) {
    let harness = production_harness().await;
    let result = harness
        .engine
        .submit_text(input)
        .await
        .unwrap_or_else(|error| panic!("{label}: submit_text failed: {error:?}"));
    assert!(
        result.duplicates.is_empty(),
        "{label}: unexpected duplicates {:?} for {input:?}",
        result.duplicates
    );
    let added_ids = result
        .added
        .iter()
        .map(|added| added.article_id)
        .collect::<Vec<_>>();
    match expected {
        Expected::Nothing => {
            assert!(
                added_ids.is_empty() && result.listings.is_empty() && result.snapshot.jobs.is_empty(),
                "{label}: expected nothing, got added {added_ids:?}, listings {:?}, jobs {} for {input:?}",
                result.listings,
                result.snapshot.jobs.len()
            );
        }
        Expected::Articles(ids) => {
            assert!(
                result.listings.is_empty(),
                "{label}: unexpected listings {:?} for {input:?}",
                result.listings
            );
            assert_eq!(added_ids, ids, "{label}: input {input:?}");
            assert_eq!(
                result.snapshot.jobs.len(),
                ids.len(),
                "{label}: jobs for {input:?}"
            );
            for added in &result.added {
                let job = wait_for_terminal(&harness.engine, &added.job_id).await;
                assert_eq!(
                    job.status,
                    JobStatus::Failed,
                    "{label}: the loopback-only transport must refuse production Articles"
                );
            }
        }
        Expected::Listing(kind, path, query) => {
            assert!(
                added_ids.is_empty() && result.snapshot.jobs.is_empty(),
                "{label}: a Listing must not add jobs for {input:?}"
            );
            assert_eq!(
                result.listings.len(),
                1,
                "{label}: listings {:?} for {input:?}",
                result.listings
            );
            let actual = &result.listings[0];
            assert_eq!(actual.kind, kind, "{label}: input {input:?}");
            assert!(
                actual.url.starts_with("https://hentaipaw.com/"),
                "{label}: Listing URL {:?}",
                actual.url
            );
            let url = Url::parse(&actual.url)
                .unwrap_or_else(|error| panic!("{label}: non-absolute Listing URL: {error}"));
            assert_eq!(
                url.path(),
                path,
                "{label}: Listing URL {:?} for {input:?}",
                actual.url
            );
            let actual_query = url
                .query_pairs()
                .map(|(key, value)| (key.into_owned(), value.into_owned()))
                .collect::<Vec<_>>();
            let expected_query = query
                .iter()
                .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
                .collect::<Vec<_>>();
            assert_eq!(
                actual_query, expected_query,
                "{label}: Listing URL {:?} for {input:?}",
                actual.url
            );
        }
    }
    harness.engine.shutdown().await;
}

/// Every row of the contract's Examples and Known limits tables, plus rows for
/// the rule clauses those tables do not exercise. Source: "Decision: URL
/// extraction contract" on avgnerd/hentaipaw-downloader#13.
#[tokio::test]
#[rustfmt::skip]
async fn applies_the_url_extraction_contract() {
    use ListingKind::{Home, Rank, Search, Tag};

    let a = "https://hentaipaw.com/articles/42";
    let b = "https://hentaipaw.com/articles/43";
    let v = "https://hentaipaw.com/viewer?articleId=42";
    let s = "https://hentaipaw.com/articles/search?";
    let f = "https://example.org/";

    let mut cases = vec![
        // Examples rows 1-8: schemes, origin, Article ids and viewer.
        case("examples 1: Korean suffix then next scheme", format!("{a}봤어?{b}"), articles(&[42, 43])),
        case("examples 1: comma-separated Articles", format!("{a},{b}"), articles(&[42, 43])),
        case("examples 1: adjacent schemes", format!("{a}{b}"), articles(&[42, 43])),
        case("examples 1: parenthesized viewer and bracket Article", format!("({v}.) ({b})"), articles(&[42, 43])),
        case("examples 1: viewer in a comma-separated list", format!("42,{v},Title,{b}"), articles(&[42, 43])),
        case("examples 2: parenthesized Article", format!("({a})"), articles(&[42])),
        case("examples 2: Article followed by tildes", format!("{a}~~"), articles(&[42])),
        case("examples 2: Article with an unrelated query", format!("{a}&utm=1"), articles(&[42])),
        case("examples 2: quoted viewer then Korean", format!("\"{v}!\" 이거봐"), articles(&[42])),
        case("examples 2: old foreign link then new Article", format!("[old]({f}?q='90s),[new]({a})"), articles(&[42])),
        case("examples 3: site Article inside a foreign query", format!("{f}?next={a}"), articles(&[42])),
        case("examples 3: site Article inside an archive path", format!("https://web.archive.org/web/2024/{a}"), articles(&[42])),
        case("examples 4: emphasized Article with punctuation", format!("*_{b}_*."), articles(&[43])),
        case("examples 5: HTML-escaped ampersand in viewer", "https://hentaipaw.com/viewer?page=1&amp;articleId=42", articles(&[42])),
        case("examples 6: look-alike host suffix", "https://hentaipaw.com.evil.com/articles/42", NOTHING),
        case("examples 6: site host in userinfo", "https://user@hentaipaw.com/articles/42", NOTHING),
        case("examples 7: Article id followed by ASCII letters", "https://hentaipaw.com/articles/42abc", NOTHING),
        case("examples 7: Article id followed by slash and letters", "https://hentaipaw.com/articles/42/extra", NOTHING),
        case("examples 8: viewer without articleId", "https://hentaipaw.com/viewer?page=1", NOTHING),
        case("examples 8: viewer with conflicting articleIds", format!("{v}&articleId=43"), NOTHING),
        // Examples rows 9-14: Listings, trim and home.
        case("examples 9: Listing type value ends at Korean", format!("{s}keyword=한글&type=popular입니다"), listing(Search, "/articles/search", &[("keyword", "한글"), ("type", "popular")])),
        case("examples 9: Unicode numeric character stays in a keyword", "https://hentaipaw.com/articles/search?keyword=란마½&type=popular", listing(Search, "/articles/search", &[("keyword", "란마½"), ("type", "popular")])),
        case("examples 10: angle-wrapped search", format!("<{s}keyword=K-ON!>"), listing(Search, "/articles/search", &[("keyword", "K-ON!")])),
        case("examples 10: Markdown-wrapped search", format!("[검색]({s}keyword=K-ON!)"), listing(Search, "/articles/search", &[("keyword", "K-ON!")])),
        case("examples 11: rank with trailing period", "https://hentaipaw.com/articles/rank.", listing(Rank, "/articles/rank", &[])),
        case("examples 11: emphasized rank", "_https://hentaipaw.com/articles/rank_", listing(Rank, "/articles/rank", &[])),
        case("examples 12: tag path stops at parenthesis", "https://hentaipaw.com/tags/100003(추천)", listing(Tag, "/tags/100003", &[])),
        case("examples 13: tag path trims to empty identifier", "https://hentaipaw.com/tags/...", NOTHING),
        case("examples 14: empty path before query", "https://hentaipaw.com?page=5", listing(Home, "/", &[("page", "5")])),
        case("examples 14: home page ends at Korean", "https://hentaipaw.com/?page=2입니다", listing(Home, "/", &[("page", "2")])),
        // Every row of the contract's Known limits table.
        case("known limit: shortened Article link starts with digits", "https://hentaipaw.com/articles/12…", articles(&[12])),
        case("known limit: attached exclamation stays in keyword", format!("{s}keyword=cat!"), listing(Search, "/articles/search", &[("keyword", "cat!")])),
        case("known limit: attached Korean stays in keyword", format!("{s}keyword=cat입니다"), listing(Search, "/articles/search", &[("keyword", "cat입니다")])),
        case("known limit: quoted keyword keeps attached text", format!("'{s}keyword=cat'입니다"), listing(Search, "/articles/search", &[("keyword", "cat'입니다")])),
        case("known limit: bare comma cuts keyword", format!("{s}keyword=a,b"), listing(Search, "/articles/search", &[("keyword", "a")])),
        case("known limit: symbol cuts keyword", format!("{s}keyword=cat・dog"), listing(Search, "/articles/search", &[("keyword", "cat")])),
        case("known limit: nested Listing keeps outer params", format!("{f}?next={s}keyword=a&utm=1"), listing(Search, "/articles/search", &[("keyword", "a"), ("utm", "1")])),
        case("known limit: HTML entity ends query", "https://hentaipaw.com/articles/search?keyword=rock&#39;n&#39;roll&type=popular", listing(Search, "/articles/search", &[("keyword", "rock")])),
        case("known limit: JSON escape ends query", "https://hentaipaw.com/articles/search?keyword=rock\\u0026roll&type=popular", listing(Search, "/articles/search", &[("keyword", "rock")])),
        // Rule 1-2: scheme cutting, configured origin, default port and look-alikes.
        case("rule 1/2: scheme and origin are case-insensitive", "HTTPS://HENTAIPAW.COM/articles/42", articles(&[42])),
        case("rule 1/2: scheme glued to alphanumeric text starts a piece", format!("x{a}"), articles(&[42])),
        case("rule 2: default HTTPS port is optional", "https://hentaipaw.com:443/articles/42", articles(&[42])),
        case("rule 2: wrong port is not the site origin", "https://hentaipaw.com:8443/articles/42", NOTHING),
        case("rule 2: wrong scheme is not the site origin", "http://hentaipaw.com/articles/42", NOTHING),
        case("rule 2: host prefix look-alike is not the site origin", "https://evil-hentaipaw.com/articles/42", NOTHING),
        case("rule 2: origin must be followed by slash or question", "https://hentaipaw.com", NOTHING),
        // Rule 3-4: the whole leading digit run, range, and the optional slash.
        case("rule 3: zero is outside the id range", "https://hentaipaw.com/articles/0", NOTHING),
        case("rule 3: largest JavaScript-safe id is accepted", "https://hentaipaw.com/articles/9007199254740991", articles(&[9_007_199_254_740_991])),
        case("rule 3: id above the JavaScript-safe range is rejected", "https://hentaipaw.com/articles/9007199254740992", NOTHING),
        case("rule 3: leading zeros form one leading digit run", "https://hentaipaw.com/articles/0042", articles(&[42])),
        case("rule 3: non-ASCII after digits does not extend the id", "https://hentaipaw.com/articles/42를", articles(&[42])),
        case("rule 4: one trailing slash is allowed", "https://hentaipaw.com/articles/42/", articles(&[42])),
        case("rule 4: a digit after the trailing slash is rejected", "https://hentaipaw.com/articles/42/43", NOTHING),
        case("rule 4/1: a slash before a new scheme leaves a valid trailing slash", "https://hentaipaw.com/articles/42/https://example.org/", articles(&[42])),
        // Rule 5: only &amp; decodes; every other entity ends the query.
        case("rule 5: &amp; is decoded in any case", "https://hentaipaw.com/viewer?page=1&AMP;articleId=42", articles(&[42])),
        case("rule 5: letter entity ends the query", "https://hentaipaw.com/articles/search?keyword=a&lt;b&type=popular", listing(Search, "/articles/search", &[("keyword", "a")])),
        case("rule 5: decimal entity ends the query", "https://hentaipaw.com/articles/search?keyword=a&#34;b&type=popular", listing(Search, "/articles/search", &[("keyword", "a")])),
        case("rule 5: hex entity ends the query", "https://hentaipaw.com/articles/search?keyword=a&#x22;b&type=popular", listing(Search, "/articles/search", &[("keyword", "a")])),
        case("rule 5: only &amp; is decoded, not percent escapes", "https://hentaipaw.com/articles/search?keyword=a%26amp%3Bb", listing(Search, "/articles/search", &[("keyword", "a&amp;b")])),
        // Rule 6: whitespace, control, non-ASCII and bracket rules.
        case("rule 6: whitespace ends the query", "https://hentaipaw.com/tags/100003?keyword=cat dog", TAG_CAT),
        case("rule 6: Unicode whitespace ends the query", "https://hentaipaw.com/tags/100003?keyword=cat\u{3000}dog", TAG_CAT),
        case("rule 6: a control character ends the query", "https://hentaipaw.com/tags/100003?keyword=cat\u{0001}dog", TAG_CAT),
        case("rule 6: a non-ASCII non-letter ends the query", "https://hentaipaw.com/tags/100003?keyword=cat😀dog", TAG_CAT),
        case("rule 6: a balanced parenthesis pair stays in the query", format!("{s}keyword=cat(dog)"), listing(Search, "/articles/search", &[("keyword", "cat(dog)")])),
        case("rule 6: parenthesis depth decreases after a match", "https://hentaipaw.com/articles/search?keyword=cat(dog))more", listing(Search, "/articles/search", &[("keyword", "cat(dog)")])),
        case("rule 6: a balanced square bracket pair stays in the query", format!("{s}keyword=cat[dog]"), listing(Search, "/articles/search", &[("keyword", "cat[dog]")])),
        case("rule 6: bracket depth decreases after a match", "https://hentaipaw.com/articles/search?keyword=cat[dog]]more", listing(Search, "/articles/search", &[("keyword", "cat[dog]")])),
        case("rule 6: an unmatched closing parenthesis ends the query", format!("{s}keyword=cat)dog"), SEARCH_CAT),
        case("rule 6: an unmatched closing bracket ends the query", format!("{s}keyword=cat]dog"), SEARCH_CAT),
        case("rule 6: an unmatched opening parenthesis stays in the query", format!("{s}keyword=cat(dog"), listing(Search, "/articles/search", &[("keyword", "cat(dog")])),
        case("rule 6: an unmatched opening bracket stays in the query", format!("{s}keyword=cat[dog"), listing(Search, "/articles/search", &[("keyword", "cat[dog")])),
        // Rule 7: viewer requirements.
        case("rule 7: viewer accepts its optional slash", "https://hentaipaw.com/viewer/?articleId=42", articles(&[42])),
        case("rule 7: viewer articleId must give an id", "https://hentaipaw.com/viewer?articleId=42abc", NOTHING),
        case("rule 7: viewer with an empty articleId is rejected", "https://hentaipaw.com/viewer?articleId=", NOTHING),
        case("rule 7: repeated equal articleId values are accepted", "https://hentaipaw.com/viewer?articleId=42&articleId=42", articles(&[42])),
        case("rule 7: viewer articleId follows rule 3 after its digits", "https://hentaipaw.com/viewer?articleId=42를", articles(&[42])),
        case("rule 7: viewer articleId percent-decodes to an invalid id", "https://hentaipaw.com/viewer?articleId=42%61", NOTHING),
        case("rule 7: viewer articleId is percent-decoded", "https://hentaipaw.com/viewer?articleId=%34%32", articles(&[42])),
        case("rule 7: decoded viewer articleIds conflict", "https://hentaipaw.com/viewer?articleId=42&articleId=4%33", NOTHING),
        case("rule 7/9: rule 9 does not apply to viewer URLs", "https://hentaipaw.com/viewer?page=2!&articleId=42", articles(&[42])),
        case("rule 7: every repeated articleId must be valid", "https://hentaipaw.com/viewer?articleId=42&articleId=bad", NOTHING),
        // Rule 8: path run, empty path, and the query equals condition.
        case("rule 8: query without an equals sign is dropped", "https://hentaipaw.com/tags/100003?foo", listing(Tag, "/tags/100003", &[])),
        case("rule 8: path run accepts letters, digits and -._~%+/", "https://hentaipaw.com/tags/a-b_c.d~e%20f+g?page=1", listing(Tag, "/tags/a-b_c.d~e%20f+g", &[("page", "1")])),
        case("rule 8: path run ends at a colon", "https://hentaipaw.com/tags/100003:extra", listing(Tag, "/tags/100003", &[])),
        case("rule 8: empty path with a query without equals yields nothing", "https://hentaipaw.com?foo", NOTHING),
        case("rule 8: search path with a query without equals drops the query", "https://hentaipaw.com/articles/search?keyword", listing(Search, "/articles/search", &[])),
        // Rule 9: exact Listing parameters page and type.
        case("rule 9: page and type values accept underscores and hyphens", format!("{s}type=full-color_1&page=2"), listing(Search, "/articles/search", &[("type", "full-color_1"), ("page", "2")])),
        case("rule 9: a non-ampersand character after a type value ends the URL", format!("{s}keyword=cat&type=popular!&page=2"), listing(Search, "/articles/search", &[("keyword", "cat"), ("type", "popular")])),
        case("rule 9: page and type may continue to later parameters", format!("{s}page=2&type=popular&keyword=cat"), listing(Search, "/articles/search", &[("page", "2"), ("type", "popular"), ("keyword", "cat")])),
        case("rule 9: only exact page and type parameter names restrict values", format!("{s}type[]=한글&keyword=cat&type=popular"), listing(Search, "/articles/search", &[("type[]", "한글"), ("keyword", "cat"), ("type", "popular")])),
        case("rule 9/10: home requires a numeric page value", "https://hentaipaw.com/?page=abc", NOTHING),
        // Rule 10: Listing trim.
        case("rule 10: trailing . : ? & ' are stripped repeatedly", format!("{s}keyword=cat...:?&'"), SEARCH_CAT),
        case("rule 10: a trailing tilde is stripped with a matching opener", "~https://hentaipaw.com/articles/rank~", listing(Rank, "/articles/rank", &[])),
        case("rule 10: a trailing star is stripped with a matching opener", format!("*{s}keyword=cat*"), SEARCH_CAT),
        case("rule 10: a trailing star stays without an opener", format!("{s}keyword=cat*"), listing(Search, "/articles/search", &[("keyword", "cat*")])),
        case("rule 10: only the same emphasis mark is stripped", format!("_{s}keyword=cat*"), listing(Search, "/articles/search", &[("keyword", "cat*")])),
        case("rule 10: a trailing underscore stays on an unopened path", "https://hentaipaw.com/tags/foo_", listing(Tag, "/tags/foo_", &[])),
        case("rule 10: a mirrored trailing underscore is stripped from a path", "_https://hentaipaw.com/tags/foo_", listing(Tag, "/tags/foo", &[])),
        // Rule 11: forms that are not supported.
        case("rule 11: percent-encoded site URL is not supported", "https://evil.test/?next=https%3A%2F%2Fhentaipaw.com%2Farticles%2F42", NOTHING),
        case("rule 11: escaped site URL is not supported", "https:\\/\\/hentaipaw.com\\/articles\\/42", NOTHING),
        case("rule 11: schemeless site URL is not supported", "hentaipaw.com/articles/42", NOTHING),
        // Messy plain text folded from the removed messy-text table.
        case("rule 2/4: full-width brackets around an Article", "「https://hentaipaw.com/articles/42」", articles(&[42])),
        case("rule 2/4: curly double quotes around an Article", "“https://hentaipaw.com/articles/42”", articles(&[42])),
        case("rule 2/4: curly single quotes around an Article", "‘https://hentaipaw.com/articles/42’", articles(&[42])),
        case("rule 2/4: backticked Article", "`https://hentaipaw.com/articles/42`", articles(&[42])),
        case("rule 2/4: HTML anchor href", "<a href=\"https://hentaipaw.com/articles/42\">link</a>", articles(&[42])),
        case("rule 2/4: Markdown inline link with a title", "[Article](https://hentaipaw.com/articles/42 \"title\")", articles(&[42])),
        case("rule 4: sentence punctuation after several Articles", "See https://hentaipaw.com/articles/42. Then https://hentaipaw.com/articles/43! Or https://hentaipaw.com/articles/44?", articles(&[42, 43, 44])),
        case("rule 4: Korean sentence punctuation after an Article", "https://hentaipaw.com/articles/42。다음", articles(&[42])),
        case("rule 1/4: adjacent parenthesized Articles", "(https://hentaipaw.com/articles/42)(https://hentaipaw.com/articles/43)", articles(&[42, 43])),
        case("rule 2: a long Korean prefix does not hide the Article", format!("{}https://hentaipaw.com/articles/42", "한".repeat(600)), articles(&[42])),
    ];

    for (label, mark) in [
        ("rule 6: `<` ends the query", '<'),
        ("rule 6: `>` ends the query", '>'),
        ("rule 6: `\"` ends the query", '"'),
        ("rule 6: backtick ends the query", '`'),
        ("rule 6: `|` ends the query", '|'),
        ("rule 6: backslash ends the query", '\\'),
        ("rule 6: `^` ends the query", '^'),
        ("rule 6: `{` ends the query", '{'),
        ("rule 6: `}` ends the query", '}'),
        ("rule 6: `#` ends the query", '#'),
        ("rule 6: `,` ends the query", ','),
        ("rule 6: `;` ends the query", ';'),
    ] {
        cases.push(case(label, format!("https://hentaipaw.com/tags/100003?keyword=cat{mark}dog"), TAG_CAT));
    }

    for (label, input, expected) in &cases {
        assert_boundary_case(label, input, *expected).await;
    }
}

#[tokio::test]
async fn listing_paths_need_a_non_empty_identifier_segment() {
    let harness = EngineHarness::start().await;

    let base = site_base(&harness.site);
    let before = harness.engine.snapshot();
    for name in [
        "artists",
        "tags",
        "parodies",
        "groups",
        "characters",
        "categories",
    ] {
        for suffix in ["", "/"] {
            let path = format!("/{name}{suffix}");
            let input = format!("{base}{path}");
            let result = submit_text_or_panic(&harness.engine, &path, &input).await;
            assert!(
                result.added.is_empty() && result.duplicates.is_empty(),
                "{path}"
            );
            assert!(
                result.listings.is_empty(),
                "{path}: bare index is not a Listing: {:?}",
                result.listings
            );
            assert_eq!(result.snapshot, before, "{path}: no snapshot is published");
        }
    }

    let with_identifier = submit_text_or_panic(
        &harness.engine,
        "identifier",
        &format!("{base}/tags/identifier"),
    )
    .await;
    assert_eq!(
        with_identifier.listings,
        vec![Listing {
            kind: ListingKind::Tag,
            url: harness.site.url("/tags/identifier")
        }]
    );
    harness.engine.shutdown().await;
}

fn next_random(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

/// Fixed fragment pool shared by both properties: Korean, emoji, quotes,
/// brackets, `&`, HTML entities, backslashes, commas, other URLs, partial
/// schemes and look-alike origins. No fragment spells the production origin.
#[rustfmt::skip]
const GENERATED_FRAGMENTS: &[&str] = &[
    "한글", "봤어?", "입니다", "추천", "를", "키워드", "검색", "・",
    "😀", "🎉", "👉", "\"", "'", "“", "”", "‘", "’", "`", "“검색”",
    "(", ")", "[", "]", "{", "}", "<", ">", "[검색](",
    "&", "&&", "&amp;", "&AMP;", "&lt;", "&gt;", "&quot;", "&#39;", "&#x22;", "&nbsp;",
    "\\", "\\u0026", ",", ", ", " ", "\n", "\t", "\u{3000}",
    "?", "??", "#", ":", ";", ".", "...", "!", "~", "~~", "*", "**", "_", "__", "=", "%", "+", "@", "/", "//", "/?",
    "https://example.org/?next=", "https://evil.test/a?b=1&c=2", "http://example.org/x",
    "https://web.archive.org/web/2024/", "https:/", "http:/", "https:", "http:", "htt", "http", "https",
    "/articles/7", "/viewer?articleId=7", "/tags/100003", "/articles/search?keyword=cat", "/?page=2",
    "articleId=7", "page=2", "type=popular",
    "https://hentaipaw.com.evil.test/articles/7", "https://evil-hentaipaw.com/articles/8",
    "https://hentaipaw.com@evil.test/articles/9", "https://user@hentaipaw.com/articles/10",
    "http://hentaipaw.com/articles/11", "https://hentaipaw.com:8443/articles/12",
    "https://hentaipaw.com.evil.test/?next=", "https://hentaipaw.com:8443/tags/100003",
    "https://hentaipaw.com./articles/13", "https://HENTAIPAW.COM.evil.test/articles/14",
    "http://hentaipaw.com/?page=2", "https://user@hentaipaw.com/viewer?articleId=7",
];

fn random_fragments(state: &mut u64, max_count: usize) -> String {
    let count = (next_random(state) as usize) % (max_count + 1);
    let mut text = String::new();
    for _ in 0..count {
        let index = (next_random(state) as usize) % GENERATED_FRAGMENTS.len();
        text.push_str(GENERATED_FRAGMENTS[index]);
    }
    text
}

fn starts_with_scheme(text: &str) -> bool {
    let bytes = text.as_bytes();
    (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
        || (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
}

/// Contract exception for the "Nothing lost" property: S starts with an ASCII
/// letter or digit, or with `/` and then an ASCII letter or digit, that does
/// not begin a new `http(s)://`.
fn article_42_is_lost_after(suffix: &str) -> bool {
    if starts_with_scheme(suffix) {
        return false;
    }

    let rest = suffix.strip_prefix('/').unwrap_or(suffix);
    if suffix.starts_with('/') && starts_with_scheme(rest) {
        return false;
    }
    matches!(rest.chars().next(), Some(c) if c.is_ascii_alphanumeric())
}

#[rustfmt::skip]
const REQUIRED_COVERAGE: &[&str] = &[
    "한글", "😀", "\"", "'", "(", "[", "{", "<", "&", "&amp;", "&lt;", "&#39;", "&#x22;",
    "\\", "\\u0026", ",", "https://example.org/", "https://web.archive.org/", "https:/", "htt",
    "hentaipaw.com.evil.test", "user@hentaipaw.com",
];

fn assert_generated_coverage(corpus: &str) {
    for marker in REQUIRED_COVERAGE {
        assert!(
            corpus.contains(marker),
            "generated text never included {marker:?}"
        );
    }
}

/// The production origin followed by `/` or `?`, used to check the
/// "Nothing invented" premise on generated text.
fn has_site_origin_url(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(at) = rest.find("https://") {
        rest = &rest[at + "https://".len()..];
        if let Some(after) = rest.strip_prefix("hentaipaw.com") {
            let after = after.strip_prefix(":443").unwrap_or(after);
            if after.starts_with('/') || after.starts_with('?') {
                return true;
            }
        }
    }
    false
}

/// Property: for any text P and S, `P + https://hentaipaw.com/articles/42 + S`
/// yields Article 42, unless S starts with an ASCII letter or digit, or with
/// `/` and then an ASCII letter or digit, that does not begin a new
/// `http(s)://`. Generated text uses a fixed seed and covers Korean, emoji,
/// quotes, brackets, `&`, entities, backslashes, commas, other URLs and
/// partial schemes.
#[tokio::test]
async fn nothing_lost_property_with_fixed_seed() {
    let harness = production_harness().await;
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut corpus = String::new();
    let (mut kept, mut lost) = (0usize, 0usize);
    for iteration in 0..512 {
        let prefix = random_fragments(&mut state, 4);
        let suffix = random_fragments(&mut state, 5);
        let input = format!("{prefix}https://hentaipaw.com/articles/42{suffix}");
        corpus.push_str(&input);
        corpus.push('\n');
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| {
                panic!("iteration {iteration}: submit_text failed: {error:?}; input {input:?}")
            });
        let count = result
            .added
            .iter()
            .filter(|added| added.article_id == 42)
            .count();
        if article_42_is_lost_after(&suffix) {
            lost += 1;
            assert_eq!(
                count, 0,
                "iteration {iteration}: extracted 42 from {input:?}"
            );
        } else {
            kept += 1;
            assert_eq!(count, 1, "iteration {iteration}: lost 42 from {input:?}");
        }
        assert!(
            result.listings.is_empty(),
            "iteration {iteration}: listings from {input:?}"
        );
        assert!(
            result.duplicates.is_empty(),
            "iteration {iteration}: duplicates from {input:?}"
        );
        for added in &result.added {
            let job = wait_for_terminal(&harness.engine, &added.job_id).await;
            assert_eq!(job.status, JobStatus::Failed, "iteration {iteration}");
        }
    }

    assert!(kept > 0 && lost > 0, "kept {kept}, lost {lost}");
    assert_eq!(harness.engine.snapshot().jobs.len(), kept);
    assert_generated_coverage(&corpus);
    harness.engine.shutdown().await;
}

/// Property: text without the exact site origin followed by `/` or `?` yields
/// nothing. Generated text uses a fixed seed and covers Korean, emoji, quotes,
/// brackets, `&`, entities, backslashes, commas, other URLs and partial
/// schemes.
#[tokio::test]
async fn nothing_invented_property_with_fixed_seed() {
    let harness = production_harness().await;
    let mut state = 0xD1B5_4A32_D192_ED03u64;
    let mut corpus = String::new();
    for iteration in 0..512 {
        let input = random_fragments(&mut state, 8);
        corpus.push_str(&input);
        corpus.push('\n');
        assert!(
            !has_site_origin_url(&input),
            "iteration {iteration}: site origin in {input:?}"
        );
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| {
                panic!("iteration {iteration}: submit_text failed: {error:?}; input {input:?}")
            });
        assert!(
            result.added.is_empty(),
            "iteration {iteration}: invented Article from {input:?}: {:?}",
            result.added
        );
        assert!(
            result.listings.is_empty(),
            "iteration {iteration}: invented Listing from {input:?}: {:?}",
            result.listings
        );
        assert!(
            result.duplicates.is_empty(),
            "iteration {iteration}: duplicates from {input:?}"
        );
        assert!(
            result.snapshot.jobs.is_empty(),
            "iteration {iteration}: job from {input:?}"
        );
    }

    assert_generated_coverage(&corpus);
    assert!(harness.engine.snapshot().jobs.is_empty());
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn accepts_an_article_on_the_exact_production_origin_without_live_access() {
    let harness = production_harness().await;
    let result = harness
        .engine
        .submit_text("see HTTPS://HENTAIPAW.COM:443/articles/9000001이거")
        .await
        .expect("text is always accepted");
    assert_eq!(result.added.len(), 1);
    assert_eq!(result.added[0].article_id, 9000001);
    let job = wait_for_terminal(&harness.engine, &result.added[0].job_id).await;
    assert_eq!(job.status, JobStatus::Failed);
    let error = job
        .error
        .expect("loopback-only transport refuses the production host");
    assert_eq!(error.code, ErrorCode::UnexpectedContent);
    let lower = error.message.to_lowercase();
    assert!(
        lower.contains("loopback"),
        "the refusal must come from the loopback-only transport, not the live site: {}",
        error.message
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn normalizes_production_listing_urls_without_touching_the_network() {
    let harness = production_harness().await;
    let result = harness
        .engine
        .submit_text(
            "https://HENTAIPAW.COM:443/tags/100003?keyword=full+color&amp;type=popular \
             https://hentaipaw.com/tags/100003?keyword=full+color&type=popular \
             https://hentaipaw.com?page=3&type=popular \
             https://hentaipaw.com/articles/rank?type=popular",
        )
        .await
        .expect("text is always accepted");
    assert!(result.added.is_empty());
    assert!(result.duplicates.is_empty());
    assert_eq!(
        result
            .listings
            .iter()
            .map(|listing| listing.kind)
            .collect::<Vec<_>>(),
        vec![ListingKind::Tag, ListingKind::Home, ListingKind::Rank]
    );
    assert_eq!(
        result
            .listings
            .iter()
            .map(|listing| listing.url.as_str())
            .collect::<Vec<_>>(),
        vec![
            "https://hentaipaw.com/tags/100003?keyword=full+color&type=popular",
            "https://hentaipaw.com/?page=3&type=popular",
            "https://hentaipaw.com/articles/rank?type=popular",
        ],
        "host/scheme case and the default HTTPS port normalize; query order and duplicate URLs do not"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn hostile_inputs_stay_linear_time() {
    use std::time::{Duration, Instant};
    use ListingKind::{Home, Rank, Search, Tag};

    enum Expectation {
        Nothing,
        Listing(ListingKind, &'static str),
        LongListing(ListingKind, usize),
    }

    let harness = EngineHarness::start().await;
    let base = site_base(&harness.site);

    let questions = format!("{base}/?{}", "?".repeat(100_000));
    let ampersands = format!("{base}/?page=1{}", "&".repeat(100_000));
    let parentheses = format!("{base}/tags/1?keyword={}", "(".repeat(100_000));
    let schemes = "https://".repeat(100_000);
    let entities = format!("{base}/tags/1?keyword=cat{}", "&amp;".repeat(100_000));
    let origins = base.repeat(50_000);
    let long_query = format!("{base}/tags/1?keyword={}&type=popular", "a".repeat(200_000));
    let trailing = format!(
        "{base}/articles/search?keyword=cat{}",
        ".:?&'".repeat(100_000)
    );
    let emphasis = format!(
        "_~*{base}/articles/search?keyword=cat{}",
        "_~*".repeat(100_000)
    );
    let marks_before = format!("{}_", "*".repeat(1_000_000));
    let mark_multiply = format!(
        "{marks_before}{base}/articles/rank{}",
        "_".repeat(1_000_000)
    );

    let cases = [
        ("questions", questions, 20, Expectation::Nothing),
        (
            "ampersands",
            ampersands,
            20,
            Expectation::Listing(Home, "/?page=1"),
        ),
        (
            "parentheses",
            parentheses,
            20,
            Expectation::LongListing(Tag, 100_000),
        ),
        ("schemes", schemes, 20, Expectation::Nothing),
        (
            "entities",
            entities,
            20,
            Expectation::Listing(Tag, "/tags/1?keyword=cat"),
        ),
        ("origins", origins, 20, Expectation::Nothing),
        (
            "long_query",
            long_query,
            20,
            Expectation::LongListing(Tag, 200_000),
        ),
        (
            "trailing",
            trailing,
            20,
            Expectation::Listing(Search, "/articles/search?keyword=cat"),
        ),
        (
            "emphasis",
            emphasis,
            20,
            Expectation::Listing(Search, "/articles/search?keyword=cat"),
        ),
        (
            "mark_multiply",
            mark_multiply,
            30,
            Expectation::Listing(Rank, "/articles/rank"),
        ),
    ];

    for (name, input, limit_seconds, expectation) in cases {
        let started = Instant::now();
        let result = submit_text_or_panic(&harness.engine, name, &input).await;
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(limit_seconds),
            "{name}: hostile input must scan linearly; limit {limit_seconds}s, took {elapsed:?}"
        );
        assert!(
            result.added.is_empty(),
            "{name}: unexpected added {:?}",
            result.added
        );
        assert!(
            result.duplicates.is_empty(),
            "{name}: unexpected duplicates {:?}",
            result.duplicates
        );
        match expectation {
            Expectation::Nothing => assert!(
                result.listings.is_empty(),
                "{name}: unexpected listings {:?}",
                result.listings
            ),
            Expectation::Listing(kind, path) => assert_eq!(
                result.listings,
                vec![Listing {
                    kind,
                    url: harness.site.url(path),
                }],
                "{name}"
            ),
            Expectation::LongListing(kind, min_len) => {
                assert_eq!(result.listings.len(), 1, "{name}");
                assert_eq!(result.listings[0].kind, kind, "{name}");
                assert!(
                    result.listings[0].url.len() >= min_len,
                    "{name}: URL length {} is below {min_len}",
                    result.listings[0].url.len()
                );
            }
        }
    }
    harness.engine.shutdown().await;
}
