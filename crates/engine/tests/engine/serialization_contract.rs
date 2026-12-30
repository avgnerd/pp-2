use crate::support::{
    submit_one_article, wait_for_terminal, EngineHarness, TestArticle, TestResponse, VALID_PNG,
    VALID_WEBP,
};
use hentaipaw_engine::{
    CompletedHistoryRecord, DuplicateReason, EngineError, ErrorCode, JobProgress, JobProgressEntry,
    JobProgressUpdate, JobStatus, Language, ListingCandidate, ListingKind, ListingPage,
    ListingSelection, OutputMode, Settings, Url,
};
use serde_json::json;
use std::path::PathBuf;

/// Tauri `add_listing_selection` 명령이 받는 본문 모양.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
struct AddListingSelectionPayload {
    articles: Vec<ListingSelection>,
}

/// Tauri 명령과 `jobs-changed` 이벤트가 UI에 노출하는 camelCase JSON 계약을
/// 고정한다. 스냅샷에는 완료된 Download Job과 **Slide** 일부만 받은 뒤 실패한
/// Download Job이 들어 있다. 실패한 작업의 `outputFolder`는 `null`이어야 한다.
#[tokio::test]
async fn serializes_the_ui_snapshot_contract_with_a_completed_and_a_failed_job() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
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

    let submitted = submit_one_article(
        &harness.engine,
        &site.url(&format!("/articles/{completed_id}")),
    )
    .await;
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

    let submitted = submit_one_article(
        &harness.engine,
        &site.url(&format!("/articles/{failed_id}")),
    )
    .await;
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
    assert_eq!(completed["id"], completed_job.id);
    assert_eq!(completed["articleId"], completed_id);
    assert_eq!(
        completed["sourceUrl"],
        site.url(&format!("/articles/{completed_id}"))
    );
    assert_eq!(completed["status"], "completed");
    assert_eq!(completed["isReplacement"], false);
    assert_eq!(
        completed["progress"],
        json!({"completed": 2, "total": 2, "bytesPerSecond": null})
    );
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
    assert_eq!(
        completed["outputArchive"],
        json!(null),
        "a folder-only completion reports no output archive"
    );

    let failed = &jobs[1];
    assert_eq!(failed["id"], failed_job.id);
    assert_eq!(failed["articleId"], failed_id);
    assert_eq!(failed["status"], "failed");
    assert_eq!(failed["isReplacement"], false);
    assert_eq!(
        failed["progress"],
        json!({"completed": 1, "total": 2, "bytesPerSecond": null})
    );
    assert_eq!(
        failed["metadata"]["language"],
        json!({"kind": "unrecognized", "name": "Klingon"})
    );
    assert_eq!(
        failed["outputFolder"],
        json!(null),
        "실패한 Download Job은 최종 폴더가 생겼더라도 outputFolder가 null이어야 한다"
    );
    assert_eq!(
        failed["outputArchive"],
        json!(null),
        "실패한 Download Job의 outputArchive는 null이어야 한다"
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
    assert_eq!(top_level_keys, vec!["hold", "jobs", "revision"]);
    assert_eq!(json["hold"], json!(null));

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
            "isReplacement",
            "metadata",
            "outputArchive",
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
    harness.engine.shutdown().await;
}

#[test]
fn serializes_every_status_and_language_variant_in_the_ui_contract() {
    for (status, expected) in [
        (JobStatus::Queued, "queued"),
        (JobStatus::Resolving, "resolving"),
        (JobStatus::Downloading, "downloading"),
        (JobStatus::Paused, "paused"),
        (JobStatus::Completed, "completed"),
        (JobStatus::Failed, "failed"),
        (JobStatus::Cancelled, "cancelled"),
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
        (ErrorCode::ArticleChanged, "article_changed"),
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
        (
            ErrorCode::ReplacementBackupRemaining,
            "replacement_backup_remaining",
        ),
        (ErrorCode::ReplacementFailed, "replacement_failed"),
        (ErrorCode::TrashUnavailable, "trash_unavailable"),
        (ErrorCode::SharedOutputPath, "shared_output_path"),
        (ErrorCode::OutputPathIsLink, "output_path_is_link"),
        (
            ErrorCode::OutputInUseByReplacement,
            "output_in_use_by_replacement",
        ),
        (ErrorCode::OutputMissing, "output_missing"),
    ] {
        assert_eq!(
            serde_json::to_value(code).expect("serialize error code"),
            expected
        );
    }
}

#[tokio::test]
async fn serializes_the_submission_result_contract() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let article_id = 9_810_010u64;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![site.url(&slide_path)];
    site.publish(&article);

    let input = format!(
        "{article} {viewer}\n{tag} {search}",
        article = site.url(&format!("/articles/{article_id}")),
        viewer = site.url(&format!("/viewer?articleId={article_id}&page=2")),
        tag = site.url("/tags/100003?page=2&type=popular"),
        search = site.url("/articles/search?keyword=full+color&type=popular"),
    );
    let result = harness
        .engine
        .submit_text(&input)
        .await
        .expect("submit text");
    let job_id = result.added.first().expect("one added job").job_id.clone();
    let json = serde_json::to_value(&result).expect("serialize SubmissionResult");

    let mut top_level_keys = json
        .as_object()
        .expect("submission result object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    top_level_keys.sort_unstable();
    assert_eq!(
        top_level_keys,
        vec![
            "added",
            "alreadyDownloaded",
            "duplicates",
            "listings",
            "snapshot"
        ]
    );
    assert_eq!(
        json["added"],
        json!([{"jobId": job_id, "articleId": article_id}])
    );
    assert_eq!(
        json["duplicates"],
        json!([{"articleId": article_id, "reason": "repeated_in_submission"}])
    );
    assert_eq!(json["alreadyDownloaded"], json!([]));
    assert_eq!(
        json["listings"],
        json!([
            {"kind": "tag", "url": site.url("/tags/100003?page=2&type=popular")},
            {
                "kind": "search",
                "url": site.url("/articles/search?keyword=full+color&type=popular")
            }
        ])
    );
    assert_eq!(json["snapshot"]["jobs"][0]["id"], job_id);
    assert_eq!(json["snapshot"]["jobs"][0]["articleId"], article_id);
    assert_eq!(
        json["snapshot"]["jobs"][0]["status"], "resolving",
        "the returned snapshot already claims the first active slot"
    );

    let mut added_keys = json["added"][0]
        .as_object()
        .expect("added entry object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    added_keys.sort_unstable();
    assert_eq!(added_keys, vec!["articleId", "jobId"]);

    let mut duplicate_keys = json["duplicates"][0]
        .as_object()
        .expect("duplicate entry object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    duplicate_keys.sort_unstable();
    assert_eq!(duplicate_keys, vec!["articleId", "reason"]);

    let mut listing_keys = json["listings"][0]
        .as_object()
        .expect("listing entry object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    listing_keys.sort_unstable();
    assert_eq!(listing_keys, vec!["kind", "url"]);

    wait_for_terminal(&harness.engine, &job_id).await;
    harness.engine.shutdown().await;
}

/// 대기열 보류의 UI 계약. 스냅샷에는 언제나 `hold`가 있고, 값은 `null` 또는
/// 두 보류 중 하나다. 보류의 종류와 `rejected`만 직렬화하며 내부 필드는 내보내지 않는다.
#[test]
fn serializes_every_queue_hold_variant_in_the_ui_contract() {
    use hentaipaw_engine::{EngineSnapshot, QueueHold};

    assert_eq!(
        serde_json::to_value(QueueHold::ClearanceRequired { rejected: false })
            .expect("serialize clearanceRequired hold"),
        json!({"kind": "clearanceRequired", "rejected": false})
    );
    assert_eq!(
        serde_json::to_value(QueueHold::ClearanceRequired { rejected: true })
            .expect("serialize rejected clearance hold"),
        json!({"kind": "clearanceRequired", "rejected": true})
    );
    assert_eq!(
        serde_json::to_value(QueueHold::NetworkBlocked).expect("serialize networkBlocked hold"),
        json!({"kind": "networkBlocked"})
    );

    for hold in [
        None,
        Some(QueueHold::ClearanceRequired { rejected: false }),
        Some(QueueHold::ClearanceRequired { rejected: true }),
        Some(QueueHold::NetworkBlocked),
    ] {
        let snapshot = EngineSnapshot {
            revision: 7,
            jobs: Vec::new(),
            hold,
        };
        let json = serde_json::to_value(&snapshot).expect("serialize snapshot with hold");
        assert_eq!(json["revision"], 7);
        assert_eq!(json["jobs"], json!([]));
        assert_eq!(
            json["hold"],
            match hold {
                None => json!(null),
                Some(hold @ QueueHold::ClearanceRequired { .. }) => {
                    serde_json::to_value(hold).expect("hold JSON")
                }
                Some(QueueHold::NetworkBlocked) => json!({"kind": "networkBlocked"}),
            }
        );
    }
}

#[test]
fn serializes_every_listing_kind_and_duplicate_reason() {
    for (kind, expected) in [
        (ListingKind::Artist, "artist"),
        (ListingKind::Tag, "tag"),
        (ListingKind::Parody, "parody"),
        (ListingKind::Group, "group"),
        (ListingKind::Character, "character"),
        (ListingKind::Category, "category"),
        (ListingKind::Search, "search"),
        (ListingKind::Rank, "rank"),
        (ListingKind::Home, "home"),
    ] {
        assert_eq!(
            serde_json::to_value(kind).expect("serialize listing kind"),
            expected
        );
    }
    for (reason, expected) in [
        (
            DuplicateReason::RepeatedInSubmission,
            "repeated_in_submission",
        ),
        (DuplicateReason::AlreadyActive, "already_active"),
    ] {
        assert_eq!(
            serde_json::to_value(reason).expect("serialize duplicate reason"),
            expected
        );
    }
}

/// `load_listing` 명령과 선택 창이 쓰는 **Listing** 문서 계약. 정확한 camelCase
/// 키와 `Language` 세 모양, `ListingKind` 값을 고정한다.
#[test]
fn serializes_the_listing_page_and_candidate_contract() {
    let page = ListingPage {
        kind: ListingKind::Artist,
        url: "https://hentaipaw.com/artists/100001?page=2".to_string(),
        candidates: vec![
            ListingCandidate {
                article_id: 9_100_001,
                title: "示例作品 16".to_string(),
                language: Language::Mapped {
                    name: "中文".to_string(),
                    code: "zh".to_string(),
                },
                completed: true,
                active: false,
            },
            ListingCandidate {
                article_id: 9_100_002,
                title: "알 수 없는 작품".to_string(),
                language: Language::Unrecognized {
                    name: "Klingon".to_string(),
                },
                completed: false,
                active: true,
            },
            ListingCandidate {
                article_id: 9_100_003,
                title: "국기 없는 작품".to_string(),
                language: Language::Missing,
                completed: false,
                active: false,
            },
        ],
    };

    let json = serde_json::to_value(&page).expect("직렬화한 ListingPage");
    assert_eq!(
        json,
        json!({
            "kind": "artist",
            "url": "https://hentaipaw.com/artists/100001?page=2",
            "candidates": [
                {
                    "articleId": 9_100_001,
                    "title": "示例作品 16",
                    "language": {"kind": "mapped", "name": "中文", "code": "zh"},
                    "completed": true,
                    "active": false,
                },
                {
                    "articleId": 9_100_002,
                    "title": "알 수 없는 작품",
                    "language": {"kind": "unrecognized", "name": "Klingon"},
                    "completed": false,
                    "active": true,
                },
                {
                    "articleId": 9_100_003,
                    "title": "국기 없는 작품",
                    "language": {"kind": "missing"},
                    "completed": false,
                    "active": false,
                },
            ],
        })
    );

    let mut page_keys = json
        .as_object()
        .expect("ListingPage object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    page_keys.sort_unstable();
    assert_eq!(page_keys, vec!["candidates", "kind", "url"]);

    for candidate in json["candidates"].as_array().expect("candidates array") {
        let mut keys = candidate
            .as_object()
            .expect("ListingCandidate object")
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec!["active", "articleId", "completed", "language", "title"]
        );
    }

    let mut mapped_keys = json["candidates"][0]["language"]
        .as_object()
        .expect("mapped language object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    mapped_keys.sort_unstable();
    assert_eq!(mapped_keys, vec!["code", "kind", "name"]);
    let mut unrecognized_keys = json["candidates"][1]["language"]
        .as_object()
        .expect("unrecognized language object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    unrecognized_keys.sort_unstable();
    assert_eq!(unrecognized_keys, vec!["kind", "name"]);
    assert_eq!(
        json["candidates"][2]["language"],
        json!({"kind": "missing"})
    );

    let parsed: ListingPage = serde_json::from_value(json.clone()).expect("ListingPage 역직렬화");
    assert_eq!(parsed, page);
    assert_eq!(serde_json::to_value(&parsed).expect("다시 직렬화"), json);

    for kind in [
        ListingKind::Artist,
        ListingKind::Tag,
        ListingKind::Parody,
        ListingKind::Group,
        ListingKind::Character,
        ListingKind::Category,
        ListingKind::Search,
        ListingKind::Rank,
        ListingKind::Home,
    ] {
        let with_kind = ListingPage {
            kind,
            url: "https://hentaipaw.com/".to_string(),
            candidates: Vec::new(),
        };
        let serialized = serde_json::to_value(&with_kind).expect("ListingKind 직렬화");
        assert_eq!(
            serialized["kind"],
            serde_json::to_value(kind).expect("kind")
        );
        assert_eq!(
            serde_json::from_value::<ListingPage>(serialized).expect("ListingKind 역직렬화"),
            with_kind
        );
    }

    for malformed in [
        json!({
            "kind": "artist",
            "url": "https://hentaipaw.com/artists/100001",
        }),
        json!({
            "kind": "artist",
            "link": "https://hentaipaw.com/artists/100001",
            "candidates": [],
        }),
    ] {
        assert!(
            serde_json::from_value::<ListingPage>(malformed).is_err(),
            "ListingPage 필수 필드가 빠지거나 이름이 다르면 거부해야 한다"
        );
    }
    for malformed in [
        json!({
            "articleId": 1,
            "title": "제목",
            "language": {"kind": "missing"},
            "completed": false,
        }),
        json!({
            "article_id": 1,
            "title": "제목",
            "language": {"kind": "missing"},
            "completed": false,
            "active": false,
        }),
        json!({
            "articleId": 1,
            "title": "제목",
            "language": {"kind": "mapped", "name": "한국어"},
            "completed": false,
            "active": false,
        }),
    ] {
        assert!(
            serde_json::from_value::<ListingCandidate>(malformed).is_err(),
            "ListingCandidate 필수 필드가 빠지거나 이름이 다르면 거부해야 한다"
        );
    }
}

/// `ListingSelection`과 `add_listing_selection`의 `articles` 배열 페이로드 계약.
#[test]
fn deserializes_and_serializes_listing_selection_and_articles_payload() {
    let selection = ListingSelection {
        article_id: 123,
        redownload: true,
    };
    let json = serde_json::to_value(selection).expect("직렬화한 ListingSelection");
    assert_eq!(json, json!({"articleId": 123, "redownload": true}));
    let parsed: ListingSelection =
        serde_json::from_value(json!({"articleId": 123, "redownload": true}))
            .expect("ListingSelection 역직렬화");
    assert_eq!(parsed, selection);

    let payload = json!({
        "articles": [
            {"articleId": 1, "redownload": false},
            {"articleId": 2, "redownload": true},
        ]
    });
    let parsed_payload: AddListingSelectionPayload =
        serde_json::from_value(payload.clone()).expect("articles 배열 페이로드 역직렬화");
    assert_eq!(
        parsed_payload.articles,
        vec![
            ListingSelection {
                article_id: 1,
                redownload: false,
            },
            ListingSelection {
                article_id: 2,
                redownload: true,
            },
        ]
    );
    assert_eq!(
        serde_json::to_value(&parsed_payload).expect("articles 배열 페이로드 직렬화"),
        payload
    );
    assert_eq!(
        serde_json::from_value::<Vec<ListingSelection>>(payload["articles"].clone())
            .expect("articles 배열만 Vec<ListingSelection>으로 역직렬화"),
        parsed_payload.articles
    );

    for malformed in [
        json!({"articleId": 123}),
        json!({"article_id": 123, "redownload": true}),
    ] {
        assert!(
            serde_json::from_value::<ListingSelection>(malformed).is_err(),
            "필수 필드가 빠지거나 snake_case면 거부해야 한다"
        );
    }
    assert!(
        serde_json::from_value::<AddListingSelectionPayload>(json!({
            "articles": [{"articleId": 1}]
        }))
        .is_err(),
        "articles 항목에 redownload가 없으면 거부해야 한다"
    );
}

/// `add_listing_selection`의 결과가 기존 `SubmissionResult` 계약을 그대로 쓰는지
/// 확인한다. 빈 선택만 넘겨 Listing 문서 파싱은 이 파일에서 다루지 않는다.
#[tokio::test]
async fn add_listing_selection_returns_the_existing_submission_result_contract() {
    let harness = EngineHarness::start().await;
    let result = harness
        .engine
        .add_listing_selection(Vec::<ListingSelection>::new())
        .await
        .expect("빈 Listing 선택은 정상 결과다");
    let json = serde_json::to_value(&result).expect("serialize SubmissionResult");

    let mut keys = json
        .as_object()
        .expect("submission result object")
        .keys()
        .map(String::as_str)
        .collect::<Vec<_>>();
    keys.sort_unstable();
    assert_eq!(
        keys,
        vec![
            "added",
            "alreadyDownloaded",
            "duplicates",
            "listings",
            "snapshot"
        ]
    );
    assert_eq!(json["added"], json!([]));
    assert_eq!(json["alreadyDownloaded"], json!([]));
    assert_eq!(json["duplicates"], json!([]));
    assert_eq!(json["listings"], json!([]));
    assert_eq!(json["snapshot"]["revision"], 0);
    assert_eq!(json["snapshot"]["jobs"], json!([]));
    assert_eq!(json["snapshot"]["hold"], json!(null));

    harness.engine.shutdown().await;
}

/// **Output Mode**와 그 결과물 경로가 UI·완료 기록 계약에서 쓰는 이름과 null
/// 규칙을 고정한다.
#[test]
fn serializes_output_mode_settings_and_completed_history_output_contract() {
    for (mode, expected) in [
        (OutputMode::Folder, "folder"),
        (OutputMode::Cbz, "cbz"),
        (OutputMode::FolderAndCbz, "folderAndCbz"),
    ] {
        assert_eq!(
            serde_json::to_value(mode).expect("serialize Output Mode"),
            expected
        );
    }
    assert_eq!(
        OutputMode::default(),
        OutputMode::Folder,
        "the default Output Mode is folder only"
    );

    let settings = Settings {
        download_root: PathBuf::from(r"C:\Downloads\HentaiPaw Downloader"),
        metadata_sidecars: true,
        output_template: "[{artist}] {title} ({id})".to_string(),
        output_mode: OutputMode::FolderAndCbz,
    };
    let settings_json = serde_json::to_value(&settings).expect("serialize Settings");
    assert_eq!(
        settings_json,
        json!({
            "downloadRoot": r"C:\Downloads\HentaiPaw Downloader",
            "metadataSidecars": true,
            "outputTemplate": "[{artist}] {title} ({id})",
            "outputMode": "folderAndCbz",
        })
    );
    let parsed: Settings = serde_json::from_value(settings_json).expect("deserialize Settings");
    assert_eq!(parsed, settings);
    assert!(
        serde_json::from_value::<Settings>(json!({
            "downloadRoot": r"C:\Downloads\HentaiPaw Downloader",
            "metadataSidecars": true,
            "outputTemplate": "[{artist}] {title} ({id})",
        }))
        .is_err(),
        "outputMode is part of the Settings payload; a missing value must be rejected"
    );

    let record =
        |output_folder: Option<&str>, output_archive: Option<&str>| CompletedHistoryRecord {
            article_id: 42,
            title: "Output Contract".to_string(),
            source_url: Url::parse("https://hentaipaw.com/articles/42").expect("valid Article URL"),
            output_folder: output_folder.map(PathBuf::from),
            output_archive: output_archive.map(PathBuf::from),
            slide_count: 3,
            completed_at: time::OffsetDateTime::from_unix_timestamp(1_700_000_000)
                .expect("valid timestamp"),
        };
    for (output_folder, output_archive) in [
        (Some(r"C:\out\42"), None),
        (None, Some(r"C:\out\42.cbz")),
        (Some(r"C:\out\42"), Some(r"C:\out\42.cbz")),
    ] {
        let json = serde_json::to_value(record(output_folder, output_archive))
            .expect("serialize Completed History record");
        let mut keys = json
            .as_object()
            .expect("history record object")
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec![
                "articleId",
                "completedAt",
                "outputArchive",
                "outputFolder",
                "slideCount",
                "sourceUrl",
                "title",
            ]
        );
        assert_eq!(
            json["outputFolder"],
            output_folder.map_or(json!(null), |path| json!(path))
        );
        assert_eq!(
            json["outputArchive"],
            output_archive.map_or(json!(null), |path| json!(path))
        );
    }
}

/// 진행률 갱신의 UI 계약. `jobs-progress` 이벤트 본문은 전체 상태가 아니라 바뀐
/// 작업의 절댓값만 싣고, `baseRevision`과 `revision`으로 앞선 갱신과 이어진다.
#[test]
fn serializes_the_job_progress_update_contract() {
    let update = JobProgressUpdate {
        base_revision: 4,
        revision: 5,
        jobs: vec![
            JobProgressEntry {
                id: "job-1".to_string(),
                progress: JobProgress {
                    completed: 2,
                    total: Some(3),
                    bytes_per_second: Some(1024),
                },
            },
            JobProgressEntry {
                id: "job-2".to_string(),
                progress: JobProgress {
                    completed: 0,
                    total: None,
                    bytes_per_second: None,
                },
            },
        ],
    };
    let json = serde_json::to_value(&update).expect("serialize JobProgressUpdate");
    assert_eq!(
        json,
        json!({
            "baseRevision": 4,
            "revision": 5,
            "jobs": [
                {
                    "id": "job-1",
                    "progress": {"completed": 2, "total": 3, "bytesPerSecond": 1024}
                },
                {
                    "id": "job-2",
                    "progress": {"completed": 0, "total": null, "bytesPerSecond": null}
                }
            ]
        })
    );
}

/// 결과물을 열 수 없을 때의 `output_missing` 오류 계약. 기록된 경로가 있으면
/// `path`를 함께 싣고, 없는 작업이나 기록 자체가 없으면 `path`를 생략한다.
#[test]
fn serializes_output_missing_error_with_and_without_a_path() {
    let with_path = EngineError {
        code: ErrorCode::OutputMissing,
        message: "The recorded output is missing.".to_string(),
        status: None,
        path: Some(r"C:\Downloads\HentaiPaw Downloader\42".to_string()),
        retry_after_seconds: None,
        slide_index: None,
    };
    let json = serde_json::to_value(&with_path).expect("serialize output_missing with path");
    assert_eq!(
        json,
        json!({
            "code": "output_missing",
            "message": "The recorded output is missing.",
            "path": r"C:\Downloads\HentaiPaw Downloader\42",
        })
    );

    let without_path = EngineError {
        code: ErrorCode::OutputMissing,
        message: "The Download Job has no recorded output.".to_string(),
        status: None,
        path: None,
        retry_after_seconds: None,
        slide_index: None,
    };
    let json = serde_json::to_value(&without_path).expect("serialize output_missing without path");
    assert_eq!(
        json,
        json!({
            "code": "output_missing",
            "message": "The Download Job has no recorded output.",
        })
    );
}
