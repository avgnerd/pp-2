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
    let other_base = format!("http://{host}:{}", port + 1);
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

async fn time_empty_submission(engine: &DownloaderEngine, input: &str) -> std::time::Duration {
    let started = std::time::Instant::now();
    let result = engine
        .submit_text(input)
        .await
        .expect("large text is a normal submission");
    assert!(result.added.is_empty());
    assert!(result.duplicates.is_empty());
    assert!(result.listings.is_empty());
    started.elapsed()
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
            "artist index without a trailing segment",
            "{base}/artists",
            ListingKind::Artist,
            "/artists",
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
            "site URLs inside another site's comma-separated query",
            "https://evil.test/?urls={base}/articles/{a},{base}/articles/{b}",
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
async fn production_harness() -> ProductionHarness {
    let downloads = tempfile::tempdir().expect("temporary download root");
    let config = EngineConfig::new(
        Url::parse("https://hentaipaw.com/").expect("production origin"),
        downloads.path().join("downloads"),
    )
    .expect("valid production engine config");
    let transport =
        Arc::new(ReqwestSiteTransport::loopback_only().expect("build loopback-only transport"));
    let clearance = TestClearanceProvider::new(ClearanceOutcome::Unavailable);
    let engine = DownloaderEngine::open(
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
}

#[tokio::test]
async fn extracts_a_large_messy_input_in_linear_time() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let base = harness
        .site
        .base_url()
        .as_str()
        .trim_end_matches('/')
        .to_string();
    let build = |repetitions: usize| -> String {
        let mut input = String::new();
        for _ in 0..repetitions {
            input.push_str("(((( ");
            input.push_str(&base);
            input.push_str("/articles/0). ");
            input.push_str("http");
            input.push_str(&".".repeat(24));
            input.push(' ');
            input.push_str("https://not-the-site.test/?next=");
            input.push_str(&base);
            input.push_str("/articles/1 ");
        }
        input.push_str(&format!("{base}/articles/0"));
        input
    };
    // Warm up so allocation and URL-parser caches do not bias the first sample.
    let _ = time_empty_submission(&harness.engine, &build(100)).await;
    let small = time_empty_submission(&harness.engine, &build(1_000)).await;
    let large = time_empty_submission(&harness.engine, &build(8_000)).await;

    assert!(
        small < std::time::Duration::from_secs(2),
        "a 1000-line messy input should be fast, took {small:?}"
    );
    assert!(
        large <= small * 20 + std::time::Duration::from_millis(50),
        "time must grow linearly with length: 1x={small:?}, 8x={large:?}"
    );
}
