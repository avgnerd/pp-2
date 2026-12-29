use std::time::Duration;

use crate::support::{
    collect_states_until_terminal, install_verified_session, list_dir_sorted, request_count,
    slide_facts, staging_folder, submit_one_article, track_snapshots, viewer_html_with_payload,
    wait_for_hold, wait_for_terminal, EngineHarness, RawBodyServer, TestArticle, TestResponse,
    TestSite, VALID_AVIF, VALID_GIF, VALID_JPEG, VALID_PNG, VALID_WEBP,
};
use hentaipaw_engine::{ErrorCode, JobStatus, Language, QueueHold, TagRef, Url};
use serde_json::json;

#[tokio::test]
async fn downloads_every_slide_byte_for_byte_and_reports_progress() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let slide_paths = [
        "/cdn/9000001/a1.webp",
        "/cdn/9000001/b2.jpg",
        "/cdn/9000001/c3.png",
    ];
    let slide_bytes: [&[u8]; 3] = [VALID_WEBP, VALID_JPEG, VALID_PNG];
    for (path, bytes) in slide_paths.iter().zip(slide_bytes) {
        site.serve(path, TestResponse::bytes(bytes.to_vec()));
    }
    let mut gates = slide_paths
        .iter()
        .map(|path| Some(site.hold_response(path)))
        .collect::<Vec<_>>();
    let slide_urls = slide_paths
        .iter()
        .map(|path| site.url(path))
        .collect::<Vec<_>>();

    let mut article = TestArticle::new(9000001);
    article.title = "  Sample Article: \"A & B\"  ".to_string();
    article.artists = vec![(44557, "  Sample   Artist  ".to_string())];
    article.groups = vec![(1201, "  Sample   Group  ".to_string())];
    article.parodies = vec![(2807, "sample parody".to_string())];
    article.characters = vec![(3301, "Sample Character".to_string())];
    article.tags = vec![
        (165, "sample tag 43".to_string()),
        (181, "sample tag 44".to_string()),
    ];
    article.language = Some("中文".to_string());
    article.category = Some((1, "Hentai CG".to_string()));
    article.cover_url = site.url("/cdn/9000001/thumbnails/cover.webp");
    article.slide_urls = slide_urls.clone();
    site.publish(&article);

    // 진행률만 바뀐 갱신은 subscribe()로 오지 않으므로 모든 갱신을 순서대로
    // 적용하는 SnapshotTracker로 중간 진행률을 관찰한다.
    let (mut tracker, mut updates) = track_snapshots(&harness.engine);
    let submitted = submit_one_article(&harness.engine, &site.url("/articles/9000001")).await;
    assert_eq!(submitted.article_id, 9000001);
    assert_eq!(submitted.source_url.as_str(), site.url("/articles/9000001"));

    let mut released = 0usize;
    let mut seen = Vec::new();
    let mut last_revision = None;
    let job = loop {
        let snapshot = tracker.snapshot.clone();
        if last_revision != Some(snapshot.revision) {
            last_revision = Some(snapshot.revision);
            if let Some(job) = snapshot.jobs.iter().find(|job| job.id == submitted.id) {
                seen.push((snapshot.revision, job.clone()));
                if job.status == JobStatus::Downloading && job.progress.total == Some(3) {
                    let expected = match released {
                        0 => Some(0),
                        1 => Some(1),
                        2 => Some(2),
                        _ => None,
                    };
                    if let Some(completed) = expected {
                        if job.progress.completed == completed {
                            if let Some(gate) = gates[completed as usize].take() {
                                gate.release();
                                released += 1;
                            }
                        }
                    }
                }
                if job.status.is_terminal() {
                    break job.clone();
                }
            }
        }
        let advanced = tokio::time::timeout(
            Duration::from_secs(10),
            tracker.next(&harness.engine, &mut updates),
        )
        .await
        .expect("timed out waiting for an engine update while watching progress");
        assert!(
            advanced,
            "engine update channel closed before the Download Job finished"
        );
    };
    // terminal 스냅샷을 확인한 뒤 shutdown이 worker와 남은 데이터베이스 작업을 기다린다.
    harness.engine.shutdown().await;
    assert_eq!(
        released, 3,
        "each gated Slide response should be released only after its expected progress was observed"
    );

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
            .all(|(_, state)| state.progress.total == Some(3)),
        "every Downloading state should know the Slide Sequence length: {seen:?}"
    );
    let downloading_progress = downloading
        .iter()
        .map(|(_, state)| state.progress.completed)
        .collect::<Vec<_>>();
    for expected in [0u32, 1, 2] {
        assert!(
            downloading_progress.contains(&expected),
            "Downloading progress {expected} should be observed exactly from a gated state: {seen:?}"
        );
    }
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
        vec![
            "001.webp",
            "002.jpg",
            "003.png",
            "ComicInfo.xml",
            "info.json"
        ]
    );
    for (name, expected) in [
        ("001.webp", slide_bytes[0]),
        ("002.jpg", slide_bytes[1]),
        ("003.png", slide_bytes[2]),
    ] {
        assert_eq!(
            std::fs::read(folder.join(name))
                .expect("read saved Slide")
                .as_slice(),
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
    assert_eq!(
        metadata.groups,
        vec![TagRef {
            id: 1201,
            name: "Sample Group".to_string(),
        }]
    );
    assert_eq!(
        metadata.parodies,
        vec![TagRef {
            id: 2807,
            name: "sample parody".to_string(),
        }]
    );
    assert_eq!(
        metadata.characters,
        vec![TagRef {
            id: 3301,
            name: "Sample Character".to_string(),
        }]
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
async fn progress_gate_release_works_before_or_after_the_request_arrives() {
    for release_before_request in [true, false] {
        let harness = EngineHarness::start().await;
        let site = &harness.site;
        let article_id = if release_before_request {
            9_000_002
        } else {
            9_000_003
        };
        let slide_path = format!("/cdn/{article_id}/1.webp");
        site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
        let mut gate = Some(site.hold_response(&slide_path));
        let mut article = TestArticle::new(article_id);
        article.slide_urls = vec![site.url(&slide_path)];
        site.publish(&article);

        if release_before_request {
            gate.take().expect("gate handle").release();
        }
        let submitted = submit_one_article(
            &harness.engine,
            &site.url(&format!("/articles/{article_id}")),
        )
        .await;
        if !release_before_request {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            loop {
                if site.request_paths().iter().any(|path| path == &slide_path) {
                    break;
                }
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "timed out waiting for the gated Slide request to reach the fixture"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            // Give the handler time to take the receiver and wait; a lost
            // release signal would now leave the job hanging.
            tokio::time::sleep(Duration::from_millis(20)).await;
            gate.take().expect("gate handle").release();
        }
        let job = tokio::time::timeout(
            Duration::from_secs(5),
            wait_for_terminal(&harness.engine, &submitted.id),
        )
        .await
        .unwrap_or_else(|_| {
            panic!("gate release was lost (release_before_request={release_before_request})")
        });

        assert_eq!(
            job.status,
            JobStatus::Completed,
            "release_before_request={release_before_request}: {:?}",
            job.error
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn expands_slide_filename_padding_for_a_thousand_slides() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let mut article = TestArticle::new(9001000);
    article.title = "Thousand Slides".to_string();
    for index in 1..=1000u32 {
        let path = format!("/cdn/9001000/{index}.webp");
        site.serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        article.slide_urls.push(site.url(&path));
    }
    site.publish(&article);

    let submitted = submit_one_article(&harness.engine, &site.url("/articles/9001000")).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.completed, 1000);
    assert_eq!(job.progress.total, Some(1000));
    assert!(job.error.is_none());

    let folder = job.output_folder.expect("output folder");
    let names = list_dir_sorted(&folder);
    assert_eq!(names.len(), 1002, "1000 Slides and two Metadata Sidecars");
    assert_eq!(names[0], "0001.webp");
    assert_eq!(names[1], "0002.webp");
    assert_eq!(names[998], "0999.webp");
    assert_eq!(names[999], "1000.webp");
    assert_eq!(
        std::fs::read(folder.join("0001.webp")).unwrap().as_slice(),
        VALID_WEBP
    );
    assert_eq!(
        std::fs::read(folder.join("1000.webp")).unwrap().as_slice(),
        VALID_WEBP
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn keeps_three_digit_padding_below_one_thousand_slides() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let mut article = TestArticle::new(9000999);
    article.title = "Nine Hundred Ninety-Nine Slides".to_string();
    for index in 1..=999u32 {
        let path = format!("/cdn/9000999/{index}.webp");
        site.serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        article.slide_urls.push(site.url(&path));
    }
    site.publish(&article);

    let submitted = submit_one_article(&harness.engine, &site.url("/articles/9000999")).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.completed, 999);
    assert_eq!(job.progress.total, Some(999));

    let folder = job.output_folder.expect("output folder");
    let names = list_dir_sorted(&folder);
    assert_eq!(names.len(), 1001, "999 Slides and two Metadata Sidecars");
    assert_eq!(names[0], "001.webp");
    assert_eq!(names[998], "999.webp");
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn a_challenge_holds_the_job_and_a_verified_session_retries_the_challenged_request() {
    for target in ["article", "viewer", "slide"] {
        let harness = EngineHarness::start().await;
        let article_id = 9_400_001;
        let slide_path = format!("/cdn/{article_id}/1.webp");
        harness
            .site
            .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
        let mut article = TestArticle::new(article_id);
        article.slide_urls = vec![harness.site.url(&slide_path)];
        harness.site.publish(&article);
        let challenged_path = match target {
            "article" => format!("/articles/{article_id}"),
            "viewer" => format!("/viewer?articleId={article_id}&page=1"),
            "slide" => slide_path.clone(),
            other => unreachable!("unexpected target {other}"),
        };
        let challenged_url =
            Url::parse(&harness.site.url(&challenged_path)).expect("valid challenged URL");
        harness.site.challenge_path_next(&challenged_path, 1);

        let submitted = submit_one_article(
            &harness.engine,
            &harness.site.url(&format!("/articles/{article_id}")),
        )
        .await;

        // 챌린지를 받으면 작업은 실패하지 않고 Clearance 보류에서 기다린다.
        let held = wait_for_hold(&harness.engine, |hold| {
            hold == Some(QueueHold::ClearanceRequired { rejected: false })
        })
        .await;
        let waiting = held
            .jobs
            .iter()
            .find(|job| job.id == submitted.id)
            .expect("challenged job is in the snapshot");
        assert!(
            matches!(
                waiting.status,
                JobStatus::Resolving | JobStatus::Downloading
            ),
            "{target}: a held job must keep its status: {:?}",
            waiting.status
        );
        assert!(waiting.error.is_none(), "{target}: {:?}", waiting.error);
        assert_eq!(harness.clearance.calls(), 1, "{target}: one clearance flow");
        assert_eq!(
            harness.clearance.received_urls(),
            vec![challenged_url.clone()],
            "{target}: the provider must receive exactly the challenged URL"
        );
        assert_eq!(harness.clearance.rejecteds(), vec![false], "{target}");
        assert_eq!(
            request_count(&harness.site, &challenged_path),
            1,
            "{target}: no new request while held"
        );

        // 확인을 통과한 세션을 설치하면 보류가 풀리고 챌린지 받은 요청부터 다시 보낸다.
        install_verified_session(
            &harness.transport,
            &harness.site.url(&challenged_path),
            "renewed-session",
        )
        .await;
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
        assert_eq!(
            request_count(&harness.site, &challenged_path),
            3,
            "{target}: the challenge, the session verification, and one retry"
        );
        let folder = job.output_folder.expect("output folder");
        assert_eq!(
            std::fs::read(folder.join("001.webp")).unwrap().as_slice(),
            VALID_WEBP
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn a_challenge_without_a_verified_session_keeps_the_hold_without_retrying_or_downloading() {
    let harness = EngineHarness::start().await;
    let article_id = 9_500_001;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);
    let article_path = format!("/articles/{article_id}");
    harness.site.challenge_path_next(&article_path, 1);
    let article_url = Url::parse(&harness.site.url(&article_path)).expect("valid article URL");

    let submitted = submit_one_article(&harness.engine, &harness.site.url(&article_path)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    // 세션이 설치되기 전에는 요청도 늘지 않고 작업도 실패하지 않는다.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let snapshot = harness.engine.snapshot();
    assert_eq!(
        snapshot.hold,
        Some(QueueHold::ClearanceRequired { rejected: false })
    );
    let job = snapshot
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert_eq!(job.status, JobStatus::Resolving);
    assert!(job.error.is_none());
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(harness.clearance.received_urls(), vec![article_url]);
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    assert_eq!(
        harness.site.request_paths(),
        vec![article_path],
        "a held challenge must not be retried or followed by Slide downloads"
    );
    assert!(job.metadata.is_none());
    assert!(job.output_folder.is_none());
    assert_eq!(job.progress.total, None);
    assert_eq!(job.progress.completed, 0);
    assert!(!harness.download_root().exists());
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn honors_absolute_slide_urls_on_another_origin() {
    let harness = EngineHarness::start().await;
    let slides_site = TestSite::start().await;
    let article_id = 9_600_001;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    let slide_url = slides_site.url(&slide_path);
    slides_site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));

    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![slide_url];
    harness.site.publish(&article);

    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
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
        std::fs::read(folder.join("001.webp")).unwrap().as_slice(),
        VALID_WEBP
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn reports_missing_article_and_plain_forbidden_without_asking_for_clearance() {
    let harness = EngineHarness::start().await;
    let submitted =
        submit_one_article(&harness.engine, &harness.site.url("/articles/9999999")).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.status, Some(404));
    assert_eq!(error.slide_index, None);
    assert_eq!(error.path, None);
    assert_eq!(error.retry_after_seconds, None);
    assert!(error.message.contains("404"), "{}", error.message);
    assert!(job.metadata.is_none());
    assert!(job.output_folder.is_none());
    assert_eq!(harness.clearance.calls(), 0);
    assert_eq!(
        harness.site.request_paths(),
        vec!["/articles/9999999".to_string()]
    );

    harness.engine.shutdown().await;
    let harness = EngineHarness::start().await;
    harness
        .site
        .serve("/articles/9999998", TestResponse::status(403));
    let submitted =
        submit_one_article(&harness.engine, &harness.site.url("/articles/9999998")).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::AccessDenied);
    assert_eq!(error.status, Some(403));
    assert_eq!(error.slide_index, None);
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
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn fails_the_download_job_when_a_slide_response_fails() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let article_id = 9_700_001;
    let first = format!("/cdn/{article_id}/1.webp");
    let second = format!("/cdn/{article_id}/2.webp");
    harness
        .site
        .serve(&first, TestResponse::bytes(VALID_WEBP.to_vec()));
    harness.site.serve(&second, TestResponse::status(500));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&first), harness.site.url(&second)];
    harness.site.publish(&article);

    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let (job, seen) = collect_states_until_terminal(&harness.engine, &submitted.id).await;
    harness.engine.shutdown().await;

    assert_eq!(job.status, JobStatus::Failed);
    assert!(
        seen.iter()
            .all(|(_, state)| state.status != JobStatus::Completed),
        "a failed Download Job must never be reported as Completed"
    );
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::HttpError);
    assert_eq!(error.status, Some(500));
    assert_eq!(error.slide_index, Some(2));
    assert_eq!(error.path, None);
    assert_eq!(error.retry_after_seconds, None);
    assert!(error.message.contains("500"), "{}", error.message);
    assert_eq!(job.progress.completed, 1);
    assert_eq!(job.progress.total, Some(2));
    assert!(
        job.output_folder.is_none(),
        "실패한 Download Job의 outputFolder는 null이어야 한다"
    );
    let folder = staging_folder(&harness.database_path(), &submitted.id);
    assert_eq!(list_dir_sorted(&folder), vec!["001.webp"]);
    assert_eq!(
        std::fs::read(folder.join("001.webp")).unwrap().as_slice(),
        VALID_WEBP
    );
    assert!(
        !harness
            .download_root()
            .join(article_id.to_string())
            .exists(),
        "실패한 작업은 최종 폴더를 만들면 안 된다"
    );
    let facts = slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(facts.len(), 2);
    assert_eq!(facts[0].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(facts[0].crc32, Some(0xe2b4_8d03));
    assert_eq!(facts[1].byte_count, None);
    assert_eq!(facts[1].crc32, None);
}

#[tokio::test]
async fn fails_explicitly_when_the_viewer_has_no_slide_sequence() {
    let harness = EngineHarness::start().await;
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
        let submitted = submit_one_article(
            &harness.engine,
            &harness.site.url(&format!("/articles/{article_id}")),
        )
        .await;
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;

        assert_eq!(job.status, JobStatus::Failed, "{label}");
        let error = job.error.expect("explicit viewer failure");
        assert_eq!(
            error.code,
            ErrorCode::SiteLayoutChanged,
            "{label}: {error:?}"
        );
        assert_eq!(error.slide_index, None, "{label}");
        assert_eq!(error.status, None, "{label}");
        assert_eq!(error.path, None, "{label}");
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
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn reports_rate_limits_with_status_and_retry_after_fields() {
    let harness = EngineHarness::start().await;
    harness.site.serve(
        "/articles/9999997",
        TestResponse::status(429).with_header("retry-after", "61"),
    );
    let submitted =
        submit_one_article(&harness.engine, &harness.site.url("/articles/9999997")).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::RateLimited);
    assert_eq!(error.status, Some(429));
    assert_eq!(error.retry_after_seconds, Some(61));
    assert_eq!(error.slide_index, None);
    assert_eq!(error.path, None);
    assert!(error.message.contains("429"), "{}", error.message);
    assert_eq!(
        serde_json::to_value(&error).expect("serialize rate limit error"),
        json!({
            "code": "rate_limited",
            "message": error.message.clone(),
            "status": 429,
            "retryAfterSeconds": 61
        }),
        "HTTP details must be structured fields, not only message text"
    );
    assert_eq!(
        harness.site.request_paths(),
        vec!["/articles/9999997".to_string()],
        "60초를 넘는 Retry-After는 기다리지 않고 rate_limited로 끝낸다"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn reports_io_errors_with_the_failing_path() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let article_id = 9_800_001;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);

    // staging 부모 자리에 일반 파일이 있어 staging 폴더를 만들 수 없게 한다.
    // **Slide Sequence**는 이미 기록됐으므로 실패한 경로는 기록된 staging 폴더다.
    let staging_parent = harness.download_root().join(".hentaipaw-staging");
    std::fs::create_dir_all(harness.download_root()).expect("create download root");
    std::fs::write(&staging_parent, b"not a directory").expect("create blocking file");

    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::IoError);
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let expected_path = staging.to_string_lossy().into_owned();
    assert_eq!(error.path.as_deref(), Some(expected_path.as_str()));
    assert_eq!(error.slide_index, None);
    assert_eq!(error.status, None);
    assert_eq!(error.retry_after_seconds, None);
    assert!(
        error.message.contains("staging folder"),
        "{}",
        error.message
    );
    assert!(job.output_folder.is_none());
    assert_eq!(
        std::fs::read(&staging_parent).expect("read blocking file"),
        b"not a directory",
        "staging 부모 자리의 관계없는 파일은 건드리면 안 된다"
    );
    assert!(
        !harness
            .download_root()
            .join(article_id.to_string())
            .exists(),
        "staging을 만들지 못한 작업은 최종 폴더도 만들면 안 된다"
    );
    assert_eq!(
        harness
            .site
            .request_paths()
            .iter()
            .filter(|path| path.starts_with("/cdn/"))
            .count(),
        0,
        "staging 폴더를 만들기 전에는 Slide를 요청하지 않는다"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn reports_slide_layout_errors_with_the_slide_index() {
    let harness = EngineHarness::start().await;
    let article_id = 9_800_002;
    let good = harness.site.url(&format!("/cdn/{article_id}/1.webp"));
    let no_extension = harness.site.url(&format!("/cdn/{article_id}/no-extension"));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![good, no_extension];
    harness.site.publish(&article);

    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::SiteLayoutChanged);
    assert_eq!(error.slide_index, Some(2));
    assert_eq!(error.status, None);
    assert_eq!(error.path, None);
    assert_eq!(error.retry_after_seconds, None);
    assert!(error.message.contains("extension"), "{}", error.message);
    assert!(job.output_folder.is_none());
    assert!(!harness.download_root().exists());
    assert_eq!(
        harness.site.request_paths(),
        vec![
            format!("/articles/{article_id}"),
            format!("/viewer?articleId={article_id}&page=1"),
        ],
        "filename validation should fail before any Slide request or folder creation"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn reports_unexpected_content_for_non_utf8_documents() {
    let harness = EngineHarness::start().await;
    harness.site.serve(
        "/articles/9999996",
        TestResponse::bytes(vec![0xff, 0xfe, 0xfd]),
    );
    let submitted =
        submit_one_article(&harness.engine, &harness.site.url("/articles/9999996")).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::UnexpectedContent);
    assert_eq!(error.status, None);
    assert_eq!(error.path, None);
    assert_eq!(error.retry_after_seconds, None);
    assert_eq!(error.slide_index, None);
    assert!(error.message.contains("UTF-8"), "{}", error.message);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn a_challenge_after_a_renewed_session_holds_with_rejected_and_manual_verification_clears_it()
{
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let article_id = 9_800_003;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);
    // 슬라이드 요청 순서: 첫 요청 챌린지 → 확인 요청 통과 → 재시도 챌린지 →
    // 두 번째 확인 요청 통과 → 재시도 성공.
    harness.site.serve_sequence(
        &slide_path,
        vec![
            TestResponse::challenge(),
            TestResponse::bytes(VALID_WEBP.to_vec()),
            TestResponse::challenge(),
            TestResponse::bytes(VALID_WEBP.to_vec()),
        ],
    );
    let slide_url = Url::parse(&harness.site.url(&slide_path)).expect("valid Slide URL");

    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;

    // 첫 챌린지는 보통 Clearance 보류다.
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(harness.clearance.received_urls(), vec![slide_url.clone()]);

    // 새 세션을 설치하면 챌린지 받은 Slide를 다시 보낸다. 그 요청도 챌린지를 받으면
    // rejected 보류이고, 저절로 다시 시도하지 않는다.
    install_verified_session(&harness.transport, slide_url.as_ref(), "renewed-session").await;
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: true })
    })
    .await;
    assert_eq!(
        harness.clearance.calls(),
        2,
        "the rejected hold is reported once"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false, true]);
    let job = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert_eq!(job.status, JobStatus::Downloading);
    assert!(job.error.is_none());
    assert!(job.metadata.is_some());
    assert!(
        job.output_folder.is_none(),
        "실패하지 않은 대기 작업의 outputFolder는 null이어야 한다"
    );
    assert_eq!(job.progress.completed, 0);
    assert_eq!(job.progress.total, Some(1));
    assert_eq!(
        request_count(&harness.site, &slide_path),
        3,
        "challenge, session verification, and one retry"
    );
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    assert!(
        list_dir_sorted(&staging).is_empty(),
        "챌린지로 거절된 Slide는 staging에 파일을 남기면 안 된다"
    );
    assert!(
        !harness
            .download_root()
            .join(article_id.to_string())
            .exists(),
        "보류 중인 작업은 최종 폴더를 만들면 안 된다"
    );

    // 거절된 보류는 저절로 다시 시도하지 않는다.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(request_count(&harness.site, &slide_path), 3);

    // 사용자가 직접 인증 창에서 다시 통과하면 보류가 풀리고 이어진다.
    install_verified_session(&harness.transport, slide_url.as_ref(), "manual-session").await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "error: {:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 1);
    assert_eq!(
        request_count(&harness.site, &slide_path),
        5,
        "the retry after manual verification succeeds"
    );
    let folder = completed.output_folder.expect("output folder");
    assert_eq!(
        std::fs::read(folder.join("001.webp")).unwrap().as_slice(),
        VALID_WEBP
    );
    assert_eq!(harness.clearance.calls(), 2);
    harness.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_jobs_publish_snapshots_in_order_and_all_finish() {
    const JOB_COUNT: u64 = 64;
    const SLIDES_PER_JOB: u32 = 3;

    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let mut submitted_jobs = Vec::new();
    for job_index in 0..JOB_COUNT {
        let article_id = 9_900_000 + job_index;
        let mut article = TestArticle::new(article_id);
        for slide_number in 1..=SLIDES_PER_JOB {
            let path = format!("/cdn/{article_id}/{slide_number}.webp");
            site.serve(&path, TestResponse::bytes(VALID_WEBP));
            article.slide_urls.push(site.url(&path));
        }
        site.publish(&article);
    }

    let mut rx = harness.engine.subscribe();
    for job_index in 0..JOB_COUNT {
        let article_id = 9_900_000 + job_index;
        let job = submit_one_article(
            &harness.engine,
            &site.url(&format!("/articles/{article_id}")),
        )
        .await;
        submitted_jobs.push(job.id);
    }

    // 전체 실행 시간이 아니라 마지막 스냅샷 변화 이후 10초 동안 멈춰 있는지를
    // 본다. 느린 CI 디스크에서 정상적인 진행을 시간 초과로 오인하지 않기 위해서다.
    let mut observed_revisions = Vec::new();
    loop {
        let snapshot = rx.borrow_and_update().clone();
        observed_revisions.push(snapshot.revision);
        if snapshot.jobs.len() == JOB_COUNT as usize
            && snapshot.jobs.iter().all(|job| job.status.is_terminal())
        {
            break;
        }
        tokio::time::timeout(Duration::from_secs(10), rx.changed())
            .await
            .expect("no snapshot change for 10 seconds while waiting for concurrent Download Jobs to finish")
            .expect("engine snapshot channel closed before every Download Job finished");
    }

    assert!(
        observed_revisions
            .windows(2)
            .all(|pair| pair[0] < pair[1]),
        "subscribed snapshot revisions must strictly increase without stale or duplicate publications: {observed_revisions:?}"
    );

    let final_snapshot = harness.engine.snapshot();
    assert!(
        final_snapshot.revision >= *observed_revisions.last().expect("at least one snapshot"),
        "snapshot() must not be older than the last subscribed snapshot: snapshot={} subscribed={}",
        final_snapshot.revision,
        observed_revisions.last().expect("at least one snapshot")
    );
    assert_eq!(final_snapshot.jobs.len(), JOB_COUNT as usize);
    for job in &final_snapshot.jobs {
        assert_eq!(
            job.status,
            JobStatus::Completed,
            "all jobs must finish; {} failed with {:?}",
            job.id,
            job.error
        );
        assert_eq!(job.progress.completed, SLIDES_PER_JOB);
        assert!(submitted_jobs.contains(&job.id));
    }
    assert!(
        final_snapshot
            .jobs
            .iter()
            .all(|job| job.status.is_terminal()),
        "the final snapshot must show every job terminal: {:?}",
        final_snapshot
            .jobs
            .iter()
            .map(|job| (job.id.clone(), job.status))
            .collect::<Vec<_>>()
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn accepts_slides_with_webp_jpeg_png_gif_or_avif_signatures() {
    let harness = EngineHarness::start().await;
    let article_id = 9_120_001;
    let formats: [(&str, &[u8]); 5] = [
        ("webp", VALID_WEBP),
        ("jpg", VALID_JPEG),
        ("png", VALID_PNG),
        ("gif", VALID_GIF),
        ("avif", VALID_AVIF),
    ];
    let mut article = TestArticle::new(article_id);
    for (index, (extension, bytes)) in formats.iter().enumerate() {
        let path = format!("/cdn/{article_id}/{}.{extension}", index + 1);
        harness
            .site
            .serve(&path, TestResponse::bytes(bytes.to_vec()));
        article.slide_urls.push(harness.site.url(&path));
    }
    harness.site.publish(&article);

    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.completed, 5);
    let folder = job.output_folder.expect("output folder");
    let slide_names = ["001.webp", "002.jpg", "003.png", "004.gif", "005.avif"];
    let mut expected_listing = slide_names.to_vec();
    expected_listing.extend(["ComicInfo.xml", "info.json"]);
    assert_eq!(list_dir_sorted(&folder), expected_listing);
    for ((_, expected), name) in formats.iter().zip(slide_names) {
        assert_eq!(
            std::fs::read(folder.join(name))
                .expect("read saved Slide")
                .as_slice(),
            *expected,
            "{name} must be saved byte-for-byte"
        );
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn rejects_slide_bodies_that_are_not_a_200_nonempty_known_image() {
    let cases: Vec<(&str, u32, TestResponse, &str, Vec<String>)> = vec![
        (
            "200 text/html",
            2,
            TestResponse::html("<!doctype html><title>not an image</title>"),
            "image",
            vec!["001.webp".to_string()],
        ),
        (
            "204 empty",
            2,
            TestResponse::status(204),
            "204",
            vec!["001.webp".to_string()],
        ),
        (
            "206 partial",
            2,
            TestResponse {
                status: 206,
                content_type: "image/webp".to_string(),
                headers: Vec::new(),
                body: VALID_WEBP[..12].to_vec(),
            },
            "206",
            vec!["001.webp".to_string()],
        ),
        (
            "200 empty",
            1,
            TestResponse::bytes(Vec::new()),
            "empty",
            Vec::new(),
        ),
        (
            "200 unknown bytes",
            1,
            TestResponse::bytes(vec![
                0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09,
            ]),
            "image",
            Vec::new(),
        ),
        (
            "200 RIFF but not WebP",
            1,
            TestResponse::bytes(b"RIFF\x10\x00\x00\x00WAVEfmt ".to_vec()),
            "image",
            Vec::new(),
        ),
    ];

    for (index, (label, invalid_slide, invalid_response, message_fragment, expected_files)) in
        cases.into_iter().enumerate()
    {
        let harness = EngineHarness::start().await;
        harness.use_id_template().await;
        let article_id = 9_130_000 + index as u64;
        let mut article = TestArticle::new(article_id);
        for slide_number in 1..=3u32 {
            let path = format!("/cdn/{article_id}/{slide_number}.webp");
            let response = if slide_number == invalid_slide {
                invalid_response.clone()
            } else {
                TestResponse::bytes(VALID_WEBP.to_vec())
            };
            harness.site.serve(&path, response);
            article.slide_urls.push(harness.site.url(&path));
        }
        harness.site.publish(&article);

        let submitted = submit_one_article(
            &harness.engine,
            &harness.site.url(&format!("/articles/{article_id}")),
        )
        .await;
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;

        assert_eq!(job.status, JobStatus::Failed, "{label}");
        let error = job.error.expect("explicit Slide rejection");
        assert_eq!(
            error.code,
            ErrorCode::UnexpectedContent,
            "{label}: {error:?}"
        );
        assert_eq!(error.slide_index, Some(invalid_slide), "{label}");
        assert_eq!(error.status, None, "{label}");
        assert_eq!(error.path, None, "{label}");
        assert!(
            error.message.to_lowercase().contains(message_fragment),
            "{label}: message should explain the rejection: {}",
            error.message
        );
        assert_eq!(job.progress.completed, invalid_slide - 1, "{label}");
        assert_eq!(job.progress.total, Some(3), "{label}");
        assert!(
            job.output_folder.is_none(),
            "{label}: 실패한 작업의 outputFolder는 null이어야 한다"
        );
        let folder = staging_folder(&harness.database_path(), &submitted.id);
        assert_eq!(
            list_dir_sorted(&folder),
            expected_files,
            "{label}: the rejected Slide must not be written"
        );
        for name in &expected_files {
            assert_eq!(
                std::fs::read(folder.join(name))
                    .expect("read earlier Slide")
                    .as_slice(),
                VALID_WEBP,
                "{label}: earlier Slides must stay intact"
            );
        }
        assert!(
            !folder.join(format!("{invalid_slide:03}.webp")).exists(),
            "{label}: no file may exist for the rejected Slide"
        );
        assert!(
            !folder
                .join(format!("{invalid_slide:03}.webp.part"))
                .exists(),
            "{label}: 거절된 Slide는 .part 파일도 남기면 안 된다"
        );
        assert!(
            !harness
                .download_root()
                .join(article_id.to_string())
                .exists(),
            "{label}: 실패한 작업은 최종 폴더를 만들면 안 된다"
        );
        assert_eq!(
            harness
                .site
                .request_paths()
                .iter()
                .filter(|path| path.ends_with(".webp"))
                .count(),
            invalid_slide as usize,
            "{label}: the job must stop at the rejected Slide"
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn documents_require_status_200_ok() {
    for (label, target, status) in [
        ("article 204", "article", 204u16),
        ("viewer 206", "viewer", 206),
    ] {
        let harness = EngineHarness::start().await;
        let article_id = 9_140_000 + status as u64;
        let slide_path = format!("/cdn/{article_id}/1.webp");
        harness
            .site
            .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
        let mut article = TestArticle::new(article_id);
        article.slide_urls = vec![harness.site.url(&slide_path)];
        harness.site.publish(&article);
        let document_path = if target == "article" {
            format!("/articles/{article_id}")
        } else {
            format!("/viewer?articleId={article_id}&page=1")
        };
        harness
            .site
            .serve(&document_path, TestResponse::status(status));

        let submitted = submit_one_article(
            &harness.engine,
            &harness.site.url(&format!("/articles/{article_id}")),
        )
        .await;
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;

        assert_eq!(job.status, JobStatus::Failed, "{label}");
        let error = job.error.expect("explicit document rejection");
        assert_eq!(
            error.code,
            ErrorCode::UnexpectedContent,
            "{label}: {error:?}"
        );
        assert_eq!(error.slide_index, None, "{label}");
        assert_eq!(error.status, None, "{label}");
        assert!(
            error.message.contains(&status.to_string()),
            "{label}: message should include the actual status: {}",
            error.message
        );
        assert_eq!(job.output_folder, None, "{label}");
        assert!(!harness.download_root().exists(), "{label}");
        let expected_metadata = target == "viewer";
        assert_eq!(job.metadata.is_some(), expected_metadata, "{label}");
        assert_eq!(
            harness.site.request_paths().last().map(String::as_str),
            Some(document_path.as_str()),
            "{label}: no Slide request may follow a rejected document"
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn reports_stalled_slide_bodies_as_network_error_via_read_timeout() {
    let harness = EngineHarness::start_with_read_timeout(Duration::from_millis(150)).await;
    harness.use_id_template().await;
    let stalled = RawBodyServer::stall().await;
    let article_id = 9_150_001;
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![stalled.url(&format!("/cdn/{article_id}/1.webp"))];
    harness.site.publish(&article);

    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let job = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_terminal(&harness.engine, &submitted.id),
    )
    .await
    .expect("a stalled response body must fail promptly through the read timeout");

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit network failure");
    assert_eq!(error.code, ErrorCode::NetworkError);
    assert_eq!(error.slide_index, Some(1));
    assert_eq!(error.status, None);
    assert_eq!(error.path, None);
    assert_eq!(error.retry_after_seconds, None);
    assert!(
        error.message.to_lowercase().contains("timed out"),
        "message should identify the read timeout: {}",
        error.message
    );
    assert_eq!(job.progress.completed, 0);
    assert!(job.output_folder.is_none());
    let folder = staging_folder(&harness.database_path(), &submitted.id);
    assert!(
        list_dir_sorted(&folder).is_empty(),
        "a stalled Slide must not leave a file"
    );
    assert!(
        !harness
            .download_root()
            .join(article_id.to_string())
            .exists(),
        "stalled Slide로 실패한 작업은 최종 폴더를 만들면 안 된다"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn read_timeout_resets_between_reads_so_a_slow_trickle_finishes() {
    // Keep a wide margin between the per-read timeout and the trickle gap so
    // this stays reliable when the whole test binary runs under load.
    let read_timeout = Duration::from_millis(800);
    let harness = EngineHarness::start_with_read_timeout(read_timeout).await;
    let trickling =
        RawBodyServer::trickle(VALID_WEBP.to_vec(), 9, Duration::from_millis(100)).await;
    let article_id = 9_150_002;
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![trickling.url(&format!("/cdn/{article_id}/1.webp"))];
    harness.site.publish(&article);

    let started = std::time::Instant::now();
    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let job = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_terminal(&harness.engine, &submitted.id),
    )
    .await
    .expect("a trickling body with gaps below the read timeout must finish");
    let elapsed = started.elapsed();

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert!(
        elapsed > read_timeout,
        "the response took {elapsed:?}, longer than the {read_timeout:?} per-read timeout, so it must not be a total-request limit"
    );
    let folder = job.output_folder.expect("output folder");
    assert_eq!(
        std::fs::read(folder.join("001.webp"))
            .expect("read saved Slide")
            .as_slice(),
        VALID_WEBP
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn treats_only_a_complete_trimmed_cf_mitigated_challenge_as_a_challenge() {
    let harness = EngineHarness::start().await;
    for (index, value) in ["challenge-not", "challenges", "prechallenge"]
        .into_iter()
        .enumerate()
    {
        let article_id = 9_160_000 + index as u64;
        let path = format!("/articles/{article_id}");
        harness.site.serve(
            &path,
            TestResponse::status(403).with_header("cf-mitigated", value),
        );
        let submitted = submit_one_article(&harness.engine, &harness.site.url(&path)).await;
        let job = wait_for_terminal(&harness.engine, &submitted.id).await;

        assert_eq!(job.status, JobStatus::Failed, "{value:?}");
        let error = job.error.expect("explicit failure");
        assert_eq!(
            error.code,
            ErrorCode::AccessDenied,
            "cf-mitigated {value:?} is not exactly challenge: {error:?}"
        );
        assert_eq!(error.status, Some(403), "{value:?}");
        assert_eq!(
            harness
                .site
                .request_paths()
                .iter()
                .filter(|requested| requested.as_str() == path)
                .count(),
            1,
            "cf-mitigated {value:?} must not trigger a clearance retry"
        );
    }
    assert_eq!(
        harness.clearance.calls(),
        0,
        "values that merely contain challenge must not invoke the ClearanceProvider"
    );

    harness.engine.shutdown().await;
    let harness = EngineHarness::start().await;
    let article_id = 9_160_001;
    let path = format!("/articles/{article_id}");
    harness.site.serve(
        &path,
        TestResponse::status(403).with_header("cf-mitigated", "  ChAlLeNgE  "),
    );
    let submitted = submit_one_article(&harness.engine, &harness.site.url(&path)).await;
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    assert_eq!(
        harness.clearance.calls(),
        1,
        "a trimmed, differently-cased challenge value must be recognized"
    );
    assert_eq!(
        harness.clearance.received_urls(),
        vec![Url::parse(&harness.site.url(&path)).expect("valid article URL")],
        "the provider must receive the challenged article URL"
    );
    assert_eq!(
        held.jobs
            .iter()
            .find(|job| job.id == submitted.id)
            .expect("submitted job")
            .status,
        JobStatus::Resolving,
        "a recognized challenge holds the job instead of failing it"
    );
    assert_eq!(
        request_count(&harness.site, &path),
        1,
        "a challenge is not retried before a new session is installed"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn a_challenge_on_a_redirect_is_handled_before_following_the_location() {
    let harness = EngineHarness::start().await;
    let article_id = 9_165_001;
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let slide_path = format!("/cdn/{article_id}/1.webp");
    let target_path = format!("/challenged-redirect-{article_id}");
    let verify_path = format!("/verify-ok-{article_id}");
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    harness.site.serve_html(&viewer_path, article.viewer_html());
    harness.site.serve(
        &article_path,
        TestResponse::status(302)
            .with_header("location", &target_path)
            .with_header("cf-mitigated", "challenge"),
    );
    harness
        .site
        .serve_html(&target_path, article.article_html());
    harness
        .site
        .serve(&verify_path, TestResponse::bytes(b"verified".to_vec()));
    let challenged_url = Url::parse(&harness.site.url(&article_path)).expect("valid article URL");

    let submitted = submit_one_article(&harness.engine, &harness.site.url(&article_path)).await;
    let held = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_hold(&harness.engine, |hold| {
            hold == Some(QueueHold::ClearanceRequired { rejected: false })
        }),
    )
    .await
    .expect("a challenged redirect must enter the hold without waiting on the redirect target");

    assert_eq!(
        harness.clearance.calls(),
        1,
        "the provider must be called once"
    );
    assert_eq!(
        harness.clearance.received_urls(),
        vec![challenged_url],
        "the provider must receive the URL whose response carried the challenge"
    );
    assert_eq!(
        harness.site.request_paths(),
        vec![article_path.clone()],
        "the redirect target must never be requested once its response carries a challenge"
    );
    assert!(!harness.site.request_paths().contains(&target_path));
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert_eq!(waiting.status, JobStatus::Resolving);
    assert_eq!(waiting.metadata, None);
    assert_eq!(waiting.output_folder, None);
    assert_eq!(waiting.progress.total, None);
    assert!(!harness.download_root().exists());

    // 확인을 통과한 세션을 설치해도 같은 응답이 또 챌린지를 보내면 rejected 보류다.
    install_verified_session(
        &harness.transport,
        &harness.site.url(&verify_path),
        "renewed-session",
    )
    .await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: true })
    })
    .await;
    assert_eq!(
        harness.clearance.calls(),
        2,
        "the rejected hold is reported once"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false, true]);
    assert_eq!(
        harness.site.request_paths(),
        vec![article_path.clone(), verify_path, article_path.clone()],
        "the session verification is followed by exactly one retry of the original Article URL"
    );
    assert!(!harness.site.request_paths().contains(&target_path));
    assert_eq!(
        harness
            .engine
            .snapshot()
            .jobs
            .iter()
            .find(|job| job.id == submitted.id)
            .map(|job| job.status),
        Some(JobStatus::Resolving),
        "the rejected hold keeps the job waiting rather than failing it"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn loopback_override_allows_loopback_slides_on_another_port() {
    let harness = EngineHarness::start_loopback_override().await;
    let slides_site = TestSite::start().await;
    let article_id = 9_170_001;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    slides_site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![slides_site.url(&slide_path)];
    harness.site.publish(&article);

    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    let folder = job.output_folder.expect("output folder");
    assert_eq!(
        std::fs::read(folder.join("001.webp"))
            .expect("read saved Slide")
            .as_slice(),
        VALID_WEBP
    );
    assert_eq!(slides_site.request_paths(), vec![slide_path]);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn loopback_override_refuses_a_non_loopback_slide_url_before_dns() {
    let harness = EngineHarness::start_loopback_override().await;
    harness.use_id_template().await;
    let article_id = 9_170_002;
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![format!("http://outside.invalid/cdn/{article_id}/1.webp")];
    harness.site.publish(&article);

    let submitted = submit_one_article(&harness.engine, &harness.site.url(&article_path)).await;
    let job = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_terminal(&harness.engine, &submitted.id),
    )
    .await
    .expect("the loopback policy must refuse the Slide without waiting for DNS");

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit policy failure");
    assert_eq!(error.code, ErrorCode::UnexpectedContent);
    assert_eq!(error.slide_index, Some(1));
    let lower = error.message.to_lowercase();
    assert!(
        lower.contains("loopback"),
        "the refusal must come from the loopback policy: {}",
        error.message
    );
    assert!(
        !lower.contains("dns") && !lower.contains("lookup") && !lower.contains("resolve"),
        "the refusal must happen before any name resolution: {}",
        error.message
    );
    assert_eq!(job.progress.completed, 0);
    assert_eq!(job.progress.total, Some(1));
    assert!(
        job.output_folder.is_none(),
        "실패한 Download Job의 outputFolder는 null이어야 한다"
    );
    let folder = staging_folder(&harness.database_path(), &submitted.id);
    assert!(list_dir_sorted(&folder).is_empty());
    assert!(
        !harness
            .download_root()
            .join(article_id.to_string())
            .exists(),
        "실패한 작업은 최종 폴더를 만들면 안 된다"
    );
    assert_eq!(
        harness.site.request_paths(),
        vec![article_path, viewer_path],
        "documents are loopback; the remote Slide must never be requested"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn loopback_override_refuses_a_redirect_hop_to_a_non_loopback_host() {
    let harness = EngineHarness::start_loopback_override().await;
    let article_id = 9_170_003;
    let first_hop = format!("/articles/{article_id}");
    let second_hop = format!("/redirected-{article_id}");
    harness.site.serve(
        &first_hop,
        TestResponse::status(302).with_header("location", &second_hop),
    );
    harness.site.serve(
        &second_hop,
        TestResponse::status(302).with_header("location", "http://redirect.invalid/landing"),
    );

    let submitted = submit_one_article(&harness.engine, &harness.site.url(&first_hop)).await;
    let job = tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_terminal(&harness.engine, &submitted.id),
    )
    .await
    .expect("the loopback policy must refuse the remote redirect hop without DNS");

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit policy failure");
    assert_eq!(error.code, ErrorCode::UnexpectedContent);
    assert_eq!(error.slide_index, None);
    let lower = error.message.to_lowercase();
    assert!(
        lower.contains("loopback"),
        "the refusal must come from the loopback policy: {}",
        error.message
    );
    assert!(
        !lower.contains("dns") && !lower.contains("lookup") && !lower.contains("resolve"),
        "the remote hop must be refused before any name resolution: {}",
        error.message
    );
    assert_eq!(job.metadata, None);
    assert_eq!(job.output_folder, None);
    assert_eq!(
        harness.site.request_paths(),
        vec![first_hop, second_hop],
        "the loopback hop may be followed, but the non-loopback hop must never be requested"
    );
    assert!(!harness.download_root().exists());
    harness.engine.shutdown().await;
}

struct RedirectedArticle {
    article_site: TestSite,
    article_path: String,
    viewer_path: String,
    slide_path: String,
}

/// Serves a one-Slide Article whose `/articles/{id}` URL on `harness.site`
/// redirects to a second loopback server (`article_site`); the viewer and Slide
/// stay on `harness.site`.
async fn mount_redirected_article(
    harness: &EngineHarness,
    article_id: u64,
    cover_url: Option<&str>,
) -> RedirectedArticle {
    let article_site = TestSite::start().await;
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let slide_path = format!("/cdn/{article_id}/1.webp");
    let mut article = TestArticle::new(article_id);
    if let Some(cover_url) = cover_url {
        article.cover_url = cover_url.to_string();
    }
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    harness.site.serve_html(&viewer_path, article.viewer_html());
    article_site.serve_html(&article_path, article.article_html());
    harness.site.serve(
        &article_path,
        TestResponse::status(302).with_header("location", &article_site.url(&article_path)),
    );
    RedirectedArticle {
        article_site,
        article_path,
        viewer_path,
        slide_path,
    }
}

#[tokio::test]
async fn loopback_override_follows_a_redirect_to_another_loopback_port() {
    let harness = EngineHarness::start_loopback_override().await;
    let article_id = 9_170_004;
    let setup = mount_redirected_article(&harness, article_id, None).await;

    let submitted =
        submit_one_article(&harness.engine, &harness.site.url(&setup.article_path)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(
        setup.article_site.request_paths(),
        vec![setup.article_path.clone()]
    );
    assert_eq!(
        harness.site.request_paths(),
        vec![setup.article_path, setup.viewer_path, setup.slide_path]
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn normal_mode_follows_redirects_to_another_origin() {
    let harness = EngineHarness::start().await;
    let article_id = 9_170_005;
    let setup = mount_redirected_article(&harness, article_id, None).await;

    let submitted =
        submit_one_article(&harness.engine, &harness.site.url(&setup.article_path)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(
        setup.article_site.request_paths(),
        vec![setup.article_path.clone()]
    );
    assert_eq!(
        harness.site.request_paths(),
        vec![setup.article_path, setup.viewer_path, setup.slide_path]
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn resolves_a_relative_cover_against_the_article_final_url() {
    let harness = EngineHarness::start().await;
    let article_id = 9_180_001;
    let setup = mount_redirected_article(&harness, article_id, Some("img/cover.webp")).await;

    let submitted =
        submit_one_article(&harness.engine, &harness.site.url(&setup.article_path)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    let metadata = job.metadata.as_ref().expect("metadata");
    assert_eq!(
        metadata.cover_url.as_str(),
        setup.article_site.url("/articles/img/cover.webp"),
        "img/cover.webp must resolve relative to the Article document URL {}, not against the origin root",
        setup.article_path
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn ignores_article_ids_above_the_javascript_safe_integer_boundary() {
    const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;
    let harness = EngineHarness::start().await;
    let slide_path = format!("/cdn/{MAX_SAFE_INTEGER}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(MAX_SAFE_INTEGER);
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);

    let accepted = harness
        .engine
        .submit_text(&harness.site.url(&format!("/articles/{MAX_SAFE_INTEGER}")))
        .await
        .expect("the largest JavaScript-safe integer Article ID must be accepted");
    assert_eq!(accepted.added.len(), 1);
    assert_eq!(accepted.added[0].article_id, MAX_SAFE_INTEGER);
    let job = wait_for_terminal(&harness.engine, &accepted.added[0].job_id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    let metadata = job.metadata.as_ref().expect("metadata");
    assert_eq!(metadata.article_id, MAX_SAFE_INTEGER);
    assert_eq!(
        serde_json::to_value(&job).expect("serialize job")["articleId"].as_u64(),
        Some(MAX_SAFE_INTEGER),
        "the Article ID must remain exactly representable as a JavaScript number"
    );

    let rejected_ids = [MAX_SAFE_INTEGER + 1, u64::MAX];
    for rejected in rejected_ids {
        let result = harness
            .engine
            .submit_text(&harness.site.url(&format!("/articles/{rejected}")))
            .await
            .expect("out-of-range Article IDs are ignored, not an error");
        assert!(result.added.is_empty(), "{rejected}");
        assert!(result.duplicates.is_empty(), "{rejected}");
        assert!(result.listings.is_empty(), "{rejected}");
        assert_eq!(result.snapshot.jobs.len(), 1, "{rejected}");
    }
    assert_eq!(
        harness.engine.snapshot().jobs.len(),
        1,
        "out-of-range IDs must not create Download Jobs"
    );
    let expected_article_path = format!("/articles/{MAX_SAFE_INTEGER}");
    assert_eq!(
        harness.site.request_paths().first().map(String::as_str),
        Some(expected_article_path.as_str()),
        "only the accepted boundary Article may hit the network"
    );
    harness.engine.shutdown().await;
}
