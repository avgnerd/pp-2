use std::sync::Arc;

use crate::support::{
    wait_for_terminal, EngineHarness, TestArticle, TestClearanceProvider, TestResponse, TestSite,
    VALID_WEBP,
};
use hentaipaw_engine::{
    ClearanceOutcome, DownloaderEngine, EngineConfig, ErrorCode, JobStatus, ReqwestSiteTransport,
    Url,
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

#[tokio::test]
async fn accepts_an_article_on_the_exact_production_origin_without_live_access() {
    let harness = production_harness();
    let result = harness
        .engine
        .submit_text("see https://hentaipaw.com/articles/9000001이거")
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
