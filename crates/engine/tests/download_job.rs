mod support;

use std::time::Duration;

use hentaipaw_engine::{ClearanceOutcome, JobStatus, Language, TagRef};
use support::{
    collect_states_until_terminal, list_dir_sorted, viewer_html_with_payload, wait_for_terminal,
    EngineHarness, TestArticle, TestResponse, TestSite,
};

#[tokio::test]
async fn downloads_every_slide_byte_for_byte_and_reports_progress() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let site = &harness.site;
    let slide_urls = vec![
        site.url("/cdn/9000001/a1.webp"),
        site.url("/cdn/9000001/b2.jpg"),
        site.url("/cdn/9000001/c3.png"),
    ];
    let slide_bytes: Vec<Vec<u8>> = vec![
        vec![
            0x52, 0x49, 0x46, 0x46, 0x00, 0x01, 0x02, 0xff, 0xfe, 0x80, 0x0a, 0x0d, 0x00,
        ],
        (0u8..=255).collect::<Vec<u8>>(),
        vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff],
    ];
    for (url, bytes) in slide_urls.iter().zip(&slide_bytes) {
        site.serve_url(url, TestResponse::bytes(bytes.clone()));
    }

    let mut article = TestArticle::new(9000001);
    article.title = "  Sample Article: \"A & B\"  ".to_string();
    article.artists = vec![(44557, "  Sample   Artist  ".to_string())];
    article.groups = Vec::new();
    article.parodies = vec![(2807, "sample parody".to_string())];
    article.characters = Vec::new();
    article.tags = vec![
        (165, "sample tag 43".to_string()),
        (181, "sample tag 44".to_string()),
    ];
    article.language = Some("中文".to_string());
    article.category = Some((1, "Hentai CG".to_string()));
    article.cover_url = site.url("/cdn/9000001/thumbnails/cover.webp");
    article.slide_urls = slide_urls.clone();
    site.publish(&article);
    // Let the test observe in-flight progress states deterministically.
    site.set_response_delay(Duration::from_millis(30));

    let rx = harness.engine.subscribe();
    let submitted = harness
        .engine
        .submit_article_url(&site.url("/articles/9000001"))
        .await
        .expect("submit one Article URL");
    assert_eq!(submitted.article_id, 9000001);
    assert_eq!(submitted.source_url.as_str(), site.url("/articles/9000001"));

    let (job, seen) = collect_states_until_terminal(rx, &submitted.id).await;

    let revisions = seen
        .iter()
        .map(|(revision, _)| *revision)
        .collect::<Vec<_>>();
    assert!(
        revisions.windows(2).all(|pair| pair[0] < pair[1]),
        "snapshot revisions must strictly increase: {revisions:?}"
    );
    let downloading = seen
        .iter()
        .filter(|(_, state)| state.status == JobStatus::Downloading)
        .collect::<Vec<_>>();
    assert!(
        downloading
            .iter()
            .any(|(_, state)| state.progress.total == Some(3) && state.progress.completed == 0),
        "progress should publish the known Slide Sequence before the first Slide completes: {seen:?}"
    );
    assert!(
        downloading
            .iter()
            .any(|(_, state)| state.progress.completed > 0 && state.progress.completed < 3),
        "intermediate Slide progress should be observable: {seen:?}"
    );

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert!(job.error.is_none());
    assert_eq!(job.progress.completed, 3);
    assert_eq!(job.progress.total, Some(3));

    let folder = job
        .output_folder
        .clone()
        .expect("completed job has an output folder");
    assert_eq!(folder, harness.download_root().join("9000001"));
    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.jpg", "003.png"]
    );
    for (name, expected) in [
        ("001.webp", &slide_bytes[0]),
        ("002.jpg", &slide_bytes[1]),
        ("003.png", &slide_bytes[2]),
    ] {
        assert_eq!(
            &std::fs::read(folder.join(name)).expect("read saved Slide"),
            expected
        );
    }

    let metadata = job
        .metadata
        .clone()
        .expect("Article metadata should be normalized");
    assert_eq!(metadata.article_id, 9000001);
    assert_eq!(metadata.title, "Sample Article: \"A & B\"");
    assert_eq!(
        metadata.artists,
        vec![TagRef {
            id: 44557,
            name: "Sample Artist".to_string(),
        }]
    );
    assert!(
        metadata.groups.is_empty(),
        "N/A Groups should normalize to an empty list"
    );
    assert_eq!(
        metadata.parodies,
        vec![TagRef {
            id: 2807,
            name: "sample parody".to_string(),
        }]
    );
    assert!(
        metadata.characters.is_empty(),
        "N/A Characters should normalize to an empty list"
    );
    assert_eq!(
        metadata.tags,
        vec![
            TagRef {
                id: 165,
                name: "sample tag 43".to_string(),
            },
            TagRef {
                id: 181,
                name: "sample tag 44".to_string(),
            },
        ]
    );
    assert_eq!(
        metadata.language,
        Language::Mapped {
            name: "中文".to_string(),
            code: "zh".to_string(),
        }
    );
    assert_eq!(
        metadata.category,
        Some(TagRef {
            id: 1,
            name: "Hentai CG".to_string(),
        })
    );
    assert_eq!(
        metadata.cover_url.as_str(),
        site.url("/cdn/9000001/thumbnails/cover.webp")
    );

    assert_eq!(
        site.request_paths(),
        vec![
            "/articles/9000001".to_string(),
            "/viewer?articleId=9000001&page=1".to_string(),
            "/cdn/9000001/a1.webp".to_string(),
            "/cdn/9000001/b2.jpg".to_string(),
            "/cdn/9000001/c3.png".to_string(),
        ],
        "documents come from the configured site base and Slides are fetched in Slide Sequence order"
    );
}

#[tokio::test]
async fn expands_slide_filename_padding_for_a_thousand_slides() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let site = &harness.site;
    let mut article = TestArticle::new(9001000);
    article.title = "Thousand Slides".to_string();
    for index in 1..=1000u32 {
        let path = format!("/cdn/9001000/{index}.webp");
        site.serve(
            &path,
            TestResponse::bytes(format!("slide-bytes-{index}").into_bytes()),
        );
        article.slide_urls.push(site.url(&path));
    }
    site.publish(&article);

    let submitted = harness
        .engine
        .submit_article_url(&site.url("/articles/9001000"))
        .await
        .expect("submit Article URL");
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.completed, 1000);
    assert_eq!(job.progress.total, Some(1000));
    assert!(job.error.is_none());

    let folder = job.output_folder.expect("output folder");
    let names = list_dir_sorted(&folder);
    assert_eq!(names.len(), 1000);
    assert_eq!(names[0], "0001.webp");
    assert_eq!(names[1], "0002.webp");
    assert_eq!(names[998], "0999.webp");
    assert_eq!(names[999], "1000.webp");
    assert_eq!(
        std::fs::read(folder.join("0001.webp")).unwrap(),
        b"slide-bytes-1"
    );
    assert_eq!(
        std::fs::read(folder.join("1000.webp")).unwrap(),
        b"slide-bytes-1000"
    );
}

#[tokio::test]
async fn keeps_three_digit_padding_below_one_thousand_slides() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let site = &harness.site;
    let mut article = TestArticle::new(9000999);
    article.title = "Nine Hundred Ninety-Nine Slides".to_string();
    for index in 1..=999u32 {
        let path = format!("/cdn/9000999/{index}.webp");
        site.serve(
            &path,
            TestResponse::bytes(format!("slide-{index}").into_bytes()),
        );
        article.slide_urls.push(site.url(&path));
    }
    site.publish(&article);

    let submitted = harness
        .engine
        .submit_article_url(&site.url("/articles/9000999"))
        .await
        .expect("submit Article URL");
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.completed, 999);
    assert_eq!(job.progress.total, Some(999));

    let folder = job.output_folder.expect("output folder");
    let names = list_dir_sorted(&folder);
    assert_eq!(names.len(), 999);
    assert_eq!(names[0], "001.webp");
    assert_eq!(names[998], "999.webp");
}

#[tokio::test]
async fn renews_clearance_once_when_a_request_is_challenged() {
    for target in ["article", "viewer", "slide"] {
        let harness = EngineHarness::start(ClearanceOutcome::Renewed).await;
        let article_id = 9_400_001;
        let slide_path = format!("/cdn/{article_id}/1.webp");
        harness
            .site
            .serve(&slide_path, TestResponse::bytes(vec![0xAA, 0xBB]));
        let mut article = TestArticle::new(article_id);
        article.slide_urls = vec![harness.site.url(&slide_path)];
        harness.site.publish(&article);
        let challenged_path = match target {
            "article" => format!("/articles/{article_id}"),
            "viewer" => format!("/viewer?articleId={article_id}&page=1"),
            "slide" => slide_path.clone(),
            other => unreachable!("unexpected target {other}"),
        };
        harness.site.challenge_path_next(&challenged_path, 1);

        let submitted = harness
            .engine
            .submit_article_url(&harness.site.url(&format!("/articles/{article_id}")))
            .await
            .expect("submit Article URL");
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;

        assert_eq!(
            job.status,
            JobStatus::Completed,
            "{target}: {:?}",
            job.error
        );
        assert_eq!(
            harness.clearance.calls(),
            1,
            "{target}: clearance should be requested once"
        );
        let challenged_requests = harness
            .site
            .request_paths()
            .iter()
            .filter(|path| path.as_str() == challenged_path)
            .count();
        assert_eq!(
            challenged_requests, 2,
            "{target}: the challenged request should be retried once"
        );
        let folder = job.output_folder.expect("output folder");
        assert_eq!(
            std::fs::read(folder.join("001.webp")).unwrap(),
            vec![0xAA, 0xBB]
        );
    }
}

#[tokio::test]
async fn reports_clearance_refusal_without_retrying_or_downloading() {
    for (outcome, expected_code, expected_word) in [
        (
            ClearanceOutcome::Dismissed,
            "clearance_rejected",
            "dismissed",
        ),
        (
            ClearanceOutcome::Unavailable,
            "clearance_unavailable",
            "unavailable",
        ),
    ] {
        let harness = EngineHarness::start(outcome).await;
        let article_id = 9_500_001;
        let slide_path = format!("/cdn/{article_id}/1.webp");
        harness
            .site
            .serve(&slide_path, TestResponse::bytes(vec![1, 2, 3]));
        let mut article = TestArticle::new(article_id);
        article.slide_urls = vec![harness.site.url(&slide_path)];
        harness.site.publish(&article);
        let article_path = format!("/articles/{article_id}");
        harness.site.challenge_path_next(&article_path, 1);

        let submitted = harness
            .engine
            .submit_article_url(&harness.site.url(&article_path))
            .await
            .expect("submit Article URL");
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;

        assert_eq!(job.status, JobStatus::Failed);
        let error = job.error.expect("explicit job failure");
        assert_eq!(error.code, expected_code);
        let lower = error.message.to_lowercase();
        assert!(
            lower.contains("clearance"),
            "message should mention Clearance: {}",
            error.message
        );
        assert!(
            lower.contains(expected_word),
            "message should explain refusal: {}",
            error.message
        );
        assert_eq!(harness.clearance.calls(), 1);
        assert_eq!(
            harness.site.request_paths(),
            vec![article_path],
            "a refused challenge must not be retried or followed by Slide downloads"
        );
        assert!(job.metadata.is_none());
        assert!(job.output_folder.is_none());
        assert_eq!(job.progress.total, None);
        assert_eq!(job.progress.completed, 0);
        assert!(!harness.download_root().exists());
    }
}

#[tokio::test]
async fn honors_absolute_slide_urls_on_another_origin() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let slides_site = TestSite::start().await;
    let article_id = 9_600_001;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    let slide_url = slides_site.url(&slide_path);
    slides_site.serve(
        &slide_path,
        TestResponse::bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]),
    );

    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![slide_url];
    harness.site.publish(&article);

    let submitted = harness
        .engine
        .submit_article_url(&harness.site.url(&format!("/articles/{article_id}")))
        .await
        .expect("submit Article URL");
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(
        harness.site.request_paths(),
        vec![
            format!("/articles/{article_id}"),
            format!("/viewer?articleId={article_id}&page=1"),
        ],
        "the configured site base must only serve documents"
    );
    assert_eq!(slides_site.request_paths(), vec![slide_path]);
    let folder = job.output_folder.expect("output folder");
    assert_eq!(
        std::fs::read(folder.join("001.webp")).unwrap(),
        vec![0xDE, 0xAD, 0xBE, 0xEF]
    );
}

#[tokio::test]
async fn reports_missing_article_and_plain_forbidden_without_asking_for_clearance() {
    let harness = EngineHarness::start(ClearanceOutcome::Renewed).await;
    let submitted = harness
        .engine
        .submit_article_url(&harness.site.url("/articles/9999999"))
        .await
        .expect("submit Article URL");
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, "not_found");
    assert!(error.message.contains("404"), "{}", error.message);
    assert!(job.metadata.is_none());
    assert!(job.output_folder.is_none());
    assert_eq!(harness.clearance.calls(), 0);
    assert_eq!(
        harness.site.request_paths(),
        vec!["/articles/9999999".to_string()]
    );

    let harness = EngineHarness::start(ClearanceOutcome::Renewed).await;
    harness
        .site
        .serve("/articles/9999998", TestResponse::status(403));
    let submitted = harness
        .engine
        .submit_article_url(&harness.site.url("/articles/9999998"))
        .await
        .expect("submit Article URL");
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, "access_denied");
    assert!(error.message.contains("403"), "{}", error.message);
    assert_eq!(
        harness.clearance.calls(),
        0,
        "a plain HTTP 403 without cf-mitigated: challenge must not invoke the ClearanceProvider"
    );
    assert_eq!(
        harness.site.request_paths(),
        vec!["/articles/9999998".to_string()]
    );
}

#[tokio::test]
async fn fails_the_download_job_when_a_slide_response_fails() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let article_id = 9_700_001;
    let first = format!("/cdn/{article_id}/1.webp");
    let second = format!("/cdn/{article_id}/2.webp");
    harness
        .site
        .serve(&first, TestResponse::bytes(vec![1, 2, 3]));
    harness.site.serve(&second, TestResponse::status(500));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&first), harness.site.url(&second)];
    harness.site.publish(&article);

    let rx = harness.engine.subscribe();
    let submitted = harness
        .engine
        .submit_article_url(&harness.site.url(&format!("/articles/{article_id}")))
        .await
        .expect("submit Article URL");
    let (job, seen) = collect_states_until_terminal(rx, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Failed);
    assert!(
        seen.iter()
            .all(|(_, state)| state.status != JobStatus::Completed),
        "a failed Download Job must never be reported as Completed"
    );
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, "http_error");
    assert!(error.message.contains("500"), "{}", error.message);
    assert_eq!(job.progress.completed, 1);
    assert_eq!(job.progress.total, Some(2));
    let folder = job.output_folder.expect("output folder recorded");
    assert_eq!(list_dir_sorted(&folder), vec!["001.webp"]);
    assert_eq!(
        std::fs::read(folder.join("001.webp")).unwrap(),
        vec![1, 2, 3]
    );
}

#[tokio::test]
async fn fails_explicitly_when_the_viewer_has_no_slide_sequence() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let cases = [
        (
            "no Flight payload",
            "<!DOCTYPE html><html><body><main>No Flight data here.</main></body></html>"
                .to_string(),
        ),
        (
            "Flight object without slides",
            viewer_html_with_payload("a:{\"articleId\":\"9300002\"}"),
        ),
        (
            "empty slides array",
            viewer_html_with_payload("a:{\"articleId\":\"9300003\",\"slides\":[]}"),
        ),
    ];

    for (index, (label, viewer_html)) in cases.into_iter().enumerate() {
        let article_id = 9_300_001 + index as u64;
        harness.site.serve_html(
            &format!("/articles/{article_id}"),
            TestArticle::new(article_id).article_html(),
        );
        harness.site.serve_html(
            &format!("/viewer?articleId={article_id}&page=1"),
            viewer_html,
        );
        let submitted = harness
            .engine
            .submit_article_url(&harness.site.url(&format!("/articles/{article_id}")))
            .await
            .expect("submit Article URL");
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;

        assert_eq!(job.status, JobStatus::Failed, "{label}");
        let error = job.error.expect("explicit viewer failure");
        assert_eq!(error.code, "site_layout_changed", "{label}: {error:?}");
        assert!(
            error.message.contains("Slide Sequence"),
            "{label}: message should name the Slide Sequence: {}",
            error.message
        );
        assert!(
            job.output_folder.is_none(),
            "{label}: no folder before the Slide Sequence is known"
        );
        assert_eq!(job.progress.completed, 0);
        assert_eq!(job.progress.total, None);
        assert!(
            job.metadata.is_some(),
            "{label}: parsed metadata should be retained on failure"
        );
    }
    assert!(
        !harness.download_root().exists(),
        "no output folder should be created when the Slide Sequence is missing"
    );
}

#[tokio::test]
async fn rejects_input_that_is_not_one_article_url() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let base = harness.site.base_url().clone();
    let cases = [
        String::new(),
        "   ".to_string(),
        "not a url".to_string(),
        format!("{base}viewer?articleId=9000001&page=1"),
        "https://example.com/articles/9000001".to_string(),
        format!("{base}articles/9000001\n{base}articles/9000002"),
        format!("{base}articles/not-a-number"),
        format!("{base}tags/123"),
        format!("{base}articles/0"),
    ];

    for case in &cases {
        let result = harness.engine.submit_article_url(case).await;
        assert!(result.is_err(), "should reject input {case:?}");
        let message = result.expect_err("rejected input").to_string();
        assert!(
            message.to_lowercase().contains("article"),
            "rejection of {case:?} should mention the Article URL: {message}"
        );
    }
    assert!(
        harness.engine.snapshot().jobs.is_empty(),
        "rejected input must not create a Download Job"
    );
    assert!(
        harness.site.request_paths().is_empty(),
        "rejected input must not touch the network"
    );
}
