use crate::support::{
    wait_for_terminal, EngineHarness, TestArticle, TestResponse, VALID_PNG, VALID_WEBP,
};
use hentaipaw_engine::{ClearanceOutcome, ErrorCode, JobStatus, Language};
use serde_json::json;

/// Locks the camelCase JSON contract the Tauri commands and `jobs-changed`
/// event expose to the UI. The snapshot includes a completed Download Job and a
/// partially downloaded Download Job that failed.
#[tokio::test]
async fn serializes_the_ui_snapshot_contract_with_a_completed_and_a_failed_job() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let site = &harness.site;

    // Completed Download Job with normalized metadata.
    let completed_id = 9_810_001u64;
    let completed_slides = vec![
        site.url(&format!("/cdn/{completed_id}/1.webp")),
        site.url(&format!("/cdn/{completed_id}/2.webp")),
    ];
    for (index, url) in completed_slides.iter().enumerate() {
        let bytes = if index == 0 { VALID_WEBP } else { VALID_PNG };
        site.serve_url(url, TestResponse::bytes(bytes.to_vec()));
    }
    let mut completed_article = TestArticle::new(completed_id);
    completed_article.title = "Contract Fixture".to_string();
    completed_article.artists = vec![(44557, "Sample Artist".to_string())];
    completed_article.tags = vec![(165, "sample tag".to_string())];
    completed_article.language = Some("中文".to_string());
    completed_article.slide_urls = completed_slides;
    site.publish(&completed_article);

    let submitted = harness
        .engine
        .submit_article_url(&site.url(&format!("/articles/{completed_id}")))
        .await
        .expect("submit completed Article URL");
    let completed_job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed_job.status,
        JobStatus::Completed,
        "error: {:?}",
        completed_job.error
    );

    // Failed Download Job: Slide 2 returns HTTP 500 after Slide 1 was saved.
    let failed_id = 9_810_002u64;
    let first_slide = site.url(&format!("/cdn/{failed_id}/1.webp"));
    let second_slide = site.url(&format!("/cdn/{failed_id}/2.webp"));
    site.serve_url(&first_slide, TestResponse::bytes(VALID_WEBP.to_vec()));
    site.serve_url(&second_slide, TestResponse::status(500));
    let mut failed_article = TestArticle::new(failed_id);
    failed_article.title = "Failed Contract Fixture".to_string();
    failed_article.artists = vec![(44557, "Sample Artist".to_string())];
    failed_article.language = Some("Klingon".to_string());
    failed_article.slide_urls = vec![first_slide, second_slide];
    site.publish(&failed_article);

    let submitted = harness
        .engine
        .submit_article_url(&site.url(&format!("/articles/{failed_id}")))
        .await
        .expect("submit failing Article URL");
    let failed_job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed_job.status, JobStatus::Failed);

    let snapshot = harness.engine.snapshot();
    let json = serde_json::to_value(&snapshot).expect("serialize EngineSnapshot");
    println!(
        "{}",
        serde_json::to_string_pretty(&json).expect("pretty JSON")
    );

    assert_eq!(json["revision"], snapshot.revision);
    let jobs = json["jobs"].as_array().expect("jobs array");
    assert_eq!(jobs.len(), 2);

    let completed = &jobs[0];
    assert_eq!(completed["id"], "job-1");
    assert_eq!(completed["articleId"], completed_id);
    assert_eq!(
        completed["sourceUrl"],
        site.url(&format!("/articles/{completed_id}"))
    );
    assert_eq!(completed["status"], "completed");
    assert_eq!(completed["progress"], json!({"completed": 2, "total": 2}));
    assert_eq!(completed["error"], json!(null));
    assert_eq!(
        completed["metadata"]["language"],
        json!({"kind": "mapped", "name": "中文", "code": "zh"})
    );
    assert_eq!(
        completed["metadata"]["artists"][0],
        json!({"id": 44557, "name": "Sample Artist"})
    );
    assert_eq!(
        completed["outputFolder"]
            .as_str()
            .expect("outputFolder string"),
        harness
            .download_root()
            .join(completed_id.to_string())
            .to_string_lossy()
    );

    let failed = &jobs[1];
    assert_eq!(failed["id"], "job-2");
    assert_eq!(failed["articleId"], failed_id);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["progress"], json!({"completed": 1, "total": 2}));
    assert_eq!(
        failed["metadata"]["language"],
        json!({"kind": "unrecognized", "name": "Klingon"})
    );
    assert_eq!(
        failed["outputFolder"]
            .as_str()
            .expect("outputFolder string"),
        harness
            .download_root()
            .join(failed_id.to_string())
            .to_string_lossy()
    );
    assert_eq!(failed["error"]["code"], "http_error");
    assert_eq!(failed["error"]["status"], 500);
    assert_eq!(failed["error"]["slideIndex"], 2);
    assert!(
        failed["error"]["message"]
            .as_str()
            .expect("error message")
            .contains("HTTP 500"),
        "failed error: {}",
        failed["error"]
    );
    assert!(
        failed["error"].get("path").is_none(),
        "inapplicable optional error details are omitted: {}",
        failed["error"]
    );
    assert!(
        failed["error"].get("retryAfterSeconds").is_none(),
        "inapplicable optional error details are omitted: {}",
        failed["error"]
    );

    let mut error_keys = failed["error"]
        .as_object()
        .expect("error object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    error_keys.sort_unstable();
    assert_eq!(error_keys, vec!["code", "message", "slideIndex", "status"]);

    let mut top_level_keys = json
        .as_object()
        .expect("snapshot object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    top_level_keys.sort_unstable();
    assert_eq!(top_level_keys, vec!["jobs", "revision"]);

    let mut job_keys = completed
        .as_object()
        .expect("job object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    job_keys.sort_unstable();
    assert_eq!(
        job_keys,
        vec![
            "articleId",
            "error",
            "id",
            "metadata",
            "outputFolder",
            "progress",
            "sourceUrl",
            "status",
        ]
    );

    let mut metadata_keys = completed["metadata"]
        .as_object()
        .expect("metadata object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    metadata_keys.sort_unstable();
    assert_eq!(
        metadata_keys,
        vec![
            "articleId",
            "artists",
            "category",
            "characters",
            "coverUrl",
            "groups",
            "language",
            "parodies",
            "tags",
            "title",
        ]
    );
}

#[test]
fn serializes_every_status_and_language_variant_in_the_ui_contract() {
    for (status, expected) in [
        (JobStatus::Queued, "queued"),
        (JobStatus::Resolving, "resolving"),
        (JobStatus::Downloading, "downloading"),
        (JobStatus::Completed, "completed"),
        (JobStatus::Failed, "failed"),
    ] {
        assert_eq!(
            serde_json::to_value(status).expect("serialize status"),
            expected
        );
    }

    assert_eq!(
        serde_json::to_value(Language::Mapped {
            name: "中文".to_string(),
            code: "zh".to_string(),
        })
        .expect("serialize mapped language"),
        json!({"kind": "mapped", "name": "中文", "code": "zh"})
    );
    assert_eq!(
        serde_json::to_value(Language::Unrecognized {
            name: "Klingon".to_string(),
        })
        .expect("serialize unrecognized language"),
        json!({"kind": "unrecognized", "name": "Klingon"})
    );
    assert_eq!(
        serde_json::to_value(Language::Missing).expect("serialize missing language"),
        json!({"kind": "missing"})
    );
}

#[test]
fn serializes_every_error_code_as_a_stable_snake_case_string() {
    for (code, expected) in [
        (ErrorCode::InvalidArticleUrl, "invalid_article_url"),
        (ErrorCode::NotFound, "not_found"),
        (ErrorCode::AccessDenied, "access_denied"),
        (ErrorCode::RateLimited, "rate_limited"),
        (ErrorCode::HttpError, "http_error"),
        (ErrorCode::NetworkError, "network_error"),
        (ErrorCode::ChallengeRequired, "challenge_required"),
        (ErrorCode::ClearanceRejected, "clearance_rejected"),
        (ErrorCode::ClearanceUnavailable, "clearance_unavailable"),
        (
            ErrorCode::ConnectionResetExhausted,
            "connection_reset_exhausted",
        ),
        (ErrorCode::UnexpectedContent, "unexpected_content"),
        (ErrorCode::SiteLayoutChanged, "site_layout_changed"),
        (ErrorCode::IoError, "io_error"),
        (ErrorCode::ConfigurationError, "configuration_error"),
        (
            ErrorCode::DownloadRootNotAbsolute,
            "download_root_not_absolute",
        ),
        (
            ErrorCode::DownloadRootNotAFolder,
            "download_root_not_a_folder",
        ),
        (
            ErrorCode::DownloadRootUnavailable,
            "download_root_unavailable",
        ),
        (
            ErrorCode::DownloadRootNotWritable,
            "download_root_not_writable",
        ),
        (ErrorCode::StorageError, "storage_error"),
        (ErrorCode::InternalError, "internal_error"),
    ] {
        assert_eq!(
            serde_json::to_value(code).expect("serialize error code"),
            expected
        );
    }
}
