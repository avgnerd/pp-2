use std::sync::Arc;

use crate::support::{
    wait_for_terminal, EngineHarness, TestArticle, TestClearanceProvider, TestResponse, TestSite,
    VALID_WEBP,
};
use hentaipaw_engine::{
    ClearanceOutcome, DownloaderEngine, DuplicateArticle, DuplicateReason, EngineConfig, ErrorCode,
    JobStatus, Listing, ListingKind, ReqwestSiteTransport, Url,
};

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

struct MessyArticleCase {
    label: &'static str,
    template: &'static str,
    expected_offsets: &'static [u64],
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

async fn wait_for_all_added(harness: &EngineHarness, result: &hentaipaw_engine::SubmissionResult) {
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

#[tokio::test]
async fn extracts_article_urls_from_messy_text() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let cases = [
        MessyArticleCase {
            label: "Korean text directly after the URL",
            template: "이거 봐 {base}/articles/{a}이거 진짜 좋다",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "Korean text directly before and after the URL",
            template: "바로{base}/articles/{a}입니다",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "Korean punctuation and a particle around a URL",
            template: "링크:{base}/articles/{a}。다음",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "full-width brackets",
            template: "「{base}/articles/{a}」",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "curly double quotes",
            template: "“{base}/articles/{a}”",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "curly single quotes",
            template: "‘{base}/articles/{a}’",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "angle brackets",
            template: "<{base}/articles/{a}>",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "parentheses",
            template: "({base}/articles/{a})",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "square brackets",
            template: "[{base}/articles/{a}]",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "straight double quotes",
            template: "\"{base}/articles/{a}\"",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "straight single quotes",
            template: "'{base}/articles/{a}'",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "parentheses followed directly by Korean",
            template: "({base}/articles/{a})입니다",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "sentence punctuation after several URLs",
            template: "See {base}/articles/{a}. Then {base}/articles/{b}! Or {base}/articles/{c}?",
            expected_offsets: &[1, 2, 3],
        },
        MessyArticleCase {
            label: "colon, comma and semicolon after URLs",
            template: "first: {base}/articles/{a}, second; {base}/articles/{b}:",
            expected_offsets: &[1, 2],
        },
        MessyArticleCase {
            label: "trailing ellipsis",
            template: "look {base}/articles/{a}...",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "Markdown inline link",
            template: "[Article]({base}/articles/{a})",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "Markdown inline link with a title",
            template: "[Article]({base}/articles/{a} \"title\")",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "Markdown link inside prose and parentheses",
            template: "(see [article]({base}/articles/{a})!)",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "Markdown bold URL",
            template: "**{base}/articles/{a}**",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "backticked URL",
            template: "`{base}/articles/{a}`",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "HTML anchor snippet",
            template: "<a href=\"{base}/articles/{a}\">link</a>",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "several URLs on one line",
            template: "{base}/articles/{a} {base}/articles/{b} {base}/articles/{c}",
            expected_offsets: &[1, 2, 3],
        },
        MessyArticleCase {
            label: "several URLs separated by comma and space",
            template: "{base}/articles/{a}, {base}/articles/{b}",
            expected_offsets: &[1, 2],
        },
        MessyArticleCase {
            label: "several URLs separated by a comma without spaces",
            template: "{base}/articles/{a},{base}/articles/{b}",
            expected_offsets: &[1, 2],
        },
        MessyArticleCase {
            label: "several URLs separated by a semicolon without spaces",
            template: "{base}/articles/{a};{base}/articles/{b}",
            expected_offsets: &[1, 2],
        },
        MessyArticleCase {
            label: "adjacent parenthesized URLs",
            template: "({base}/articles/{a})({base}/articles/{b})",
            expected_offsets: &[1, 2],
        },
        MessyArticleCase {
            label: "Markdown links on one line",
            template: "[a]({base}/articles/{a}) [b]({base}/articles/{b})",
            expected_offsets: &[1, 2],
        },
        MessyArticleCase {
            label: "URLs separated by Korean text without spaces",
            template: "{base}/articles/{a}이거랑{base}/articles/{b} 둘 다",
            expected_offsets: &[1, 2],
        },
        MessyArticleCase {
            label: "CRLF line endings",
            template: "first {base}/articles/{a}\r\nsecond {base}/articles/{b}\r\n",
            expected_offsets: &[1, 2],
        },
        MessyArticleCase {
            label: "HTML-escaped ampersand in an Article query",
            template: "{base}/articles/{a}?from=chat&amp;ref=1",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "balanced parentheses in a query inside prose",
            template: "(see {base}/articles/{a}?note=(keep))",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "URL after a Korean label without a space",
            template: "작품:{base}/articles/{a}",
            expected_offsets: &[1],
        },
        MessyArticleCase {
            label: "angle-bracketed URL followed by a sentence",
            template: "<{base}/articles/{a}>.",
            expected_offsets: &[1],
        },
    ];

    for (index, case) in cases.iter().enumerate() {
        let first_id = 9_400_000 + index as u64 * 10 + 1;
        let input = render_case(case.template, &harness.site, first_id);
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| panic!("{}: submit_text failed: {error:?}", case.label));
        let expected_ids = case
            .expected_offsets
            .iter()
            .map(|offset| first_id + offset - 1)
            .collect::<Vec<_>>();
        let added_ids = result
            .added
            .iter()
            .map(|added| added.article_id)
            .collect::<Vec<_>>();
        assert_eq!(
            added_ids, expected_ids,
            "{}: input was {input:?}",
            case.label
        );
        assert!(
            result.duplicates.is_empty(),
            "{}: unexpected duplicates {:?} for {input:?}",
            case.label,
            result.duplicates
        );
        assert!(
            result.listings.is_empty(),
            "{}: unexpected listings {:?} for {input:?}",
            case.label,
            result.listings
        );
        wait_for_all_added(&harness, &result).await;
    }
}

#[tokio::test]
async fn treats_article_and_viewer_url_forms_as_the_same_article() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let cases = [
        ("viewer with page", "{base}/viewer?articleId={a}&page=1"),
        (
            "viewer with page before articleId",
            "{base}/viewer?page=2&articleId={a}",
        ),
        ("viewer without page", "{base}/viewer?articleId={a}"),
        (
            "viewer with a trailing slash",
            "{base}/viewer/?articleId={a}&page=3",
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
        ("Article with a trailing slash", "{base}/articles/{a}/"),
        ("Article with a query", "{base}/articles/{a}?from=share"),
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
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| panic!("{label}: submit_text failed: {error:?}"));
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
}

#[tokio::test]
async fn classifies_listing_urls_with_kind_and_preserves_query_parameters() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let before = harness.engine.snapshot();
    let cases = [
        (
            "artist path",
            "{base}/artists/100001",
            ListingKind::Artist,
            "/artists/100001",
        ),
        (
            "artist with query parameters",
            "{base}/artists/100001?page=2&sort=name",
            ListingKind::Artist,
            "/artists/100001?page=2&sort=name",
        ),
        (
            "tag path",
            "{base}/tags/100003",
            ListingKind::Tag,
            "/tags/100003",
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
            "rank",
            "{base}/articles/rank",
            ListingKind::Rank,
            "/articles/rank",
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
            "home with page before filters",
            "{base}/?page=3&sort=asc",
            ListingKind::Home,
            "/?page=3&sort=asc",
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
        (
            "listing URL in Korean prose and brackets",
            "「{base}/tags/100003?page=2&type=popular」",
            ListingKind::Tag,
            "/tags/100003?page=2&type=popular",
        ),
        (
            "listing URL in a Markdown link",
            "[tags]({base}/tags/100003?page=2&type=popular)",
            ListingKind::Tag,
            "/tags/100003?page=2&type=popular",
        ),
        (
            "listing URL with a fragment",
            "{base}/tags/100003?page=2#top",
            ListingKind::Tag,
            "/tags/100003?page=2",
        ),
    ];

    for (index, (label, template, kind, expected_path)) in cases.iter().enumerate() {
        let input = render_case(template, &harness.site, 9_700_000 + index as u64);
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| panic!("{label}: submit_text failed: {error:?}"));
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
}

#[tokio::test]
async fn deduplicates_listings_by_normalized_url_in_order_of_appearance() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let base = harness
        .site
        .base_url()
        .as_str()
        .trim_end_matches('/')
        .to_string();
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
}

#[tokio::test]
async fn reports_listings_together_with_added_articles() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let article_id = 9_300_003u64;
    let base = harness
        .site
        .base_url()
        .as_str()
        .trim_end_matches('/')
        .to_string();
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
}

#[tokio::test]
async fn deduplicates_equivalent_articles_in_one_submission_with_one_snapshot() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let base = harness
        .site
        .base_url()
        .as_str()
        .trim_end_matches('/')
        .to_string();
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
}

#[tokio::test]
async fn reports_already_active_once_and_still_adds_a_new_article() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let base = harness
        .site
        .base_url()
        .as_str()
        .trim_end_matches('/')
        .to_string();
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
}

#[tokio::test]
async fn rejects_resubmitting_an_article_while_its_job_is_downloading() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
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
}

#[tokio::test]
async fn completed_and_failed_jobs_do_not_block_a_new_submission() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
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
    assert_eq!(second.added.len(), 1);
    assert_eq!(second.added[0].article_id, completed_id);
    assert_ne!(second.added[0].job_id, first.added[0].job_id);
    assert!(second.duplicates.is_empty());
    let second_job = wait_for_terminal(&harness.engine, &second.added[0].job_id).await;
    assert_eq!(
        second_job.status,
        JobStatus::Completed,
        "error: {:?}",
        second_job.error
    );
    assert_eq!(
        harness
            .engine
            .snapshot()
            .jobs
            .iter()
            .filter(|job| job.article_id == completed_id)
            .count(),
        2,
        "a completed job does not block a new Download Job for the same Article"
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
}

#[tokio::test]
async fn ignores_look_alike_origins_and_embedded_site_urls() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let cases = [
        (
            "site host only in the userinfo",
            "http://{authority}@evil.test/articles/{a}",
        ),
        (
            "site URL inside another site's query",
            "https://evil.test/?next={base}/articles/{a}",
        ),
        (
            "schemeless outer query containing a site URL",
            "evil.test/?next={base}/articles/{a}",
        ),
        (
            "site URL inside another site's path",
            "https://evil.test/{base}/articles/{a}",
        ),
        (
            "site URL inside another site's HTML-escaped query",
            "https://evil.test/?a=1&amp;next={base}/articles/{a}",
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
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| panic!("{label}: submit_text failed: {error:?}"));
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
}

struct ProductionHarness {
    engine: DownloaderEngine,
    _downloads: tempfile::TempDir,
    _clearance: Arc<TestClearanceProvider>,
}

/// Production origin configured, with the loopback-only transport so an
/// accidental extraction can never reach the live site.
fn production_harness() -> ProductionHarness {
    let downloads = tempfile::tempdir().expect("temporary download root");
    let config = EngineConfig::new(
        Url::parse("https://hentaipaw.com/").expect("production origin"),
        downloads.path().join("downloads"),
    )
    .expect("valid production engine config");
    let transport =
        Arc::new(ReqwestSiteTransport::loopback_only().expect("build loopback-only transport"));
    let clearance = TestClearanceProvider::new(ClearanceOutcome::Unavailable);
    let engine = DownloaderEngine::new(config, transport, clearance.clone());
    ProductionHarness {
        engine,
        _downloads: downloads,
        _clearance: clearance,
    }
}

#[tokio::test]
async fn ignores_look_alikes_of_the_production_origin() {
    let harness = production_harness();
    let input = [
        "https://hentaipaw.com.evil.test/articles/1",
        "https://evil-hentaipaw.com/articles/2",
        "https://hentaipaw.com@evil.test/articles/3",
        "https://evil.test/?next=https://hentaipaw.com/articles/4",
        "evil.test/?next=https://hentaipaw.com/articles/5",
        "https://evil.test/https://hentaipaw.com/articles/6",
        "http://hentaipaw.com/articles/7",
        "https://hentaipaw.com:8443/articles/8",
        "https://hentaipaw.com/articles/9/extra",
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
}

#[derive(Clone, Copy)]
enum BoundaryExpectation {
    Articles(&'static [u64]),
    Listing {
        kind: ListingKind,
        path: &'static str,
        query: &'static [(&'static str, &'static str)],
    },
    Nothing,
}

#[tokio::test]
async fn applies_the_reviewed_url_boundary_rules() {
    use BoundaryExpectation::{Articles, Listing, Nothing};

    let cases = [
        (
            "non-ASCII keyword keeps the whole Listing",
            "https://hentaipaw.com/articles/search?keyword=한글&type=popular",
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("keyword", "한글"), ("type", "popular")],
            },
        ),
        (
            "apostrophe inside an unquoted query value",
            "https://hentaipaw.com/articles/search?keyword=rock'n'roll&type=popular",
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("keyword", "rock'n'roll"), ("type", "popular")],
            },
        ),
        (
            "non-ASCII keyword before articleId",
            "https://hentaipaw.com/viewer?keyword=한글&articleId=42",
            Articles(&[42]),
        ),
        (
            "comma before a scheme ends a foreign candidate",
            "https://hentaipaw.com.evil.test/articles/4,https://hentaipaw.com/articles/42",
            Articles(&[42]),
        ),
        (
            "apostrophe-quoted URL inside a foreign query",
            "https://evil.test/?next='https://hentaipaw.com/articles/42'",
            Nothing,
        ),
        (
            "non-ASCII prefix keeps an embedded URL inside a foreign query",
            "https://evil.test/?next=한글https://hentaipaw.com/articles/42",
            Nothing,
        ),
        (
            "parenthesis ends a path",
            "https://hentaipaw.com/articles/42(추천)",
            Articles(&[42]),
        ),
        (
            "square bracket ends a path",
            "https://hentaipaw.com/articles/42[추천]",
            Articles(&[42]),
        ),
        (
            "matched underscore emphasis",
            "__https://hentaipaw.com/articles/42__",
            Articles(&[42]),
        ),
        (
            "HTML-escaped angle brackets",
            "&lt;https://hentaipaw.com/articles/42&gt;",
            Articles(&[42]),
        ),
        (
            "numeric HTML ampersand entity in the query",
            "https://hentaipaw.com/viewer?page=3&#038;articleId=42",
            Articles(&[42]),
        ),
        (
            "credentials are ignored",
            "https://user:pass@hentaipaw.com/tags/123",
            Nothing,
        ),
        (
            "bare artists index is not a Listing",
            "https://hentaipaw.com/artists",
            Nothing,
        ),
        (
            "non-ASCII ends an articleId value",
            "https://hentaipaw.com/viewer?articleId=42를",
            Articles(&[42]),
        ),
        (
            "non-ASCII ends a page value",
            "https://hentaipaw.com/?page=2를",
            Listing {
                kind: ListingKind::Home,
                path: "/",
                query: &[("page", "2")],
            },
        ),
        (
            "non-ASCII ends a type value and the URL",
            "https://hentaipaw.com/articles/search?type=popular를&keyword=한글",
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("type", "popular")],
            },
        ),
        (
            "apostrophe ends a path",
            "https://hentaipaw.com/articles/42'추천",
            Articles(&[42]),
        ),
        (
            "URL opened by an apostrophe ends at its closing quote",
            "'https://hentaipaw.com/viewer?articleId=42&page=1'",
            Articles(&[42]),
        ),
        (
            "double quote directly after equals does not end a foreign query",
            "https://evil.test/?next=\"https://hentaipaw.com/articles/42\"",
            Nothing,
        ),
        (
            "tilde emphasis",
            "~~https://hentaipaw.com/articles/42~~",
            Articles(&[42]),
        ),
        (
            "underscore emphasis",
            "_https://hentaipaw.com/articles/42_",
            Articles(&[42]),
        ),
        (
            "trailing underscore stays without an opener",
            "https://hentaipaw.com/tags/foo_",
            Listing {
                kind: ListingKind::Tag,
                path: "/tags/foo_",
                query: &[],
            },
        ),
        (
            "trailing tilde stays without an opener",
            "https://hentaipaw.com/tags/foo~",
            Listing {
                kind: ListingKind::Tag,
                path: "/tags/foo~",
                query: &[],
            },
        ),
        (
            "apostrophe belongs to a tag query value",
            "https://hentaipaw.com/tags/123?keyword=rock'n'roll&type=popular",
            Listing {
                kind: ListingKind::Tag,
                path: "/tags/123",
                query: &[("keyword", "rock'n'roll"), ("type", "popular")],
            },
        ),
        (
            "semicolon before a scheme ends a foreign candidate",
            "https://hentaipaw.com.evil.test/articles/4;https://hentaipaw.com/articles/42",
            Articles(&[42]),
        ),
        (
            "HTML quote entity ends the URL",
            "&quot;https://hentaipaw.com/articles/42&quot;",
            Articles(&[42]),
        ),
        (
            "schemeless foreign query with a non-ASCII prefix",
            "evil.test/?next=한글https://hentaipaw.com/articles/42",
            Nothing,
        ),
        (
            "HTML-escaped separator before articleId with a Korean suffix",
            "https://hentaipaw.com/viewer?x=1&amp;articleId=42를",
            Articles(&[42]),
        ),
        (
            "brace ends a path",
            "https://hentaipaw.com/articles/42{추천}",
            Articles(&[42]),
        ),
        (
            "double-quoted site URL",
            "\"https://hentaipaw.com/articles/42\"",
            Articles(&[42]),
        ),
    ];

    for (label, input, expected) in cases {
        let harness = production_harness();
        let result = harness
            .engine
            .submit_text(input)
            .await
            .unwrap_or_else(|error| panic!("{label}: submit_text failed: {error:?}"));
        assert!(
            result.duplicates.is_empty(),
            "{label}: unexpected duplicates {:?}",
            result.duplicates
        );
        match expected {
            Articles(expected_ids) => {
                assert!(
                    result.listings.is_empty(),
                    "{label}: unexpected listings {:?}",
                    result.listings
                );
                assert_eq!(
                    result
                        .added
                        .iter()
                        .map(|added| added.article_id)
                        .collect::<Vec<_>>(),
                    expected_ids,
                    "{label}: input {input:?}"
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
            Listing { kind, path, query } => {
                assert!(
                    result.added.is_empty(),
                    "{label}: unexpected added {:?}",
                    result.added
                );
                assert!(
                    result.snapshot.jobs.is_empty(),
                    "{label}: a Listing must not create a job"
                );
                assert_eq!(
                    result.listings.len(),
                    1,
                    "{label}: listings {:?} for {input:?}",
                    result.listings
                );
                let listing = &result.listings[0];
                assert_eq!(listing.kind, kind, "{label}: input {input:?}");
                let url = Url::parse(&listing.url)
                    .unwrap_or_else(|error| panic!("{label}: non-absolute listing URL: {error}"));
                assert_eq!(
                    url.origin(),
                    Url::parse("https://hentaipaw.com/")
                        .expect("production origin")
                        .origin(),
                    "{label}: listing URL {:?}",
                    listing.url
                );
                assert_eq!(
                    url.path(),
                    path,
                    "{label}: listing URL {:?} for {input:?}",
                    listing.url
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
                    "{label}: listing URL {:?} for {input:?}",
                    listing.url
                );
            }
            Nothing => {
                assert!(
                    result.added.is_empty(),
                    "{label}: unexpected added {:?} for {input:?}",
                    result.added
                );
                assert!(
                    result.listings.is_empty(),
                    "{label}: unexpected listings {:?} for {input:?}",
                    result.listings
                );
                assert!(
                    result.snapshot.jobs.is_empty(),
                    "{label}: unexpected jobs for {input:?}"
                );
            }
        }
    }
}

#[tokio::test]
async fn applies_extent_and_content_rules() {
    use BoundaryExpectation::{Articles, Listing, Nothing};

    let a = "https://hentaipaw.com/articles/42";
    let b = "https://hentaipaw.com/articles/43";
    let cases: Vec<(&str, String, BoundaryExpectation)> = vec![
        (
            "Korean path in a foreign query keeps the embedded Article inside the query",
            format!("https://evil.test/검색?next={a}"),
            Nothing,
        ),
        (
            "balanced path brackets before a foreign query keep the embedded Article inside",
            format!("[링크](https://evil.test/a(b)?next={a})"),
            Nothing,
        ),
        (
            "comma before a scheme ends a Korean foreign query",
            format!("https://evil.test/검색?next={a},{b}"),
            Articles(&[43]),
        ),
        (
            "HTML &quot; quoted value inside a foreign query consumes the embedded Article",
            format!("<a href=\"https://evil.test/?next=&quot;{a}&quot;\">"),
            Nothing,
        ),
        (
            "numeric &#34; quoted value inside a foreign query consumes the embedded Article",
            format!("<a href=\"https://evil.test/?next=&#34;{a}&#34;\">"),
            Nothing,
        ),
        (
            "hex numeric quote entities behave like &quot;",
            format!("<a href=\"https://evil.test/?next=&#x22;{a}&#x22;\">"),
            Nothing,
        ),
        (
            "on-site quoted next value consumes the embedded Article after articleId",
            format!("https://hentaipaw.com/viewer?articleId=42&next=&quot;{b}&quot;"),
            Articles(&[42]),
        ),
        (
            "whole articleIds key keeps Korean and reaches the conflicting second articleId",
            "https://hentaipaw.com/viewer?keyword=한글&articleId=42&articleIds=작품&articleId=43"
                .to_string(),
            Nothing,
        ),
        (
            "whole articleIdX key keeps Korean but the real articleId still parses",
            "https://hentaipaw.com/viewer?articleIdX=한글&articleId=42".to_string(),
            Articles(&[42]),
        ),
        (
            "on-site non-ASCII exception cuts a quoted page value before a later articleId",
            "https://hentaipaw.com/viewer?page=\"2를\"&articleId=42".to_string(),
            Nothing,
        ),
        (
            "schemeless foreign query consumes a quoted Article",
            format!("evil.test/?next='{a}'"),
            Nothing,
        ),
        (
            "schemeless foreign query consumes an Article after next=",
            format!("evil.test/?next={a}"),
            Nothing,
        ),
        (
            "schemeless foreign query consumes a parenthesized Article",
            format!("evil.test/?next=({a})"),
            Nothing,
        ),
        (
            "schemeless foreign query consumes an Article after Korean prose",
            format!("evil.test/?next=한글{a}"),
            Nothing,
        ),
        (
            "Korean prose question before emoji and two Articles is not a query",
            format!("영희:이거봤어?👉{a},{b}"),
            Articles(&[42, 43]),
        ),
        (
            "Korean prose question before bold Article is not a query",
            format!("민수:봤어?**{a}**"),
            Articles(&[42]),
        ),
        (
            "Korean prose question before Article is not a query",
            format!("대박...봤어?{a}"),
            Articles(&[42]),
        ),
        (
            "ellipsis in an otherwise URL-like question is not enough to open a query",
            format!("wow...really?{a}"),
            Articles(&[42]),
        ),
        (
            "ellipsis before a question with an equals sign is still not enough",
            format!("wow...really?x={a}"),
            Articles(&[42]),
        ),
        (
            "a colon without a slash or qualifying dot is not a schemeless query prefix",
            format!("foo:bar?{a}"),
            Articles(&[42]),
        ),
        (
            "Korean question after Article ends it before the next scheme",
            format!("{a}봤어?{b}"),
            Articles(&[42, 43]),
        ),
        (
            "a non-opening question ends the Article before an emphasized next scheme",
            format!("{a}봤어?**{b}**"),
            Articles(&[42, 43]),
        ),
        (
            "a question after a legal URL opens at once and consumes the next scheme",
            format!("{a}?{b}"),
            Articles(&[42]),
        ),
        (
            "prose before a question needs an equals sign to open the query",
            format!("{a}(추천)?next={b}"),
            Articles(&[42]),
        ),
        (
            "prose before a question without an equals sign leaves the next scheme separate",
            format!("{a}(추천)?{b}"),
            Articles(&[42, 43]),
        ),
        (
            "balanced Korean bracket text ends before the next scheme",
            format!("{a}(추천){b}"),
            Articles(&[42, 43]),
        ),
        (
            "foreign path through Korean ends before the following Article scheme",
            format!("https://example.com/a보고{a}"),
            Articles(&[42]),
        ),
        (
            "new scheme after Korean in the authority-like prefix ends the foreign URL",
            format!("https://example.com보고{a}"),
            Articles(&[42]),
        ),
        (
            "new scheme after a comma with no path slash starts a fresh site URL",
            format!("https://evil.test,{a}"),
            Articles(&[42]),
        ),
        (
            "new scheme after a quote starts a fresh site URL",
            format!("https://evil.test\"{a}"),
            Articles(&[42]),
        ),
        (
            "JSON sibling after a closed foreign query still yields the Article",
            format!("{{\"a\":\"https://evil.test/?q=1\",\"b\":\"{a}\"}}"),
            Articles(&[42]),
        ),
        (
            "JSON sibling after a quoted empty foreign query still yields the Article",
            format!("{{\"a\":\"https://evil.test/?q=\",\"b\":\"{a}\"}}"),
            Articles(&[42]),
        ),
        (
            "Article scheme embedded in an archive path is consumed by that path",
            format!("https://web.archive.org/web/{a}"),
            Nothing,
        ),
        (
            "Listing query keeps articleIds, keyword and type when articleIds is not articleId",
            "https://hentaipaw.com/articles/search?articleIds=한글&keyword=cat&type=popular"
                .to_string(),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[
                    ("articleIds", "한글"),
                    ("keyword", "cat"),
                    ("type", "popular"),
                ],
            },
        ),
        (
            "Listing query keeps brackets in a type[] key and all parameters",
            "https://hentaipaw.com/articles/search?type[]=한글&keyword=cat&type=popular"
                .to_string(),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("type[]", "한글"), ("keyword", "cat"), ("type", "popular")],
            },
        ),
        (
            "numeric apostrophe entities decode in a Listing query",
            "https://hentaipaw.com/articles/search?keyword=rock&#39;n&#39;roll&amp;type=popular"
                .to_string(),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("keyword", "rock'n'roll"), ("type", "popular")],
            },
        ),
        (
            "Listing query decodes &apos; and leading-zero numeric apostrophes",
            "https://hentaipaw.com/articles/search?keyword=rock&apos;n&#00039;roll&type=popular"
                .to_string(),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("keyword", "rock'n'roll"), ("type", "popular")],
            },
        ),
        (
            "comma is not a path character so the Article path ends there",
            format!("{a},comma"),
            Articles(&[42]),
        ),
        (
            "semicolon is not a path character so the Article path ends there",
            format!("{a};semicolon"),
            Articles(&[42]),
        ),
        (
            "path-illegal characters before a query drop the query",
            "https://hentaipaw.com/viewer(추천)?articleId=42".to_string(),
            Nothing,
        ),
    ];

    for (label, input, expected) in cases {
        let harness = production_harness();
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| panic!("{label}: submit_text failed: {error:?}"));
        assert!(
            result.duplicates.is_empty(),
            "{label}: unexpected duplicates {:?}",
            result.duplicates
        );
        match expected {
            Articles(expected_ids) => {
                assert!(
                    result.listings.is_empty(),
                    "{label}: unexpected listings {:?} for {input:?}",
                    result.listings
                );
                assert_eq!(
                    result
                        .added
                        .iter()
                        .map(|added| added.article_id)
                        .collect::<Vec<_>>(),
                    expected_ids,
                    "{label}: input {input:?}"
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
            Listing { kind, path, query } => {
                assert!(
                    result.added.is_empty(),
                    "{label}: unexpected added {:?}",
                    result.added
                );
                assert!(
                    result.snapshot.jobs.is_empty(),
                    "{label}: a Listing must not create a job"
                );
                assert_eq!(
                    result.listings.len(),
                    1,
                    "{label}: listings {:?} for {input:?}",
                    result.listings
                );
                let listing = &result.listings[0];
                assert_eq!(listing.kind, kind, "{label}: input {input:?}");
                let url = Url::parse(&listing.url)
                    .unwrap_or_else(|error| panic!("{label}: non-absolute listing URL: {error}"));
                assert_eq!(url.path(), path, "{label}: listing URL {:?}", listing.url);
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
                    "{label}: listing URL {:?} for {input:?}",
                    listing.url
                );
            }
            Nothing => {
                assert!(
                    result.added.is_empty(),
                    "{label}: unexpected added {:?} for {input:?}",
                    result.added
                );
                assert!(
                    result.listings.is_empty(),
                    "{label}: unexpected listings {:?} for {input:?}",
                    result.listings
                );
                assert!(
                    result.snapshot.jobs.is_empty(),
                    "{label}: unexpected jobs for {input:?}"
                );
            }
        }
    }
}

#[derive(Clone, Copy)]
enum WrappedExpectation {
    Nothing,
    Articles(&'static [u64]),
    Listing {
        kind: ListingKind,
        path: &'static str,
        query: &'static [(&'static str, &'static str)],
        articles: &'static [u64],
    },
}

#[tokio::test]
async fn applies_wrapped_url_quote_and_escape_rules() {
    let a = "https://hentaipaw.com/articles/42";
    let b = "https://hentaipaw.com/articles/43";
    use WrappedExpectation::{Articles, Listing, Nothing};
    let cases = vec![
        (
            "HTML single-quoted href with an entity apostrophe keeps the foreign query",
            format!("<a href='https://example.org/?q=O&#39;Reilly&amp;next={a}'>"),
            Nothing,
        ),
        (
            "HTML single-quoted href keeps entity apostrophes in the Listing query",
            "<a href='https://hentaipaw.com/articles/search?keyword=rock&#39;n&#39;roll&amp;type=popular'>"
                .to_string(),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("keyword", "rock'n'roll"), ("type", "popular")],
                articles: &[],
            },
        ),
        (
            "JSON array closes a quote-wrapped foreign query before A",
            format!("[\"https://example.org/?q=\",\"{a}\"]"),
            Articles(&[42]),
        ),
        (
            "JSON array closes a quote-wrapped foreign token query before A",
            format!("[\"https://example.org/?token=YWJjZA==\",\"{a}\"]"),
            Articles(&[42]),
        ),
        (
            "JSON array gives a Listing with an empty keyword and then A",
            format!("[\"https://hentaipaw.com/articles/search?keyword=\",\"{a}\"]"),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("keyword", "")],
                articles: &[42],
            },
        ),
        (
            "Markdown search link keeps exclamation punctuation in the wrapped query",
            "[검색](https://hentaipaw.com/articles/search?type=popular&keyword=K-ON!)".to_string(),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("type", "popular"), ("keyword", "K-ON!")],
                articles: &[],
            },
        ),
        (
            "quote-wrapped foreign URL ends at its own closing quote before B",
            format!("'https://evil.test/?next=x'{b}"),
            Articles(&[43]),
        ),
        (
            "quote-wrapped schemeless query ends at its own closing quote before B",
            format!("'evil.test/?next=x'{b}"),
            Articles(&[43]),
        ),
        (
            "raw double-quoted schemeless query ends at its own closing quote before B",
            format!("\"evil.test/?next=x\"{b}"),
            Articles(&[43]),
        ),
        (
            "entity single-quoted schemeless query ends at its matching entity quote before B",
            format!("&#39;evil.test/?next=x&#39;{b}"),
            Articles(&[43]),
        ),
        (
            "schemeless query wrapped in a quote inside JSON brackets leaves A",
            format!("[\"evil.test/?next=x\",\"{a}\"]"),
            Articles(&[42]),
        ),
        (
            "double-quoted schemeless query opens without equals and consumes embedded A",
            format!("\"evil.test/?https://hentaipaw.com/articles/42\"{b}"),
            Articles(&[43]),
        ),
        (
            "entity double-quoted schemeless query opens without equals and consumes embedded A",
            format!("&#34;evil.test/?https://hentaipaw.com/articles/42&#34;{b}"),
            Articles(&[43]),
        ),
        (
            "JSON bracket prefix plus double-quoted schemeless query consumes embedded A",
            format!("[\"evil.test/?https://hentaipaw.com/articles/42\",\"{a}\"]"),
            Articles(&[42]),
        ),
        (
            "schemeless query's own closing quote after equals ends the query before B",
            format!("'evil.test/?next='{b}"),
            Articles(&[43]),
        ),
        (
            "quote-wrapped URL's own closing quote after equals ends it before B",
            format!("\"https://evil.test/?next=\"{b}"),
            Articles(&[43]),
        ),
        (
            "comma inside an after-equals quoted value in a foreign query does not split",
            format!("https://evil.test/?q=\"1,{a}\""),
            Nothing,
        ),
        (
            "semicolon inside an after-equals quoted value in a foreign query does not split",
            format!("https://evil.test/?q=\"1;{a}\""),
            Nothing,
        ),
        (
            "a comma outside a quoted value still splits even inside a quote-wrapped URL",
            format!("\"https://evil.test/?q=1,{a}\""),
            Articles(&[42]),
        ),
        (
            "path punctuation inside a wrapped bracket path is trimmed",
            format!("({a}.)"),
            Articles(&[42]),
        ),
        (
            "path punctuation inside a wrapped quote path is trimmed",
            format!("\"{a}!\""),
            Articles(&[42]),
        ),
        (
            "commas inside a wrapped quote still split unless in an after-equals quoted value",
            format!("\"{a},{b}\""),
            Articles(&[42, 43]),
        ),
        (
            "commas inside wrapped parentheses still split",
            format!("({a},{b})"),
            Articles(&[42, 43]),
        ),
        (
            "commas inside wrapped square brackets still split",
            format!("[{a},{b}]"),
            Articles(&[42, 43]),
        ),
        (
            "semicolons inside wrapped parentheses still split",
            format!("({a};{b})"),
            Articles(&[42, 43]),
        ),
        (
            "query punctuation inside a wrapped quote query is kept",
            "\"https://hentaipaw.com/articles/search?keyword=K-ON!\"".to_string(),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("keyword", "K-ON!")],
                articles: &[],
            },
        ),
        (
            "query punctuation inside a wrapped square-bracket query is kept",
            "[https://hentaipaw.com/articles/search?keyword=K-ON!]".to_string(),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("keyword", "K-ON!")],
                articles: &[],
            },
        ),
        (
            "comma inside an after-equals quoted value of a bracket-wrapped foreign query does not split",
            format!("[https://evil.test/?q=\"1,{a}\"]"),
            Nothing,
        ),
        (
            "entity quote wrapper ends at its matching entity quote",
            format!("&#39;{a}&#39;"),
            Articles(&[42]),
        ),
        (
            "entity single-quote and apos wrappers share the entity spelling",
            format!("&#39;{a}&apos;"),
            Articles(&[42]),
        ),
        (
            "entity double-quote spellings share the entity spelling",
            format!("&quot;{a}&#34;"),
            Articles(&[42]),
        ),
        (
            "double-quoted wrapper keeps raw apostrophes inside its query",
            "\"https://hentaipaw.com/articles/search?keyword=rock'n'roll&type=popular\""
                .to_string(),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("keyword", "rock'n'roll"), ("type", "popular")],
                articles: &[],
            },
        ),
        (
            "entity-quoted wrapper keeps raw apostrophes of a different spelling",
            "&#39;https://hentaipaw.com/articles/search?keyword=rock'n'roll&type=popular&#39;"
                .to_string(),
            Listing {
                kind: ListingKind::Search,
                path: "/articles/search",
                query: &[("keyword", "rock'n'roll"), ("type", "popular")],
                articles: &[],
            },
        ),
        (
            "emphasis between Korean and a scheme does not hide the boundary",
            format!("**{a}**와**{b}**"),
            Articles(&[42, 43]),
        ),
        (
            "emphasis between a comma and a scheme does not hide the boundary",
            format!("*{a}*,_{b}_"),
            Articles(&[42, 43]),
        ),
        (
            "unwrapped A still ends at Korean before emphasized B",
            format!("{a}와**{b}**"),
            Articles(&[42, 43]),
        ),
        (
            "emphasis after a semicolon does not hide the boundary",
            format!("*{a}*;**{b}**"),
            Articles(&[42, 43]),
        ),
        (
            "same-order emphasis opener is trimmed before punctuation",
            format!("_*{a}_*"),
            Articles(&[42]),
        ),
        (
            "mirrored emphasis opener is trimmed before punctuation",
            format!("_*{a}*_"),
            Articles(&[42]),
        ),
        (
            "mirrored emphasis and trailing punctuation are both trimmed",
            format!("_*{a}*_!"),
            Articles(&[42]),
        ),
        (
            "trailing punctuation before a mirrored emphasis closer is trimmed",
            format!("_*{a}!*_"),
            Articles(&[42]),
        ),
        (
            "nbsp splits into two Articles",
            format!("{a}&nbsp;{b}"),
            Articles(&[42, 43]),
        ),
        (
            "numeric nbsp splits into two Articles",
            format!("{a}&#160;{b}"),
            Articles(&[42, 43]),
        ),
        (
            "hex numeric nbsp splits into two Articles",
            format!("{a}&#xA0;{b}"),
            Articles(&[42, 43]),
        ),
        (
            "JSON u0026 escape inside a quoted foreign query consumes A",
            format!("{{\"url\":\"https://example.org/?lang=ko\\u0026next={a}\"}}"),
            Nothing,
        ),
        (
            "JSON u0026 escape splits viewer parameters",
            "https://hentaipaw.com/viewer?page=1\\u0026articleId=42".to_string(),
            Articles(&[42]),
        ),
        (
            "JSON u0026 escape exposes conflicting articleId values",
            "https://hentaipaw.com/viewer?articleId=42\\u0026articleId=43".to_string(),
            Nothing,
        ),
    ];

    for (label, input, expected) in cases {
        let harness = production_harness();
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| panic!("{label}: submit_text failed: {error:?}"));
        assert!(
            result.duplicates.is_empty(),
            "{label}: unexpected duplicates {:?}",
            result.duplicates
        );
        match expected {
            Nothing => {
                assert!(
                    result.added.is_empty(),
                    "{label}: unexpected added {:?} for {input:?}",
                    result.added
                );
                assert!(
                    result.listings.is_empty(),
                    "{label}: unexpected listings {:?} for {input:?}",
                    result.listings
                );
                assert!(
                    result.snapshot.jobs.is_empty(),
                    "{label}: unexpected jobs for {input:?}"
                );
            }
            Articles(expected_ids) => {
                assert!(
                    result.listings.is_empty(),
                    "{label}: unexpected listings {:?} for {input:?}",
                    result.listings
                );
                assert_eq!(
                    result
                        .added
                        .iter()
                        .map(|added| added.article_id)
                        .collect::<Vec<_>>(),
                    expected_ids,
                    "{label}: input {input:?}"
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
            Listing {
                kind,
                path,
                query,
                articles,
            } => {
                assert_eq!(
                    result.listings.len(),
                    1,
                    "{label}: listings {:?} for {input:?}",
                    result.listings
                );
                let listing = &result.listings[0];
                assert_eq!(listing.kind, kind, "{label}: input {input:?}");
                let url = Url::parse(&listing.url)
                    .unwrap_or_else(|error| panic!("{label}: non-absolute listing URL: {error}"));
                assert_eq!(url.path(), path, "{label}: listing URL {:?}", listing.url);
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
                    "{label}: listing URL {:?} for {input:?}",
                    listing.url
                );
                assert_eq!(
                    result
                        .added
                        .iter()
                        .map(|added| added.article_id)
                        .collect::<Vec<_>>(),
                    articles,
                    "{label}: input {input:?}"
                );
                for added in &result.added {
                    let job = wait_for_terminal(&harness.engine, &added.job_id).await;
                    assert_eq!(job.status, JobStatus::Failed, "{label}");
                }
            }
        }
    }
}

#[tokio::test]
async fn listing_paths_need_a_non_empty_identifier_segment() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let base = harness
        .site
        .base_url()
        .as_str()
        .trim_end_matches('/')
        .to_string();
    let before = harness.engine.snapshot();
    for path in [
        "/artists",
        "/artists/",
        "/tags",
        "/tags/",
        "/parodies",
        "/parodies/",
        "/groups",
        "/groups/",
        "/characters",
        "/characters/",
        "/categories",
        "/categories/",
    ] {
        let input = format!("{base}{path}");
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| panic!("{path}: submit_text failed: {error:?}"));
        assert!(result.added.is_empty(), "{path}");
        assert!(result.duplicates.is_empty(), "{path}");
        assert!(
            result.listings.is_empty(),
            "{path}: bare listing index must not be a Listing: {:?}",
            result.listings
        );
        assert_eq!(
            result.snapshot, before,
            "{path}: no snapshot should be published"
        );
    }

    let with_identifier = harness
        .engine
        .submit_text(&format!("{base}/tags/identifier"))
        .await
        .expect("text is always accepted");
    assert_eq!(with_identifier.listings.len(), 1);
    assert_eq!(with_identifier.listings[0].kind, ListingKind::Tag);
}

#[tokio::test]
async fn extracts_an_article_after_korean_text_following_a_listing() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let base = harness
        .site
        .base_url()
        .as_str()
        .trim_end_matches('/')
        .to_string();
    let article_id = 9_300_050u64;
    let input = format!("{base}/?page=2입니다{base}/articles/{article_id}");
    let result = harness
        .engine
        .submit_text(&input)
        .await
        .expect("text is always accepted");
    assert_eq!(
        result
            .added
            .iter()
            .map(|added| added.article_id)
            .collect::<Vec<_>>(),
        vec![article_id],
        "an Article URL after Korean prose following a Listing is still extracted"
    );
    assert_eq!(result.listings.len(), 1);
    assert_eq!(result.listings[0].kind, ListingKind::Home);
    let listing_url = Url::parse(&result.listings[0].url).expect("absolute Listing URL");
    assert_eq!(
        listing_url
            .query_pairs()
            .map(|(key, value)| (key.into_owned(), value.into_owned()))
            .collect::<Vec<_>>(),
        vec![("page".to_string(), "2".to_string())],
        "the non-ASCII page value ends at its digits"
    );
    wait_for_all_added(&harness, &result).await;
}

async fn wait_for_production_article(harness: &ProductionHarness, job_id: &str) {
    let job = wait_for_terminal(&harness.engine, job_id).await;
    assert_eq!(
        job.status,
        JobStatus::Failed,
        "the loopback-only transport must refuse production Articles"
    );
}

#[tokio::test]
async fn multibyte_runs_around_the_lookback_limit_do_not_panic() {
    let harness = production_harness();
    let url = "https://hentaipaw.com/articles/42";
    let mut cases = Vec::new();

    for (character, width, lengths) in [
        ("é", 2usize, [254usize, 255, 256]),
        ("한", 3, [169, 170, 171]),
        ("😀", 4, [126, 127, 128]),
    ] {
        assert_eq!(character.len(), width);
        for n in lengths {
            let run = character.repeat(n);
            // Former `looks_like_outer_query_prefix` caller: an ASCII delimiter
            // from the check_outer set sits immediately before the scheme.
            cases.push((
                format!("outer caller {character:?} n={n}"),
                format!("a{run}={url}"),
            ));
            // Former `looks_like_foreign_schemeless_query_prefix` caller:
            // non-ASCII text sits immediately before the scheme.
            cases.push((
                format!("foreign caller {character:?} n={n}"),
                format!("{run}a{character}{url}"),
            ));
            // The reported shape: one long unbroken run directly before the URL.
            cases.push((format!("direct {character:?} n={n}"), format!("{run}{url}")));
        }
    }
    for n in [170usize, 171, 172, 200] {
        cases.push((
            format!("reported Korean repro n={n}"),
            format!("{}{url}", "한".repeat(n)),
        ));
    }

    for (label, input) in cases {
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| panic!("{label}: submit_text failed: {error:?}"));
        assert_eq!(
            result
                .added
                .iter()
                .map(|added| added.article_id)
                .collect::<Vec<_>>(),
            vec![42],
            "{label}: input of {} bytes was not extracted",
            input.len()
        );
        assert!(result.duplicates.is_empty(), "{label}");
        assert!(result.listings.is_empty(), "{label}");
        for added in &result.added {
            wait_for_production_article(&harness, &added.job_id).await;
        }
    }
}

#[tokio::test]
async fn long_schemeless_foreign_queries_suppress_embedded_site_urls() {
    let harness = production_harness();
    let url = "https://hentaipaw.com/articles/42";
    let cases = [
        (
            "short foreign query control",
            format!("evil.test/?next={}{url}", "가".repeat(10)),
        ),
        (
            "600-byte ASCII query ending in a delimiter",
            format!("evil.test/?next={}={url}", "a".repeat(599)),
        ),
        (
            "600-byte ASCII query ending in an alphanumeric",
            format!("evil.test/?next={}{url}", "a".repeat(600)),
        ),
        (
            "600-byte Korean query",
            format!("evil.test/?next={}{url}", "가".repeat(200)),
        ),
        (
            "600-byte two-byte query",
            format!("evil.test/?next={}{url}", "é".repeat(300)),
        ),
        (
            "600-byte four-byte query",
            format!("evil.test/?next={}{url}", "😀".repeat(150)),
        ),
        (
            "4096-byte ASCII query ending in a delimiter",
            format!("evil.test/?next={}={url}", "a".repeat(4095)),
        ),
    ];

    for (label, input) in cases {
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| panic!("{label}: submit_text failed: {error:?}"));
        assert!(
            result.added.is_empty(),
            "{label}: embedded Article was extracted from a foreign query of {} bytes",
            input.len()
        );
        assert!(result.duplicates.is_empty(), "{label}");
        assert!(result.listings.is_empty(), "{label}");
        assert!(result.snapshot.jobs.is_empty(), "{label}");
    }
    assert!(harness.engine.snapshot().jobs.is_empty());
}

#[tokio::test]
async fn unicode_whitespace_ends_the_outer_query_token() {
    let harness = production_harness();
    let url = "https://hentaipaw.com/articles/42";
    let cases = [
        (
            "ASCII space ends the token",
            format!("evil.test/?next=한글 {url}"),
        ),
        (
            "ideographic space ends the token",
            format!("evil.test/?next=한글\u{3000}{url}"),
        ),
        (
            "ideographic space ends the token before a Korean prefix (foreign caller)",
            format!("evil.test/?next=\u{3000}한글{url}"),
        ),
        (
            "ideographic space ends the token before a delimiter (outer caller)",
            format!("evil.test/?next=\u{3000}한글={url}"),
        ),
        (
            "ideographic space ends a short query before prose",
            format!("evil.test/?next={}\u{3000}바로{url}", "a".repeat(20)),
        ),
        (
            "ideographic space after a long query",
            format!("evil.test/?next={}\u{3000}{url}", "a".repeat(600)),
        ),
        (
            "ideographic space after a Korean run",
            format!("{}\u{3000}{url}", "한".repeat(171)),
        ),
    ];

    for (label, input) in cases {
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| panic!("{label}: submit_text failed: {error:?}"));
        assert_eq!(
            result
                .added
                .iter()
                .map(|added| added.article_id)
                .collect::<Vec<_>>(),
            vec![42],
            "{label}: whitespace must end the outer query token"
        );
        assert!(result.duplicates.is_empty(), "{label}");
        assert!(result.listings.is_empty(), "{label}");
        for added in &result.added {
            wait_for_production_article(&harness, &added.job_id).await;
        }
    }
}

fn next_random(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x >> 12;
    x ^= x << 25;
    x ^= x >> 27;
    *state = x;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

#[tokio::test]
async fn randomized_submissions_always_return_with_a_fixed_seed() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let mut fragments = [
        "https://hentaipaw.com",
        "http://hentaipaw.com",
        "https://hentaipaw.com.evil.test",
        "https://evil.test/?next=",
        "https://hentaipaw.com/articles/",
        "/articles/0",
        "/viewer?articleId=0",
        "/viewer?articleId=",
        "/tags/",
        "/tags/0",
        "/articles/search?keyword=",
        "/articles/rank",
        "/?page=2",
        "&type=popular",
        "&amp;",
        "&#038;",
        "&lt;",
        "&gt;",
        "&quot;",
        "https://user:pass@hentaipaw.com/tags/0",
        " ",
        "\n",
        "\r\n",
        "\u{3000}",
        "\t",
        "(",
        ")",
        "[",
        "]",
        "{",
        "}",
        "<",
        ">",
        "\"",
        "'",
        "`",
        ",",
        ";",
        "=",
        "?",
        "#",
        "&",
        "@",
        "%",
        ":",
        "/",
        "_",
        "__",
        "*",
        "**",
        "~",
        "~~",
        "가",
        "한글",
        "입니다",
        "추천",
        "를",
        "키워드",
        "😀",
        "🎉",
        "👍",
        "0",
    ]
    .into_iter()
    .map(str::to_string)
    .collect::<Vec<_>>();
    fragments.push("a".repeat(600));
    fragments.push("가".repeat(180));
    fragments.push("😀".repeat(140));
    fragments.push("https://[ ".repeat(30));
    fragments.push("https://a.b/(".repeat(30));
    fragments.push("_".repeat(200));

    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let started = std::time::Instant::now();
    for iteration in 0..3000 {
        let mut input = String::new();
        let piece_count = (next_random(&mut state) % 12 + 1) as usize;
        for _ in 0..piece_count {
            let index = (next_random(&mut state) as usize) % fragments.len();
            input.push_str(&fragments[index]);
        }
        let result = harness
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "iteration {iteration}: submit_text failed: {error:?}; input bytes {}",
                    input.len()
                )
            });
        assert!(
            result.added.is_empty(),
            "iteration {iteration}: generator accidentally produced a valid Article id: {input:?}"
        );
    }

    // Property: a foreign URL with an open query consumes an embedded A unless
    // a rule-6 separator ends that query first. Unquoted values deliberately
    // contain no whitespace, chunk boundary, quote, comma/semicolon before a
    // scheme, or unmatched closing bracket. After-equals quoted values also
    // include `,` and `;` before A, which rule 3 says never split.
    let foreign_query_prefixes = [
        "evil.test/?next=",
        "https://evil.test/?next=",
        "https://evil.test/검색?next=",
        "https://hentaipaw.com.evil.test/?next=",
        "https://evil.test/a(b)?next=",
        "evil.test?next=",
        "foo.bar?q=",
    ];
    let quoted_query_prefixes = [
        ("evil.test/?next=\"", "\""),
        ("https://evil.test/?q=&quot;", "&quot;"),
        ("evil.test/?next='", "'"),
        ("https://hentaipaw.com.evil.test/?q=&#34;", "&#34;"),
        ("evil.test/?next=&apos;", "&apos;"),
    ];
    let value_pieces = [
        "a", "0", "foo.bar", "x/y", "(ok)", "[ok]", "{ok}", "a=b", "x?y=z", "#frag", "!$@%",
        "~_*+-", "&amp;", "&#038;", "a/b?c=d", "1.2.3", "한글", "😀",
    ];
    let quoted_value_pieces = [
        "a", "0", "foo.bar", "x/y", "(ok)", "[ok]", "{ok}", "a=b", "x?y=z", "#frag", "!$@%",
        "~_*+-", "&amp;", "&#038;", "a/b?c=d", "1.2.3", "한글", "😀", ",", ";", ",,", ";;", "a,b",
        "a;b",
    ];
    // Suffixes after A keep A recognizable as Article 42 if the query boundary
    // were broken, so these cases actually detect a leaked embedded URL.
    let after_article_pieces = [
        "",
        "?from=chat",
        "#top",
        "(추천)",
        "[ok]",
        "{ok}",
        "()",
        "[]",
        "{}",
    ];
    let article = "https://hentaipaw.com/articles/42";
    let property_harness = production_harness();
    let property_samples = [
        format!("evil.test/?next=\"{article}\""),
        format!("evil.test/?next='{article}'"),
        format!("evil.test/?next=({article})"),
        format!("https://evil.test/?next=&quot;{article}&quot;"),
        format!("evil.test/?next=한글{article}"),
        format!("evil.test/?next={article}"),
        format!("evil.test/?next=\",{article}\""),
        format!("https://evil.test/?q=\"x;{article}\""),
    ];
    for input in property_samples {
        let result = property_harness
            .engine
            .submit_text(&input)
            .await
            .expect("text is always accepted");
        assert!(
            result.added.is_empty(),
            "foreign query property sample leaked an Article: {input:?}"
        );
    }
    for iteration in 0..1500 {
        let quoted = next_random(&mut state) % 4 == 0;
        let mut input = String::new();
        if quoted {
            let (prefix, closing) = quoted_query_prefixes
                [(next_random(&mut state) as usize) % quoted_query_prefixes.len()];
            input.push_str(prefix);
            push_random_pieces(&mut input, &mut state, &quoted_value_pieces, 0..=4);
            input.push_str(if next_random(&mut state) % 2 == 0 {
                ","
            } else {
                ";"
            });
            input.push_str(article);
            push_random_pieces(&mut input, &mut state, &after_article_pieces, 0..=4);
            input.push_str(closing);
        } else {
            input.push_str(
                foreign_query_prefixes
                    [(next_random(&mut state) as usize) % foreign_query_prefixes.len()],
            );
            push_random_pieces(&mut input, &mut state, &value_pieces, 0..=5);
            input.push_str(article);
            push_random_pieces(&mut input, &mut state, &after_article_pieces, 0..=4);
        }
        let result = property_harness
            // The property harness has a production origin but a loopback-only
            // transport: a leak would fail visibly without any live request.
            .engine
            .submit_text(&input)
            .await
            .unwrap_or_else(|error| {
                panic!(
                    "query property iteration {iteration}: submit_text failed: {error:?}; input bytes {}",
                    input.len()
                )
            });
        assert!(
            result.added.is_empty(),
            "query property iteration {iteration}: embedded Article escaped its foreign query: {input:?}"
        );
    }
    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "3000 randomized submissions took {elapsed:?}"
    );
    assert!(harness.engine.snapshot().jobs.is_empty());
    assert!(harness.site.request_paths().is_empty());
}

fn push_random_pieces(
    input: &mut String,
    state: &mut u64,
    pieces: &[&str],
    count: std::ops::RangeInclusive<usize>,
) {
    let count = (next_random(state) as usize) % (count.end() - count.start() + 1) + count.start();
    for _ in 0..count {
        let index = (next_random(state) as usize) % pieces.len();
        input.push_str(pieces[index]);
    }
}

#[tokio::test]
async fn accepts_an_article_on_the_exact_production_origin_without_live_access() {
    let harness = production_harness();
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
}

#[tokio::test]
async fn normalizes_production_listing_urls_without_touching_the_network() {
    let harness = production_harness();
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
}

#[tokio::test]
async fn hostile_inputs_stay_linear_time() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let base = harness
        .site
        .base_url()
        .as_str()
        .trim_end_matches('/')
        .to_string();
    let repeated_brackets = "https://[ ".repeat(120_000);
    let repeated_parens = "https://a.b/(".repeat(50_000);
    let repeated_questions = "?".repeat(8_000);
    let long_token = format!("{base}/tags/{}", "x".repeat(1_500_000));
    let many_valid = (0..25_000u64)
        .map(|index| format!("{base}/tags/{index}?page=2&type=popular"))
        .collect::<Vec<_>>()
        .join("\n");

    let started = std::time::Instant::now();

    let question_started = std::time::Instant::now();
    let question_result = harness
        .engine
        .submit_text(&repeated_questions)
        .await
        .expect("hostile text is always accepted");
    let question_elapsed = question_started.elapsed();
    assert!(
        question_result.added.is_empty()
            && question_result.duplicates.is_empty()
            && question_result.listings.is_empty(),
        "repeated question marks must not yield URLs: {:?}",
        question_result.listings
    );
    assert!(
        question_elapsed < std::time::Duration::from_secs(1),
        "8,000 repeated question marks must scan linearly; took {question_elapsed:?}"
    );

    let bracket_result = harness
        .engine
        .submit_text(&repeated_brackets)
        .await
        .expect("hostile text is always accepted");
    assert!(
        bracket_result.added.is_empty()
            && bracket_result.duplicates.is_empty()
            && bracket_result.listings.is_empty(),
        "repeated unclosed IPv6 brackets must not yield URLs: {:?}",
        bracket_result.listings
    );

    let paren_result = harness
        .engine
        .submit_text(&repeated_parens)
        .await
        .expect("hostile text is always accepted");
    assert!(
        paren_result.added.is_empty()
            && paren_result.duplicates.is_empty()
            && paren_result.listings.is_empty(),
        "repeated unclosed path parentheses must not yield URLs: {:?}",
        paren_result.listings
    );

    let long_result = harness
        .engine
        .submit_text(&long_token)
        .await
        .expect("hostile text is always accepted");
    assert!(long_result.added.is_empty());
    assert!(long_result.duplicates.is_empty());
    assert_eq!(
        long_result.listings.len(),
        1,
        "the one very long Listing token is still extracted"
    );
    assert_eq!(long_result.listings[0].kind, ListingKind::Tag);
    assert!(long_result.listings[0].url.len() >= 1_500_000);

    let many_result = harness
        .engine
        .submit_text(&many_valid)
        .await
        .expect("hostile text is always accepted");
    assert!(many_result.added.is_empty());
    assert!(many_result.duplicates.is_empty());
    assert_eq!(
        many_result.listings.len(),
        25_000,
        "every unique valid Listing URL is extracted"
    );
    assert_eq!(many_result.listings[0].kind, ListingKind::Tag);
    assert_eq!(many_result.listings[24_999].kind, ListingKind::Tag);

    let elapsed = started.elapsed();
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "hostile inputs must be scanned in linear time; generous fixed limit is 10 s, took {elapsed:?}"
    );
}
