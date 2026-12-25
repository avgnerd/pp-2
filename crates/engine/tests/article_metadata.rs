mod support;

use hentaipaw_engine::{ClearanceOutcome, ErrorCode, JobStatus, Language};
use support::{wait_for_terminal, EngineHarness, TestArticle, TestResponse, VALID_WEBP};

const MAPPED_LANGUAGES: &[(&str, &str)] = &[
    ("中文", "zh"),
    ("Chinese", "zh"),
    ("汉语", "zh"),
    ("日本語", "ja"),
    ("Japanese", "ja"),
    ("English", "en"),
    ("한국어", "ko"),
    ("Korean", "ko"),
    ("Español", "es"),
    ("Spanish", "es"),
    ("Русский", "ru"),
    ("Russian", "ru"),
    ("Português", "pt"),
    ("Portuguese", "pt"),
    ("Français", "fr"),
    ("French", "fr"),
    ("ไทย", "th"),
    ("Thai", "th"),
    ("Tiếng Việt", "vi"),
    ("Vietnamese", "vi"),
    ("Italiano", "it"),
    ("Italian", "it"),
    ("Deutsch", "de"),
    ("German", "de"),
    (" 中文 ", "zh"),
];

#[tokio::test]
async fn maps_native_and_english_language_names_to_bcp47_codes() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;

    for (index, (label, expected_code)) in MAPPED_LANGUAGES.iter().enumerate() {
        let article_id = 9_100_000 + index as u64;
        let slide_path = format!("/cdn/{article_id}/1.webp");
        harness
            .site
            .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
        let mut article = TestArticle::new(article_id);
        article.language = Some((*label).to_string());
        article.slide_urls = vec![harness.site.url(&slide_path)];
        harness.site.publish(&article);

        let submitted = harness
            .engine
            .submit_article_url(&harness.site.url(&format!("/articles/{article_id}")))
            .await
            .expect("submit Article URL");
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;
        assert_eq!(job.status, JobStatus::Completed, "{label}: {:?}", job.error);
        let metadata = job.metadata.expect("metadata");
        assert_eq!(
            metadata.language,
            Language::Mapped {
                name: label.trim().to_string(),
                code: (*expected_code).to_string(),
            },
            "language label {label:?} should map to BCP 47 {expected_code}"
        );
    }
}

#[tokio::test]
async fn keeps_unrecognized_and_missing_languages_explicit() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;

    // Unrecognized label: keep the raw name, never guess a code.
    let article_id = 9_200_001;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.language = Some("Klingon".to_string());
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);
    let submitted = harness
        .engine
        .submit_article_url(&harness.site.url(&format!("/articles/{article_id}")))
        .await
        .expect("submit Article URL");
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    let unrecognized = job.metadata.expect("metadata").language;
    assert_eq!(
        unrecognized,
        Language::Unrecognized {
            name: "Klingon".to_string(),
        }
    );
    let json = serde_json::to_value(&unrecognized).expect("serialize language");
    assert_eq!(json["kind"], "unrecognized");
    assert_eq!(json["name"], "Klingon");
    assert!(
        json.get("code").is_none(),
        "an unrecognized language must not carry a guessed BCP 47 code: {json}"
    );

    // `<p>N/A</p>` for Language: explicitly missing, not a guessed language.
    let article_id = 9_200_002;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.language = None;
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);
    let submitted = harness
        .engine
        .submit_article_url(&harness.site.url(&format!("/articles/{article_id}")))
        .await
        .expect("submit Article URL");
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.metadata.expect("metadata").language, Language::Missing);
}

#[tokio::test]
async fn fails_explicitly_when_article_metadata_layout_is_missing() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let article_id = 9_210_001;
    let html_without_metadata_block = format!(
        concat!(
            "<!DOCTYPE html><html><body><main><div id=\"article-details\">",
            "<h1>Article Without Metadata</h1>",
            "<img src=\"/covers/{article_id}.webp\" alt=\"cover\">",
            "</div></main></body></html>"
        ),
        article_id = article_id
    );
    harness.site.serve_html(
        &format!("/articles/{article_id}"),
        html_without_metadata_block,
    );
    harness.site.serve_html(
        &format!("/viewer?articleId={article_id}&page=1"),
        TestArticle::new(article_id).viewer_html(),
    );

    let submitted = harness
        .engine
        .submit_article_url(&harness.site.url(&format!("/articles/{article_id}")))
        .await
        .expect("submit Article URL");
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit layout failure");
    assert_eq!(error.code, ErrorCode::SiteLayoutChanged);
    assert_eq!(error.slide_index, None);
    assert!(
        error.message.to_lowercase().contains("metadata"),
        "message should explain which layout block is missing: {}",
        error.message
    );
    assert!(job.metadata.is_none());
    assert!(job.output_folder.is_none());
    assert_eq!(
        harness.site.request_paths(),
        vec![format!("/articles/{article_id}")],
        "the viewer document must not be fetched when Article metadata cannot be parsed"
    );
}
