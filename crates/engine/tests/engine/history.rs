use std::time::Duration;

use rusqlite::Connection;
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};

use crate::support::{
    collect_states_until_terminal, list_dir_sorted, staging_folder, submit_one_article,
    wait_for_terminal, DurableHarness, TestArticle, TestResponse, VALID_WEBP,
};
use hentaipaw_engine::{ErrorCode, JobStatus};

fn publish_article(harness: &DurableHarness, article_id: u64, title: &str, slide_count: u32) {
    let mut article = TestArticle::new(article_id);
    article.title = title.to_string();
    for number in 1..=slide_count {
        let path = format!("/cdn/{article_id}/{number}.webp");
        harness
            .site
            .serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        article.slide_urls.push(harness.site.url(&path));
    }
    harness.site.publish(&article);
}

async fn submit_and_wait(
    harness: &DurableHarness,
    article_id: u64,
) -> hentaipaw_engine::DownloadJob {
    let submitted = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    wait_for_terminal(harness.engine(), &submitted.id).await
}

#[tokio::test]
async fn completing_a_job_writes_history_with_article_fields_and_utc_completion_time() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_500_001;
    publish_article(&harness, article_id, "History Article", 2);

    let before = OffsetDateTime::now_utc();
    let job = submit_and_wait(&harness, article_id).await;
    let after = OffsetDateTime::now_utc();
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);

    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    let record = &history[0];
    assert_eq!(record.article_id, article_id);
    assert_eq!(record.title, "History Article");
    assert_eq!(
        record.source_url.as_str(),
        harness.site.url(&format!("/articles/{article_id}"))
    );
    assert_eq!(
        record.output_folder,
        Some(harness.default_download_root.join(article_id.to_string()))
    );
    assert_eq!(
        record.output_archive, None,
        "a folder-only completion reports no output archive"
    );
    assert_eq!(record.slide_count, 2);
    assert_eq!(
        record.completed_at.offset(),
        UtcOffset::UTC,
        "completion time must be recorded in UTC"
    );
    assert!(
        record.completed_at >= before && record.completed_at <= after,
        "completion time {} must fall between {before} and {after}",
        record.completed_at
    );

    let json = serde_json::to_value(record).expect("serialize Completed History record");
    assert_eq!(json["articleId"], article_id);
    assert_eq!(json["title"], "History Article");
    assert_eq!(
        json["sourceUrl"],
        harness.site.url(&format!("/articles/{article_id}"))
    );
    assert_eq!(
        json["outputFolder"],
        harness
            .default_download_root
            .join(article_id.to_string())
            .to_string_lossy()
            .as_ref()
    );
    assert!(json["outputArchive"].is_null());
    assert_eq!(json["slideCount"], 2);
    let completed_at = json["completedAt"]
        .as_str()
        .expect("completedAt is an RFC3339 string");
    assert!(
        completed_at.ends_with('Z') || completed_at.ends_with("+00:00"),
        "completedAt must express UTC: {completed_at}"
    );
    assert_eq!(
        OffsetDateTime::parse(completed_at, &Rfc3339).expect("parse completedAt"),
        record.completed_at
    );

    let connection = Connection::open(harness.database_path()).expect("open database");
    let mut statement = connection
        .prepare("PRAGMA foreign_key_list(completed_history)")
        .expect("read foreign keys");
    let foreign_keys = statement
        .query_map([], |row| row.get::<_, String>(2))
        .expect("map foreign keys")
        .map(|row| row.expect("foreign key column"))
        .collect::<Vec<_>>();
    assert!(
        foreign_keys.is_empty(),
        "Completed History must have no foreign key to jobs: {foreign_keys:?}"
    );
    harness.close().await;
}

#[tokio::test]
async fn completed_history_remains_after_files_are_moved_or_deleted_and_jobs_are_removed() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_500_002;
    publish_article(&harness, article_id, "Independence Article", 1);
    let job = submit_and_wait(&harness, article_id).await;
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    let record = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History")
        .pop()
        .expect("one history record");
    let folder = record
        .output_folder
        .clone()
        .expect("a folder-only history record has an output folder");
    assert!(folder.join("001.webp").is_file());

    let moved = harness
        .data_root
        .parent()
        .expect("temp root")
        .join("moved-output");
    std::fs::rename(&folder, &moved).expect("move the saved output folder");
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history"),
        vec![record.clone()],
        "moving the saved files must not change Completed History"
    );
    assert_eq!(
        harness.engine().snapshot().jobs[0].output_folder.as_deref(),
        Some(folder.as_path()),
        "the visible job keeps its last known output folder"
    );

    std::fs::remove_dir_all(&moved).expect("delete the moved output folder");
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history"),
        vec![record.clone()],
        "deleting the saved files must not change Completed History"
    );

    harness.close().await;
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute("DELETE FROM jobs", [])
            .expect("remove every visible Download Job row");
    }
    harness.open().await;
    assert!(
        harness.engine().snapshot().jobs.is_empty(),
        "the visible Download Job list is empty"
    );
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history"),
        vec![record],
        "Completed History must survive removal of the visible job list"
    );
    harness.close().await;
}

#[tokio::test]
async fn a_later_force_redownload_replaces_the_articles_history_record() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_500_003;

    publish_article(&harness, article_id, "First Title", 1);
    let first_job = submit_and_wait(&harness, article_id).await;
    assert_eq!(
        first_job.status,
        JobStatus::Completed,
        "{:?}",
        first_job.error
    );
    let first_record = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History")
        .pop()
        .expect("one history record");
    assert_eq!(first_record.title, "First Title");
    assert_eq!(first_record.slide_count, 1);

    tokio::time::sleep(Duration::from_millis(20)).await;
    publish_article(&harness, article_id, "Updated Title", 2);
    let forced = harness
        .engine()
        .force_redownload(&[article_id])
        .await
        .expect("force redownload the completed Article");
    assert_eq!(forced.added.len(), 1);
    let second_job = wait_for_terminal(harness.engine(), &forced.added[0].job_id).await;
    assert_eq!(
        second_job.status,
        JobStatus::Completed,
        "{:?}",
        second_job.error
    );
    assert_ne!(first_job.id, second_job.id);
    assert!(second_job.is_replacement);

    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(
        history.len(),
        1,
        "one Completed History record per Article id"
    );
    let updated = &history[0];
    assert_eq!(updated.article_id, article_id);
    assert_eq!(updated.title, "Updated Title");
    assert_eq!(
        updated.source_url, first_record.source_url,
        "the source URL stays the Article URL"
    );
    assert_eq!(
        updated.output_folder, first_record.output_folder,
        "the replacement overwrites the old output at the configured name"
    );
    assert_eq!(updated.slide_count, 2);
    assert!(
        updated.completed_at > first_record.completed_at,
        "a later completion must update the completion time: {} <= {}",
        updated.completed_at,
        first_record.completed_at
    );
    assert_eq!(
        std::fs::read(
            updated
                .output_folder
                .as_ref()
                .expect("updated history has a folder")
                .join("002.webp")
        )
        .expect("read updated Slide"),
        VALID_WEBP
    );
    let first_folder = first_record
        .output_folder
        .as_ref()
        .expect("first history has a folder");
    assert_eq!(
        list_dir_sorted(first_folder),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"],
        "the old output was replaced by the new result, not kept beside it"
    );
    assert_eq!(
        std::fs::read(first_folder.join("001.webp")).expect("read first Slide"),
        VALID_WEBP
    );
    assert_eq!(
        harness.engine().snapshot().jobs.len(),
        1,
        "the superseded completed job disappears from the list"
    );
    assert_eq!(
        harness.engine().snapshot().jobs[0].id,
        second_job.id,
        "only the replacement completed job remains"
    );

    harness.reopen().await;
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after restart"),
        vec![updated.clone()]
    );
    harness.close().await;
}

#[tokio::test]
async fn completion_is_atomic_when_writing_completed_history_fails() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_500_004;
    publish_article(&harness, article_id, "Blocked History", 2);
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_history_insert BEFORE INSERT ON completed_history
                 BEGIN SELECT RAISE(ABORT, 'history insert blocked'); END;",
            )
            .expect("install failing history trigger");
    }

    let receiver = harness.engine().subscribe();
    let submitted = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let (job, seen) = collect_states_until_terminal(receiver, &submitted.id).await;

    assert_eq!(
        job.status,
        JobStatus::Failed,
        "the job must not be completed when its history row cannot be written: {:?}",
        job.error
    );
    assert!(
        seen.iter()
            .all(|(_, state)| state.status != JobStatus::Completed),
        "no snapshot may report Completed before the completion transaction commits"
    );
    let error = job.error.expect("explicit storage failure");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(harness.database_path().to_string_lossy().as_ref())
    );
    assert!(
        error.message.contains("history insert blocked")
            && error.message.contains("Completed History"),
        "the error should name Completed History and the SQLite failure: {}",
        error.message
    );
    assert!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read Completed History")
            .is_empty(),
        "no Completed History record may exist after the rolled-back transaction"
    );
    assert!(
        job.output_folder.is_none(),
        "실패한 Download Job의 outputFolder는 null이어야 한다"
    );
    let folder = harness.default_download_root.join(article_id.to_string());
    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"],
        "공개된 Slide 파일은 디스크에 남아 있어야 한다"
    );
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    assert!(
        !staging.exists(),
        "최종 폴더로 옮긴 staging 폴더는 남지 않는다"
    );

    // terminal 스냅샷과 그 결과를 확인했다. shutdown이 worker와 데이터베이스
    // 작업을 기다린 뒤 같은 data root를 다시 연다.
    harness.engine().shutdown().await;
    harness.reopen().await;
    let restored = harness.engine().snapshot();
    assert_eq!(restored.jobs.len(), 1);
    assert_eq!(
        restored.jobs[0].status,
        JobStatus::Failed,
        "the rolled-back job must be persisted as Failed, never Completed"
    );
    assert_eq!(
        restored.jobs[0].error.as_ref().map(|error| error.code),
        Some(ErrorCode::StorageError)
    );
    assert!(harness
        .engine()
        .completed_history()
        .await
        .expect("read history after restart")
        .is_empty());
    harness.close().await;
}

#[tokio::test]
async fn a_completion_with_blocked_history_and_blocked_fallback_is_recovered_with_history() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_500_010u64;
    publish_article(
        &harness,
        article_id,
        "Recovered After Failed Closing Writes",
        1,
    );
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_history_insert_after_fallback
                 BEFORE INSERT ON completed_history
                 BEGIN SELECT RAISE(ABORT, 'history insert blocked'); END;
                 CREATE TRIGGER refuse_failed_state_update
                 BEFORE UPDATE ON jobs
                 WHEN NEW.status = 'failed'
                 BEGIN SELECT RAISE(ABORT, 'failed state blocked'); END;",
            )
            .expect("install the two closing-write triggers");
    }

    let receiver = harness.engine().subscribe();
    let submitted = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let (job, seen) = collect_states_until_terminal(receiver, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Failed);
    assert_eq!(
        job.error.as_ref().map(|error| error.code),
        Some(ErrorCode::StorageError)
    );
    assert!(
        seen.iter()
            .all(|(_, state)| state.status != JobStatus::Completed),
        "no snapshot may report Completed when writing its history failed"
    );
    assert!(harness
        .engine()
        .completed_history()
        .await
        .expect("read history while triggers are installed")
        .is_empty());

    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch(
                "DROP TRIGGER refuse_history_insert_after_fallback;
                 DROP TRIGGER refuse_failed_state_update;",
            )
            .expect("remove the closing-write triggers");
    }
    let requests_before_reopen = harness.site.request_paths().len();
    // terminal 스냅샷과 그 결과를 확인했다. shutdown이 worker와 데이터베이스
    // 작업을 기다린 뒤 트리거를 제거한 상태로 다시 연다.
    harness.engine().shutdown().await;
    harness.reopen().await;
    let recovered = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        recovered.status,
        JobStatus::Completed,
        "the unfinished row must be recovered once writes succeed again: {:?}",
        recovered.error
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_reopen,
        "최종 폴더가 모든 Slide를 검증된 상태로 갖고 있으면 네트워크 요청 없이 완료만 기록한다"
    );
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history after recovery");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].article_id, article_id);
    assert_eq!(
        history[0].output_folder,
        Some(harness.default_download_root.join(article_id.to_string()))
    );
    assert_eq!(harness.engine().snapshot().jobs.len(), 1);
    harness.close().await;
}
