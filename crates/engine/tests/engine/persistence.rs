use std::fs;
use std::future::Future;
use std::time::Duration;

use rusqlite::Connection;

use crate::support::{
    staging_folder, submit_one_article, wait_for_condition, wait_for_terminal, DurableHarness,
    TestArticle, TestResponse, VALID_WEBP,
};
use hentaipaw_engine::{
    ClearanceOutcome, DownloadJob, DownloaderEngine, ErrorCode, JobProgress, JobStatus, Settings,
    CURRENT_SCHEMA_VERSION,
};

const WAIT: Duration = Duration::from_secs(10);

async fn wait_for_job<F>(engine: &DownloaderEngine, job_id: &str, mut predicate: F) -> DownloadJob
where
    F: FnMut(&DownloadJob) -> bool,
{
    let mut receiver = engine.subscribe();
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        let snapshot = receiver.borrow_and_update().clone();
        if let Some(job) = snapshot.jobs.iter().find(|job| job.id == job_id) {
            if predicate(job) {
                return job.clone();
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for Download Job {job_id} to match"
        );
        tokio::time::timeout(remaining, receiver.changed())
            .await
            .expect("timed out waiting for a snapshot")
            .expect("snapshot channel closed");
    }
}

async fn wait_for_site_request(harness: &DurableHarness, path: &str) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if harness.site.request_paths().iter().any(|seen| seen == path) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for the fixture server to receive {path}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn request_count(harness: &DurableHarness, path: &str) -> usize {
    harness
        .site
        .request_paths()
        .iter()
        .filter(|requested| requested.as_str() == path)
        .count()
}

/// Publishes a one-slide Article served entirely from the local fixture server.
fn publish_one_slide(harness: &DurableHarness, article_id: u64, title: &str) {
    let slide_path = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.title = title.to_string();
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);
}

fn assert_saved_one_slide(harness: &DurableHarness, job: &DownloadJob) {
    let folder = job
        .output_folder
        .clone()
        .expect("completed job output folder");
    assert_eq!(
        std::fs::read(folder.join("001.webp")).expect("read saved Slide"),
        VALID_WEBP
    );
    assert_eq!(
        folder,
        harness
            .default_download_root
            .join(job.article_id.to_string())
    );
}

#[tokio::test]
async fn jobs_survive_restart_with_order_status_metadata_output_folder_and_error() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;

    let completed_id = 9_300_001;
    let completed_slides = (1..=2)
        .map(|number| format!("/cdn/{completed_id}/{number}.webp"))
        .collect::<Vec<_>>();
    for path in &completed_slides {
        harness
            .site
            .serve(path, TestResponse::bytes(VALID_WEBP.to_vec()));
    }
    let mut completed_article = TestArticle::new(completed_id);
    completed_article.title = "Persisted Completed Article".to_string();
    completed_article.slide_urls = completed_slides
        .iter()
        .map(|path| harness.site.url(path))
        .collect();
    harness.site.publish(&completed_article);

    let first = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{completed_id}")),
    )
    .await;
    let first_job = wait_for_terminal(harness.engine(), &first.id).await;
    assert_eq!(
        first_job.status,
        JobStatus::Completed,
        "{:?}",
        first_job.error
    );
    assert_eq!(first_job.id, "job-1");

    let failed_id = 9_300_002;
    let failed_slides = (1..=2)
        .map(|number| format!("/cdn/{failed_id}/{number}.webp"))
        .collect::<Vec<_>>();
    harness
        .site
        .serve(&failed_slides[0], TestResponse::bytes(VALID_WEBP.to_vec()));
    harness
        .site
        .serve(&failed_slides[1], TestResponse::status(500));
    let mut failed_article = TestArticle::new(failed_id);
    failed_article.title = "Persisted Failed Article".to_string();
    failed_article.slide_urls = failed_slides
        .iter()
        .map(|path| harness.site.url(path))
        .collect();
    harness.site.publish(&failed_article);

    let second = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{failed_id}")),
    )
    .await;
    let second_job = wait_for_terminal(harness.engine(), &second.id).await;
    assert_eq!(second_job.status, JobStatus::Failed);
    assert_eq!(second_job.id, "job-2");

    let before = harness.engine().snapshot();
    assert_eq!(before.jobs.len(), 2);
    assert_eq!(before.jobs[0].id, "job-1");
    assert_eq!(before.jobs[1].id, "job-2");
    assert_eq!(before.jobs[0].status, JobStatus::Completed);
    assert_eq!(before.jobs[1].status, JobStatus::Failed);
    assert!(before.jobs[0].metadata.is_some());
    assert!(before.jobs[1].metadata.is_some());
    assert!(before.jobs[0].output_folder.is_some());
    assert!(
        before.jobs[1].output_folder.is_none(),
        "실패한 Download Job의 outputFolder는 null이어야 한다"
    );
    assert!(before.jobs[0].error.is_none());
    assert_eq!(
        before.jobs[1].error.as_ref().map(|error| error.code),
        Some(ErrorCode::HttpError)
    );
    assert_eq!(
        before.jobs[1].progress,
        JobProgress {
            completed: 1,
            total: Some(2)
        }
    );
    let requests_before_restart = harness.site.request_paths().len();

    harness.reopen().await;

    let restored = harness.engine().snapshot();
    assert_eq!(
        restored.jobs, before.jobs,
        "order, status, metadata, output folder, progress and error must survive a restart"
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_restart,
        "completed and failed Download Jobs must not restart"
    );
    let folder = restored.jobs[0]
        .output_folder
        .as_ref()
        .expect("completed output folder");
    assert!(folder.join("001.webp").is_file());
    assert!(folder.join("002.webp").is_file());
    harness.close().await;
}

#[tokio::test]
async fn a_queued_job_survives_restart_and_starts_automatically() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_ids = [9_300_010u64, 9_300_011, 9_300_012];
    for article_id in article_ids {
        publish_one_slide(&harness, article_id, "Interrupted While Queued");
    }
    let input = article_ids
        .iter()
        .map(|article_id| harness.site.url(&format!("/articles/{article_id}")))
        .collect::<Vec<_>>()
        .join("\n");
    let result = harness
        .engine()
        .submit_text(&input)
        .await
        .expect("submit three Article URLs");
    assert_eq!(result.added.len(), 3);
    assert_eq!(
        result
            .snapshot
            .jobs
            .iter()
            .map(|job| job.status)
            .collect::<Vec<_>>(),
        vec![
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued
        ]
    );
    let submitted = result
        .snapshot
        .jobs
        .iter()
        .find(|job| job.id == result.added[2].job_id)
        .expect("third job in snapshot")
        .clone();
    assert_eq!(submitted.status, JobStatus::Queued);
    assert_eq!(
        submitted.progress,
        JobProgress {
            completed: 0,
            total: None
        }
    );

    // Close immediately: the first two claimed jobs are aborted unfinished and
    // the third is still waiting in the persisted queue.
    harness.close().await;

    harness.open().await;
    let initial = harness.engine().snapshot();
    assert_eq!(initial.jobs.len(), 3);
    for job in &initial.jobs {
        assert_eq!(
            job.status,
            JobStatus::Queued,
            "every unfinished job returns to queued on startup"
        );
        assert_eq!(job.progress, JobProgress::default());
        assert_eq!(job.metadata, None);
        assert_eq!(job.output_folder, None);
        assert_eq!(job.error, None);
    }

    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.id, submitted.id);
    assert_eq!(
        completed.progress,
        JobProgress {
            completed: 1,
            total: Some(1)
        }
    );
    assert_saved_one_slide(&harness, &completed);
    assert_eq!(
        harness
            .site
            .request_paths()
            .iter()
            .filter(|path| path.as_str() == format!("/articles/{}", article_ids[2]))
            .count(),
        1,
        "the recovered queued job should start once, after the first two slots, without a new submission"
    );
    for added in &result.added[..2] {
        let job = wait_for_terminal(harness.engine(), &added.job_id).await;
        assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    }
    harness.close().await;
}

#[tokio::test]
async fn a_resolving_job_returns_to_queued_with_zero_progress_and_restarts_automatically() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_300_011;
    publish_one_slide(&harness, article_id, "Interrupted While Resolving");
    let article_path = format!("/articles/{article_id}");
    let gate = harness.site.hold_response(&article_path);

    let submitted = submit_one_article(harness.engine(), &harness.site.url(&article_path)).await;
    let resolving = wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Resolving
    })
    .await;
    assert_eq!(resolving.metadata, None);
    assert_eq!(resolving.output_folder, None);
    wait_for_site_request(&harness, &article_path).await;

    harness.close().await;
    harness.open().await;

    let initial = harness.engine().snapshot();
    assert_eq!(initial.jobs.len(), 1);
    let job = &initial.jobs[0];
    assert_eq!(job.id, submitted.id);
    assert_eq!(job.status, JobStatus::Queued);
    assert_eq!(job.progress, JobProgress::default());
    assert_eq!(job.metadata, None);
    assert_eq!(job.output_folder, None);
    assert_eq!(job.error, None);

    gate.release();
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.id, submitted.id);
    assert_saved_one_slide(&harness, &completed);
    assert_eq!(
        harness
            .site
            .request_paths()
            .iter()
            .filter(|path| path.as_str() == article_path)
            .count(),
        2,
        "a resolving job must resolve again after the restart"
    );
    harness.close().await;
}

#[tokio::test]
async fn a_downloading_job_resumes_from_verified_slides_and_keeps_staging_after_restart() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_300_012;
    let slide_paths = (1..=3)
        .map(|number| format!("/cdn/{article_id}/{number}.webp"))
        .collect::<Vec<_>>();
    for path in &slide_paths {
        harness
            .site
            .serve(path, TestResponse::bytes(VALID_WEBP.to_vec()));
    }
    let mut article = TestArticle::new(article_id);
    article.title = "Interrupted While Downloading".to_string();
    article.slide_urls = slide_paths
        .iter()
        .map(|path| harness.site.url(path))
        .collect();
    harness.site.publish(&article);
    let gate = harness.site.hold_response(&slide_paths[1]);

    let submitted = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let partial = wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(3),
                }
    })
    .await;
    assert!(partial.metadata.is_some());
    assert!(
        partial.output_folder.is_none(),
        "내려받는 중인 Download Job의 outputFolder는 null이어야 한다"
    );
    let old_staging = staging_folder(&harness.database_path(), &submitted.id);
    assert!(old_staging.join("001.webp").is_file());
    assert!(
        !old_staging.join("001.webp.part").exists(),
        "이름을 바꾼 뒤에는 .part 파일이 남지 않는다"
    );
    let final_folder = harness.default_download_root.join(article_id.to_string());
    assert!(
        !final_folder.exists(),
        "모든 Slide가 검증되기 전에는 최종 폴더가 나타나면 안 된다"
    );
    let partial_facts = crate::support::slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(partial_facts[0].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(partial_facts[0].crc32, Some(0xe2b4_8d03));
    assert_eq!(partial_facts[1].byte_count, None);
    assert_eq!(partial_facts[2].byte_count, None);
    // 진행률만 보고 닫지 않는다. 붙잡아 둔 다음 Slide 요청이 실제로 도착한
    // 뒤에 엔진을 닫는다.
    wait_for_site_request(&harness, &slide_paths[1]).await;

    harness.close().await;
    gate.release();
    // 재시작 뒤 Slide 2 요청이 새로 오면 붙잡아 복구된 진행률과 요청 범위를 본다.
    let new_gate = harness.site.hold_response(&slide_paths[1]);
    harness.open().await;

    let resumed = wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(3),
                }
            && job.output_folder.is_none()
    })
    .await;
    assert_eq!(resumed.metadata, partial.metadata);
    assert_eq!(resumed.error, None);
    assert_eq!(
        staging_folder(&harness.database_path(), &submitted.id),
        old_staging,
        "검증된 Slide가 있는 staging 폴더를 이어서 쓴다"
    );
    wait_for_condition("restart 뒤 검증되지 않은 Slide 2 요청", || {
        request_count(&harness, &slide_paths[1]) >= 2
    })
    .await;
    assert_eq!(
        request_count(&harness, &slide_paths[1]),
        2,
        "검증되지 않은 Slide 2만 다시 요청한다"
    );
    assert_eq!(
        request_count(&harness, &slide_paths[0]),
        1,
        "검증된 Slide 1은 다시 요청하지 않는다"
    );
    assert_eq!(
        request_count(&harness, &slide_paths[2]),
        0,
        "아직 차례가 아닌 Slide 3은 요청하지 않는다"
    );
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    assert_eq!(
        request_count(&harness, &article_path),
        1,
        "저장된 Slide Sequence가 있으면 Article을 다시 요청하지 않는다"
    );
    assert_eq!(
        request_count(&harness, &viewer_path),
        2,
        "받을 Slide가 남아 있으면 viewer 문서를 다시 읽어 Slide Sequence를 비교한다"
    );
    assert!(
        !final_folder.exists(),
        "복구 중에도 모든 Slide가 검증되기 전에는 최종 폴더가 없다"
    );

    new_gate.release();
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.id, submitted.id);
    assert_eq!(
        completed.progress,
        JobProgress {
            completed: 3,
            total: Some(3)
        }
    );
    assert_eq!(completed.metadata, partial.metadata);
    let folder = completed
        .output_folder
        .expect("완료된 Download Job의 outputFolder");
    assert_eq!(folder, final_folder);
    for (index, name) in ["001.webp", "002.webp", "003.webp"].iter().enumerate() {
        assert_eq!(
            std::fs::read(folder.join(name)).expect("read re-downloaded Slide"),
            VALID_WEBP,
            "Slide {} must be present after the restart",
            index + 1
        );
    }
    assert_eq!(
        request_count(&harness, &article_path),
        1,
        "복구는 저장된 Slide Sequence를 쓰므로 Article을 다시 요청하지 않는다"
    );
    assert_eq!(
        request_count(&harness, &viewer_path),
        2,
        "받을 Slide가 남아 있으면 viewer 문서를 다시 읽어 Slide Sequence를 비교한다"
    );
    assert_eq!(
        request_count(&harness, &slide_paths[0]),
        1,
        "검증된 Slide 1은 복구 뒤에도 다시 요청하지 않는다"
    );
    assert_eq!(
        request_count(&harness, &slide_paths[1]),
        2,
        "검증되지 않았던 Slide 2만 복구에서 다시 요청한다"
    );
    assert_eq!(
        request_count(&harness, &slide_paths[2]),
        1,
        "검증되지 않았던 Slide 3은 복구에서 한 번 요청한다"
    );
    assert_eq!(
        harness.engine().snapshot().jobs.len(),
        1,
        "restarting must not duplicate the Download Job"
    );
    assert!(
        !old_staging.exists(),
        "최종 폴더로 옮긴 staging 폴더는 남지 않는다"
    );
    harness.close().await;
}

#[tokio::test]
async fn job_ids_stay_unique_across_restarts_even_after_rows_are_removed() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;

    let first_id = 9_300_020;
    publish_one_slide(&harness, first_id, "First ID");
    let first = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{first_id}")),
    )
    .await;
    assert_eq!(first.id, "job-1");
    assert_eq!(
        wait_for_terminal(harness.engine(), &first.id).await.status,
        JobStatus::Completed
    );

    harness.reopen().await;
    assert_eq!(harness.engine().snapshot().jobs[0].id, "job-1");

    let second_id = 9_300_021;
    publish_one_slide(&harness, second_id, "Second ID");
    let second = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{second_id}")),
    )
    .await;
    assert_eq!(second.id, "job-2");
    assert_ne!(second.id, first.id);
    assert_eq!(
        wait_for_terminal(harness.engine(), &second.id).await.status,
        JobStatus::Completed
    );

    harness.close().await;
    // Simulate a future "Clear Completed List": remove every visible job row
    // while the database and its AUTOINCREMENT sequence stay in place.
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute("DELETE FROM jobs", [])
            .expect("remove visible jobs");
    }
    harness.open().await;
    assert!(harness.engine().snapshot().jobs.is_empty());

    let third_id = 9_300_022;
    publish_one_slide(&harness, third_id, "Third ID");
    let third = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{third_id}")),
    )
    .await;
    assert_ne!(third.id, first.id);
    assert_ne!(third.id, second.id);
    assert_eq!(third.id, "job-3");
    assert_eq!(
        wait_for_terminal(harness.engine(), &third.id).await.status,
        JobStatus::Completed
    );
    harness.close().await;
}

#[tokio::test]
async fn a_job_is_not_published_when_the_database_insert_fails() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_300_030;
    publish_one_slide(&harness, article_id, "Blocked Insert");
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_job_insert BEFORE INSERT ON jobs
                 BEGIN SELECT RAISE(ABORT, 'job insert blocked'); END;",
            )
            .expect("install failing insert trigger");
    }

    let error = harness
        .engine()
        .submit_text(&harness.site.url(&format!("/articles/{article_id}")))
        .await
        .expect_err("a failed insert must reject the submission");
    assert_eq!(error.code, ErrorCode::StorageError);
    assert_eq!(
        error.path.as_deref(),
        Some(harness.database_path().to_string_lossy().as_ref())
    );
    assert!(
        error.message.contains("job insert blocked"),
        "the SQLite failure should be explained: {}",
        error.message
    );
    assert!(
        harness.engine().snapshot().jobs.is_empty(),
        "a job must not be published before its row commits"
    );
    assert!(
        harness.site.request_paths().is_empty(),
        "no worker may start for an unpersisted job"
    );
    assert_eq!(harness.engine().snapshot().revision, 0);

    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch("DROP TRIGGER refuse_job_insert;")
            .expect("drop failing insert trigger");
    }
    let submitted = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(harness.engine().snapshot().jobs.len(), 1);
    harness.reopen().await;
    assert_eq!(harness.engine().snapshot().jobs.len(), 1);
    assert_eq!(harness.engine().snapshot().jobs[0].id, submitted.id);
    harness.close().await;
}

#[tokio::test]
async fn reopening_a_newer_database_is_refused_without_modifying_it() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_300_040;
    publish_one_slide(&harness, article_id, "Existing Before Newer Schema");
    let submitted = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    assert_eq!(
        wait_for_terminal(harness.engine(), &submitted.id)
            .await
            .status,
        JobStatus::Completed
    );
    harness.close().await;

    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .pragma_update(None, "user_version", i64::from(CURRENT_SCHEMA_VERSION + 1))
            .expect("simulate a database written by a newer app version");
    }
    let before = fs::read(harness.database_path()).expect("read newer database before refusal");
    let error = match harness.try_open().await {
        Ok(_) => panic!("a newer database must be refused by DownloaderEngine::open"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::StorageError);
    assert_eq!(
        error.path.as_deref(),
        Some(harness.database_path().to_string_lossy().as_ref())
    );
    assert!(
        error.message.to_lowercase().contains("newer") && error.message.contains("schema version"),
        "the startup error should explain the newer schema: {}",
        error.message
    );
    assert_eq!(
        fs::read(harness.database_path()).expect("read newer database after refusal"),
        before,
        "refusing the newer database must not modify it"
    );

    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .pragma_update(None, "user_version", i64::from(CURRENT_SCHEMA_VERSION))
            .expect("restore the schema version for cleanup");
    }
    harness.open().await;
    let restored = harness.engine().snapshot();
    assert_eq!(restored.jobs.len(), 1);
    assert_eq!(restored.jobs[0].id, submitted.id);
    assert_eq!(restored.jobs[0].status, JobStatus::Completed);
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_submissions_are_persisted_in_snapshot_order() {
    const JOB_COUNT: u64 = 24;
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    for index in 0..JOB_COUNT {
        publish_one_slide(
            &harness,
            9_300_100 + index,
            &format!("Concurrent Persistence {index}"),
        );
    }

    let mut tasks = Vec::new();
    for index in 0..JOB_COUNT {
        let engine = harness.engine().clone();
        let url = harness
            .site
            .url(&format!("/articles/{}", 9_300_100 + index));
        tasks.push(tokio::spawn(async move {
            submit_one_article(&engine, &url).await
        }));
    }
    let mut submitted = Vec::new();
    for task in tasks {
        submitted.push(task.await.expect("join a concurrent submission"));
    }
    for article_id in 9_300_100..9_300_100 + JOB_COUNT {
        let job_id = submitted
            .iter()
            .find(|job| job.article_id == article_id)
            .expect("submitted job")
            .id
            .clone();
        let terminal = tokio::time::timeout(
            Duration::from_secs(15),
            wait_for_terminal(harness.engine(), &job_id),
        )
        .await
        .expect("timed out waiting for a concurrently submitted job");
        assert_eq!(
            terminal.status,
            JobStatus::Completed,
            "{}: {:?}",
            terminal.id,
            terminal.error
        );
    }

    let before = harness.engine().snapshot();
    assert_eq!(before.jobs.len(), JOB_COUNT as usize);
    let expected_ids = (1..=JOB_COUNT)
        .map(|n| format!("job-{n}"))
        .collect::<Vec<_>>();
    assert_eq!(
        before
            .jobs
            .iter()
            .map(|job| job.id.clone())
            .collect::<Vec<_>>(),
        expected_ids,
        "job sequence numbers are assigned in serialized commit order"
    );
    let mut unique = before
        .jobs
        .iter()
        .map(|job| job.article_id)
        .collect::<Vec<_>>();
    unique.sort_unstable();
    assert_eq!(
        unique,
        (9_300_100..9_300_100 + JOB_COUNT).collect::<Vec<_>>(),
        "every concurrent submission is present exactly once"
    );

    harness.reopen().await;
    assert_eq!(
        harness.engine().snapshot().jobs,
        before.jobs,
        "the persisted list order and content match the last snapshot"
    );
    harness.close().await;
}

#[tokio::test]
async fn a_shut_down_engine_rejects_new_submissions_without_persisting_or_publishing() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_300_050;
    publish_one_slide(&harness, article_id, "Submitted After Shutdown");
    let engine = harness.engine().clone();
    engine.shutdown().await;

    let error = engine
        .submit_text(&harness.site.url(&format!("/articles/{article_id}")))
        .await
        .expect_err("a shut down engine must reject new submissions");
    assert_eq!(error.code, ErrorCode::InternalError);
    assert!(
        error.message.to_lowercase().contains("shutting down"),
        "{}",
        error.message
    );
    assert!(engine.snapshot().jobs.is_empty());
    let history_error = engine
        .completed_history()
        .await
        .expect_err("Completed History reads must be rejected after shutdown");
    assert_eq!(history_error.code, ErrorCode::InternalError);
    let settings_error = engine
        .update_settings(Settings {
            download_root: harness.default_download_root.clone(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
        })
        .await
        .expect_err("Settings updates must be rejected after shutdown");
    assert_eq!(settings_error.code, ErrorCode::InternalError);
    assert_eq!(
        engine.settings().download_root,
        harness.default_download_root
    );
    assert!(
        harness.site.request_paths().is_empty(),
        "a rejected submission must not touch the network"
    );
    drop(engine);
    harness.close().await;

    harness.open().await;
    assert!(
        harness.engine().snapshot().jobs.is_empty(),
        "the rejected submission must not leave a persisted Download Job"
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_shutdown_while_a_submission_waits_still_rejects_new_work() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let blocked_article = 9_300_060u64;
    let rejected_article = 9_300_061u64;
    publish_one_slide(
        &harness,
        blocked_article,
        "Blocked Submission Before Cancelled Shutdown",
    );
    publish_one_slide(
        &harness,
        rejected_article,
        "Rejected After Cancelled Shutdown",
    );
    let blocker = Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    let engine = harness.engine().clone();
    let blocked_url = harness.site.url(&format!("/articles/{blocked_article}"));
    let cancelled =
        tokio::time::timeout(Duration::from_millis(150), engine.submit_text(&blocked_url)).await;
    assert!(
        cancelled.is_err(),
        "the first submission must still be waiting on the writer lock when its future is dropped; its blocking closure holds the lifecycle read guard"
    );

    // shutdown을 한 번 poll하면 shutdown_requested만 설정되고, 위 제출의
    // lifecycle read를 기다리느라 아직 완료되지 않는다.
    let (shutdown_started_tx, shutdown_started_rx) = tokio::sync::oneshot::channel::<()>();
    let shutdown_engine = engine.clone();
    let shutdown_task = tokio::spawn(async move {
        let shutdown = shutdown_engine.shutdown();
        tokio::pin!(shutdown);
        let mut signal_once = Some(shutdown_started_tx);
        std::future::poll_fn(|cx| {
            let state = shutdown.as_mut().poll(cx);
            if let Some(tx) = signal_once.take() {
                let _ = tx.send(());
            }
            state
        })
        .await;
    });
    shutdown_started_rx
        .await
        .expect("shutdown future should have been polled once");
    assert!(
        !shutdown_task.is_finished(),
        "shutdown must wait for the blocked submission's lifecycle read guard"
    );
    // shutdown future를 실제로 취소한다. 취소가 확인된 뒤에도
    // shutdown_requested는 남아 있어야 새 제출과 Settings 변경이 거부된다.
    shutdown_task.abort();
    let join_error = shutdown_task
        .await
        .expect_err("the aborted shutdown task must not complete normally");
    assert!(
        join_error.is_cancelled(),
        "shutdown task must be cancelled: {join_error:?}"
    );

    let rejected_url = harness.site.url(&format!("/articles/{rejected_article}"));
    let submission_error =
        tokio::time::timeout(Duration::from_secs(2), engine.submit_text(&rejected_url))
            .await
            .expect("submit_text must reject as soon as shutdown_requested is set")
            .expect_err("submit_text must reject after shutdown is requested");
    assert_eq!(submission_error.code, ErrorCode::InternalError);
    assert!(
        submission_error
            .message
            .to_lowercase()
            .contains("shutting down"),
        "{}",
        submission_error.message
    );

    let rejected_root = harness
        .default_download_root
        .parent()
        .expect("download root under temp")
        .join("rejected-settings-root");
    let settings_error = tokio::time::timeout(
        Duration::from_secs(2),
        engine.update_settings(Settings {
            download_root: rejected_root.clone(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
        }),
    )
    .await
    .expect("update_settings must reject as soon as shutdown_requested is set")
    .expect_err("update_settings must reject after shutdown is requested");
    assert_eq!(settings_error.code, ErrorCode::InternalError);
    assert!(
        settings_error
            .message
            .to_lowercase()
            .contains("shutting down"),
        "{}",
        settings_error.message
    );
    assert_eq!(
        engine.settings().download_root,
        harness.default_download_root
    );
    assert!(
        !rejected_root.exists(),
        "a rejected Settings update must not run the folder probe"
    );

    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);
    tokio::time::timeout(Duration::from_secs(10), harness.close())
        .await
        .expect("closing the harness after the aborted shutdown timed out");
}
