//! 이슈 #12 구현 계약 11~15: 목록 정리, 완료 기록 초기화, 로컬 파일 삭제.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use hentaipaw_engine::{
    DownloadJob, EngineError, EngineSnapshot, ErrorCode, JobStatus, OutputMode, Settings, TrashBin,
};

use crate::redownload::{
    backup_folder, complete_article, force_redownload_job, replacement_job_row, settings_for,
    wait_for_cleanup_at,
};
use crate::support::{
    article_url, assert_archive_contents, assert_folder_contents, create_directory_junction,
    open_handle_blocking_rename, publish_slides, staging_folder, stored_paths, submit_one_article,
    wait_for_condition, wait_for_job, wait_for_terminal, DurableHarness, TestArticle, TestResponse,
    STALL_TIMEOUT, VALID_JPEG, VALID_PNG, VALID_WEBP,
};

fn tree_snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    fn visit(root: &Path, dir: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) {
        let mut entries = fs::read_dir(dir)
            .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
            .map(|entry| entry.expect("directory entry"))
            .collect::<Vec<_>>();
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let file_type = entry.file_type().expect("entry file type");
            if file_type.is_dir() {
                visit(root, &path, out);
            } else if file_type.is_file() {
                out.push((
                    path.strip_prefix(root)
                        .expect("path under root")
                        .to_path_buf(),
                    fs::read(&path)
                        .unwrap_or_else(|error| panic!("read {}: {error}", path.display())),
                ));
            }
        }
    }
    let mut out = Vec::new();
    if root.exists() {
        visit(root, root, &mut out);
    }
    out
}

fn job_row(database_path: &Path, job_id: &str) -> Option<Vec<Option<String>>> {
    use rusqlite::OptionalExtension;
    let connection = rusqlite::Connection::open(database_path).expect("open database for job row");
    connection
        .query_row(
            "SELECT status, output_folder, output_archive,
                    replacement_backup_folder, replacement_backup_archive, final_folder
             FROM jobs WHERE id = ?1",
            [job_id],
            |row| (0..6).map(|index| row.get(index)).collect(),
        )
        .optional()
        .expect("read job row")
}

fn job_ids(snapshot: &EngineSnapshot) -> Vec<String> {
    snapshot.jobs.iter().map(|job| job.id.clone()).collect()
}

fn job_by_id<'a>(snapshot: &'a EngineSnapshot, job_id: &str) -> &'a DownloadJob {
    snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .unwrap_or_else(|| panic!("job {job_id} missing from snapshot"))
}

async fn failed_job_with_one_slide(harness: &DurableHarness, article_id: u64) -> DownloadJob {
    let site = &harness.site;
    let first = format!("/cdn/{article_id}/1.webp");
    let second = format!("/cdn/{article_id}/2.webp");
    site.serve(&first, TestResponse::bytes(VALID_WEBP.to_vec()));
    site.serve(&second, TestResponse::status(500));
    let mut article = TestArticle::new(article_id);
    article.title = format!("Failed {article_id}");
    article.slide_urls = vec![site.url(&first), site.url(&second)];
    site.publish(&article);
    let submitted = submit_one_article(harness.engine(), &article_url(site, article_id)).await;
    let failed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        failed.status,
        JobStatus::Failed,
        "error: {:?}",
        failed.error
    );
    assert_eq!(failed.progress.completed, 1);
    failed
}

async fn cancelled_job(harness: &DurableHarness, article_id: u64) -> DownloadJob {
    let paths = publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let gate = harness.site.hold_response(&paths[0]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
    })
    .await;
    let snapshot = harness
        .engine()
        .cancel_job(&submitted.id)
        .await
        .expect("cancel downloading job");
    let cancelled = job_by_id(&snapshot, &submitted.id).clone();
    assert_eq!(cancelled.status, JobStatus::Cancelled);
    gate.release();
    cancelled
}

async fn failed_replacement_with_locked_backup(
    harness: &DurableHarness,
    article_id: u64,
) -> (DownloadJob, PathBuf, PathBuf, std::fs::File, std::fs::File) {
    let root = harness.default_download_root.clone();
    let old_folder = root.join(article_id.to_string());
    complete_article(harness, article_id, &[VALID_WEBP]).await;
    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    let backup = backup_folder(&root, &job_id);
    gate.release();
    wait_for_condition("old folder moved to its backup name", || {
        backup.join("001.webp").is_file() && !old_folder.exists()
    })
    .await;
    let backup_handle = open_handle_blocking_rename(&backup.join("001.webp"));
    let failed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.clone().expect("replacement failure detail");
    assert_eq!(
        error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{error:?}"
    );
    (failed, old_folder, backup, staging_handle, backup_handle)
}

async fn completed_replacement_with_locked_pending_backup(
    harness: &DurableHarness,
    article_id: u64,
) -> (DownloadJob, PathBuf, PathBuf, fs::File) {
    let root = harness.default_download_root.clone();
    let old_folder = root.join(article_id.to_string());
    complete_article(harness, article_id, &[VALID_WEBP]).await;
    let paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&paths[1]);
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let backup = backup_folder(&root, &job_id);
    wait_for_condition("old folder moved to its backup name", || {
        backup.join("001.webp").is_file() && !old_folder.exists()
    })
    .await;
    let backup_handle = open_handle_blocking_rename(&backup.join("001.webp"));
    drop(staging_handle);
    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let output = completed.output_folder.clone().expect("completed folder");
    wait_for_condition(
        "new output placed while pending backup cleanup waits",
        || output.join("001.webp").is_file() && output.join("002.webp").is_file(),
    )
    .await;
    (completed, backup, output, backup_handle)
}

async fn wait_for_staging_gone(harness: &DurableHarness, job_id: &str) {
    let staging = staging_folder(&harness.database_path(), job_id);
    wait_for_condition("completed job staging cleanup", || !staging.exists()).await;
}

#[tokio::test]
async fn reset_completed_history_clears_only_completed_history_and_allows_resubmitting() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_604_001u64;
    let folder = root.join(article_id.to_string());
    let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
    assert_eq!(completed.status, JobStatus::Completed);
    wait_for_cleanup_at(&root).await;

    let before_jobs = harness.engine().snapshot();
    let before_files = tree_snapshot(&root);
    let before_row = job_row(&harness.database_path(), &completed.id);

    harness
        .engine()
        .reset_completed_history()
        .await
        .expect("reset Completed History");

    assert!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read Completed History after reset")
            .is_empty(),
        "reset removes every Completed History record"
    );
    assert_eq!(
        harness.engine().snapshot(),
        before_jobs,
        "reset must not change the Download Job list or its revision"
    );
    assert_eq!(tree_snapshot(&root), before_files, "reset keeps files");
    assert_eq!(job_row(&harness.database_path(), &completed.id), before_row);

    harness.close().await;
    harness.open().await;
    assert!(harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History after restart")
        .is_empty());
    assert_eq!(
        harness.engine().snapshot().jobs,
        before_jobs.jobs,
        "a restart keeps the same jobs"
    );
    assert_eq!(tree_snapshot(&root), before_files);

    let result = harness
        .engine()
        .submit_text(&article_url(&harness.site, article_id))
        .await
        .expect("resubmit the same Article after resetting history");
    assert_eq!(result.already_downloaded.len(), 0);
    assert_eq!(result.duplicates.len(), 0);
    assert_eq!(result.added.len(), 1);
    let new_id = result.added[0].job_id.clone();
    let new_job = wait_for_terminal(harness.engine(), &new_id).await;
    assert_eq!(new_job.status, JobStatus::Completed, "{:?}", new_job.error);
    assert_eq!(
        new_job.output_folder.as_deref(),
        Some(root.join(format!("{article_id} (2)")).as_path()),
        "the old files stay, so the new normal job takes the next free name"
    );
    assert_folder_contents(&folder, &[VALID_WEBP]);
    assert_eq!(
        harness.engine().snapshot().jobs.len(),
        2,
        "both the old job and the newly added job remain in the list"
    );
    harness.close().await;
}

#[tokio::test]
async fn clearance_cleanup_protected_paths_include_root_outputs_history_and_unfinished_staging() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let old_root = harness.default_download_root.clone();

    let history_job = complete_article(&harness, 9_604_801, &[VALID_WEBP]).await;
    assert_eq!(
        history_job.status,
        JobStatus::Completed,
        "{:?}",
        history_job.error
    );
    let history_folder = history_job.output_folder.clone().expect("history folder");
    let history_archive = history_job.output_archive.clone().expect("history archive");
    let removed = harness
        .engine()
        .remove_job(&history_job.id)
        .await
        .expect("remove completed job from the list");
    assert!(
        removed.jobs.iter().all(|job| job.id != history_job.id),
        "the completed job must leave the list while its history remains"
    );

    let listed_job = complete_article(&harness, 9_604_802, &[VALID_WEBP]).await;
    assert_eq!(
        listed_job.status,
        JobStatus::Completed,
        "{:?}",
        listed_job.error
    );
    let listed_folder = listed_job.output_folder.clone().expect("listed folder");
    let listed_archive = listed_job.output_archive.clone().expect("listed archive");

    let failed = failed_job_with_one_slide(&harness, 9_604_803).await;
    let staging = staging_folder(&harness.database_path(), &failed.id);
    assert!(
        staging.starts_with(&old_root),
        "the failed job staging must be under the captured download root"
    );

    let new_root = old_root
        .parent()
        .expect("download root parent")
        .join("moved-downloads");
    let mut settings = harness.engine().settings();
    settings.download_root = new_root.clone();
    harness
        .engine()
        .update_settings(settings)
        .await
        .expect("move the current download root");

    let paths = harness
        .engine()
        .clearance_cleanup_protected_paths()
        .expect("collect protected paths");
    for (label, expected) in [
        ("current download root", new_root),
        ("listed output folder", listed_folder),
        ("listed output archive", listed_archive),
        ("history output folder", history_folder),
        ("history output archive", history_archive),
        ("unfinished job staging", staging),
    ] {
        assert!(
            paths.iter().any(|path| path == &expected),
            "{label} {} missing from {paths:?}",
            expected.display()
        );
    }
    harness.close().await;
}

#[tokio::test]
async fn clearance_cleanup_protected_paths_fail_when_saved_records_cannot_be_read() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let connection = rusqlite::Connection::open(harness.database_path())
        .expect("open database to make history unreadable");
    connection
        .execute_batch("ALTER TABLE completed_history RENAME TO completed_history_unreadable;")
        .expect("make Completed History unreadable");
    drop(connection);

    let error = harness
        .engine()
        .clearance_cleanup_protected_paths()
        .expect_err("unreadable saved records must not be treated as empty");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    harness.close().await;
}

#[tokio::test]
async fn reset_completed_history_storage_failure_leaves_history_jobs_and_files_intact() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    complete_article(&harness, 9_604_011u64, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    {
        let connection = rusqlite::Connection::open(harness.database_path())
            .expect("open database for failing history delete trigger");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_history_delete BEFORE DELETE ON completed_history
                 BEGIN SELECT RAISE(ABORT, 'history delete blocked'); END;",
            )
            .expect("install failing history delete trigger");
    }
    let before_jobs = harness.engine().snapshot();
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");
    let before_files = tree_snapshot(&root);

    let error = harness
        .engine()
        .reset_completed_history()
        .await
        .expect_err("a failing history delete must reject the reset");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after failure"),
        before_history
    );
    assert_eq!(harness.engine().snapshot(), before_jobs);
    assert_eq!(tree_snapshot(&root), before_files);

    {
        let connection = rusqlite::Connection::open(harness.database_path())
            .expect("open database to remove trigger");
        connection
            .execute_batch("DROP TRIGGER refuse_history_delete;")
            .expect("remove failing history delete trigger");
    }
    harness
        .engine()
        .reset_completed_history()
        .await
        .expect("reset after removing the trigger");
    assert!(harness
        .engine()
        .completed_history()
        .await
        .expect("read history")
        .is_empty());
    harness.close().await;
}

#[tokio::test]
async fn remove_job_removes_completed_failed_and_cancelled_jobs_and_survives_restart() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();

    let completed_article = 9_604_101u64;
    let completed = complete_article(&harness, completed_article, &[VALID_WEBP]).await;
    let completed_folder = completed.output_folder.clone().expect("completed folder");
    let completed_files = tree_snapshot(&completed_folder);

    let failed = failed_job_with_one_slide(&harness, 9_604_102u64).await;
    let failed_staging = staging_folder(&harness.database_path(), &failed.id);
    assert!(failed_staging.join("001.webp").is_file());

    let cancelled = cancelled_job(&harness, 9_604_103u64).await;
    let cancelled_staging = staging_folder(&harness.database_path(), &cancelled.id);
    assert!(
        !cancelled_staging.exists(),
        "cancel already cleans the cancelled job's staging"
    );

    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let after_completed = harness
        .engine()
        .remove_job(&completed.id)
        .await
        .expect("remove completed job");
    assert!(!job_ids(&after_completed).contains(&completed.id));
    assert_eq!(
        tree_snapshot(&completed_folder),
        completed_files,
        "removing a completed job keeps its outputs"
    );

    let after_failed = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect("remove failed job");
    assert!(!job_ids(&after_failed).contains(&failed.id));
    assert!(
        !failed_staging.exists(),
        "removing a failed job deletes its staging files"
    );
    assert!(!root.join(".hentaipaw-staging").exists());

    let after_cancelled = harness
        .engine()
        .remove_job(&cancelled.id)
        .await
        .expect("remove cancelled job");
    assert!(after_cancelled.jobs.is_empty());

    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after removals"),
        before_history,
        "list removal keeps Completed History"
    );
    assert_eq!(tree_snapshot(&completed_folder), completed_files);
    assert!(job_row(&harness.database_path(), &completed.id).is_none());
    assert!(job_row(&harness.database_path(), &failed.id).is_none());
    assert!(job_row(&harness.database_path(), &cancelled.id).is_none());

    harness.close().await;
    harness.open().await;
    assert!(
        harness.engine().snapshot().jobs.is_empty(),
        "removed jobs stay removed after restart"
    );
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after restart"),
        before_history
    );
    assert_eq!(tree_snapshot(&completed_folder), completed_files);
    harness.close().await;
}

#[tokio::test]
async fn remove_job_does_nothing_for_a_missing_or_unfinished_job() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let paths = publish_slides(&harness.site, 9_604_201u64, &[VALID_PNG]);
    let gate = harness.site.hold_response(&paths[0]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, 9_604_201u64)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
    })
    .await;

    let before = harness.engine().snapshot();
    let missing = harness
        .engine()
        .remove_job("missing-job")
        .await
        .expect("missing job is a quiet no-op");
    assert_eq!(missing, before);
    let downloading = harness
        .engine()
        .remove_job(&submitted.id)
        .await
        .expect("downloading job is a quiet no-op");
    assert_eq!(downloading, before);
    assert_eq!(
        job_ids(&harness.engine().snapshot()),
        vec![submitted.id.clone()]
    );

    let paused_snapshot = harness
        .engine()
        .pause_job(&submitted.id)
        .await
        .expect("pause the downloading job");
    assert_eq!(
        job_by_id(&paused_snapshot, &submitted.id).status,
        JobStatus::Paused
    );
    let before_paused = harness.engine().snapshot();
    let paused = harness
        .engine()
        .remove_job(&submitted.id)
        .await
        .expect("paused job is a quiet no-op");
    assert_eq!(paused, before_paused);
    gate.release();
    harness
        .engine()
        .cancel_job(&submitted.id)
        .await
        .expect("clean up the paused job");
    wait_for_cleanup_at(&root).await;
    harness.close().await;
}

#[tokio::test]
async fn removing_a_failed_job_deletes_its_temporary_files() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let failed = failed_job_with_one_slide(&harness, 9_604_301u64).await;
    let staging = staging_folder(&harness.database_path(), &failed.id);
    assert!(staging.join("001.webp").is_file());
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let snapshot = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect("remove failed job");
    assert!(snapshot.jobs.is_empty());
    assert!(
        !staging.exists(),
        "the failed job's staging folder is removed"
    );
    assert!(!root.join(".hentaipaw-staging").exists());
    assert!(job_row(&harness.database_path(), &failed.id).is_none());
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after removal"),
        before_history
    );
    harness.close().await;
}

#[tokio::test]
async fn removing_a_failed_job_keeps_it_when_temporary_files_cannot_be_removed() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let failed = failed_job_with_one_slide(&harness, 9_604_311u64).await;
    let staging = staging_folder(&harness.database_path(), &failed.id);
    let locked = staging.join("001.webp");
    let handle = open_handle_blocking_rename(&locked);

    let error = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect_err("a locked temporary file must keep the job in the list");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(locked.to_string_lossy().as_ref())
    );
    assert!(job_by_id(&harness.engine().snapshot(), &failed.id).status == JobStatus::Failed);
    assert!(locked.is_file(), "the locked temporary file is still there");
    assert!(job_row(&harness.database_path(), &failed.id).is_some());

    drop(handle);
    let snapshot = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect("remove the failed job after the handle is released");
    assert!(snapshot.jobs.is_empty());
    assert!(!staging.exists());
    assert!(job_row(&harness.database_path(), &failed.id).is_none());
    harness.close().await;
}

#[tokio::test]
async fn removing_a_failed_replacement_restores_its_backup_and_removes_staging() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_604_401u64;
    let (failed, old_folder, backup, staging_handle, backup_handle) =
        failed_replacement_with_locked_backup(&harness, article_id).await;
    let staging = staging_folder(&harness.database_path(), &failed.id);
    let old_completed_id = harness
        .engine()
        .snapshot()
        .jobs
        .iter()
        .find(|job| job.article_id == article_id && job.status == JobStatus::Completed)
        .expect("old completed job")
        .id
        .clone();
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let error = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect_err("the locked backup cannot be restored yet");
    assert_eq!(
        error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{error:?}"
    );
    assert_eq!(
        error.path.as_deref(),
        Some(backup.to_string_lossy().as_ref())
    );
    assert!(
        job_by_id(&harness.engine().snapshot(), &failed.id).status == JobStatus::Failed,
        "a failed restore leaves the failed job in the list"
    );
    assert!(backup.join("001.webp").is_file());
    assert!(!old_folder.exists());
    assert!(staging.join("001.webp").is_file());

    drop(staging_handle);
    drop(backup_handle);
    let snapshot = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect("removing restores the backup and then removes the job");
    assert_eq!(job_ids(&snapshot), vec![old_completed_id]);
    assert!(!backup.exists(), "the backup is restored and gone");
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert!(!staging.exists(), "staging is cleaned after the restore");
    assert!(!root.join(".hentaipaw-staging").exists());
    assert!(job_row(&harness.database_path(), &failed.id).is_none());
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after removal"),
        before_history,
        "restoring the old files leaves Completed History unchanged"
    );
    harness.close().await;
}

#[tokio::test]
async fn removing_a_completed_job_cleans_its_leftover_staging_before_deleting_the_row() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let completed = complete_article(&harness, 9_604_551u64, &[VALID_WEBP]).await;
    let output = completed.output_folder.clone().expect("completed folder");
    let staging = staging_folder(&harness.database_path(), &completed.id);
    wait_for_cleanup_at(&root).await;
    fs::create_dir_all(&staging).expect("recreate a leftover staging folder");
    fs::write(staging.join("001.webp"), VALID_WEBP).expect("write leftover staging file");
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));

    let error = harness
        .engine()
        .remove_job(&completed.id)
        .await
        .expect_err("a locked leftover staging file keeps the completed job");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert!(harness
        .engine()
        .snapshot()
        .jobs
        .iter()
        .any(|job| job.id == completed.id));
    assert!(staging.join("001.webp").is_file());

    drop(handle);
    let snapshot = harness
        .engine()
        .remove_job(&completed.id)
        .await
        .expect("the leftover staging is cleaned and the row is removed");
    assert!(snapshot.jobs.is_empty());
    assert!(!staging.exists());
    assert!(!root.join(".hentaipaw-staging").exists());
    assert_folder_contents(&output, &[VALID_WEBP]);
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_job_waits_for_a_just_finished_jobs_worker_cleanup() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Cbz, true).await;
    let root = harness.default_download_root.clone();
    let completed = complete_article(&harness, 9_604_612u64, &[VALID_WEBP; 32]).await;
    let archive = completed.output_archive.clone().expect("completed archive");
    let archive_bytes = fs::read(&archive).expect("read completed archive");
    let staging = staging_folder(&harness.database_path(), &completed.id);

    let snapshot = harness
        .engine()
        .remove_job(&completed.id)
        .await
        .expect("removing while the worker cleans up its staging must not race");
    assert!(snapshot.jobs.is_empty());
    assert!(!staging.exists(), "the staging folder is gone");
    assert!(
        !root.join(".hentaipaw-staging").exists(),
        "the empty staging parent is gone"
    );
    assert_eq!(
        fs::read(&archive).expect("read archive after removal"),
        archive_bytes,
        "removing the completed job leaves its archive in place"
    );
    assert!(job_row(&harness.database_path(), &completed.id).is_none());
    harness.close().await;
}

#[tokio::test]
async fn clear_completed_jobs_removes_only_completed_jobs_and_survives_restart() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;

    let completed_a = complete_article(&harness, 9_604_601u64, &[VALID_WEBP]).await;
    let completed_b = complete_article(&harness, 9_604_602u64, &[VALID_JPEG]).await;
    let folder_a = completed_a.output_folder.clone().expect("folder a");
    let folder_b = completed_b.output_folder.clone().expect("folder b");
    wait_for_staging_gone(&harness, &completed_a.id).await;
    wait_for_staging_gone(&harness, &completed_b.id).await;

    let failed = failed_job_with_one_slide(&harness, 9_604_603u64).await;
    let failed_staging = staging_folder(&harness.database_path(), &failed.id);
    let cancelled = cancelled_job(&harness, 9_604_604u64).await;
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let snapshot = harness
        .engine()
        .clear_completed_jobs()
        .await
        .expect("clear completed jobs");
    let remaining = job_ids(&snapshot);
    assert!(remaining.contains(&failed.id));
    assert!(remaining.contains(&cancelled.id));
    assert!(!remaining.contains(&completed_a.id));
    assert!(!remaining.contains(&completed_b.id));
    assert_folder_contents(&folder_a, &[VALID_WEBP]);
    assert_folder_contents(&folder_b, &[VALID_JPEG]);
    assert!(
        failed_staging.join("001.webp").is_file(),
        "failed job staging is not touched by clearing completed jobs"
    );
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after clear"),
        before_history
    );
    assert!(job_row(&harness.database_path(), &completed_a.id).is_none());
    assert!(job_row(&harness.database_path(), &completed_b.id).is_none());

    let unchanged = harness.engine().snapshot();
    let cleared_again = harness
        .engine()
        .clear_completed_jobs()
        .await
        .expect("clearing with no completed jobs is a no-op");
    assert_eq!(cleared_again, unchanged);

    harness.close().await;
    harness.open().await;
    let after_restart = job_ids(&harness.engine().snapshot());
    assert!(after_restart.contains(&failed.id));
    assert!(after_restart.contains(&cancelled.id));
    assert!(!after_restart.contains(&completed_a.id));
    assert!(!after_restart.contains(&completed_b.id));
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after restart"),
        before_history
    );
    assert_folder_contents(&folder_a, &[VALID_WEBP]);
    assert_folder_contents(&folder_b, &[VALID_JPEG]);
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clear_completed_jobs_waits_for_a_just_finished_jobs_worker_cleanup() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Cbz, true).await;
    let root = harness.default_download_root.clone();

    // .cbz 모드는 완료 직후에도 staging에 Slide 파일이 남아 있어 worker의
    // 뒤처리와 clear가 같은 파일을 동시에 지울 수 있다. 완료를 본 즉시 clear를
    // 호출해도 오류 없이 worker 뒤처리가 끝난 뒤 정리되어야 한다.
    let completed = complete_article(&harness, 9_604_611u64, &[VALID_WEBP; 32]).await;
    let archive = completed.output_archive.clone().expect("completed archive");
    let archive_bytes = fs::read(&archive).expect("read completed archive");
    let staging = staging_folder(&harness.database_path(), &completed.id);
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let snapshot = harness
        .engine()
        .clear_completed_jobs()
        .await
        .expect("clearing while the worker cleans up its staging must not race");
    assert!(snapshot.jobs.is_empty());
    assert!(!staging.exists(), "the staging folder is gone");
    assert!(
        !root.join(".hentaipaw-staging").exists(),
        "the empty staging parent is gone"
    );
    assert_eq!(
        fs::read(&archive).expect("read archive after clear"),
        archive_bytes,
        "clearing leaves the completed archive in place"
    );
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after clear"),
        before_history
    );
    assert!(job_row(&harness.database_path(), &completed.id).is_none());

    harness.close().await;
    harness.open().await;
    assert!(harness.engine().snapshot().jobs.is_empty());
    assert_eq!(
        fs::read(&archive).expect("read archive after restart"),
        archive_bytes
    );
    harness.close().await;
}

/// 완료 항목 비우기와 완료 작업 하나 제거는 남은 백업 정리를 기다리지 않는다.
/// 완료 작업 행에는 백업 기록이 없고, `pending_cleanup`이 목록과 무관하게 남아
/// 잠금이 풀린 뒤 다음 시작에서 백업을 지운다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completed_job_removal_and_clear_do_not_wait_for_pending_backup_cleanup() {
    for (index, command) in ["remove", "clear"].into_iter().enumerate() {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        settings_for(&harness, "{id}", OutputMode::Folder, true).await;
        let root = harness.default_download_root.clone();
        let normal_article = 9_604_651u64 + index as u64 * 10;
        let replacement_article = 9_604_652u64 + index as u64 * 10;
        let normal = complete_article(&harness, normal_article, &[VALID_WEBP]).await;
        let normal_folder = normal.output_folder.clone().expect("normal folder");
        wait_for_staging_gone(&harness, &normal.id).await;
        let (replacement, backup, replacement_output, backup_handle) =
            completed_replacement_with_locked_pending_backup(&harness, replacement_article).await;
        let before_history = harness
            .engine()
            .completed_history()
            .await
            .expect("read history");
        assert!(backup.join("001.webp").is_file());
        let replacement_row =
            job_row(&harness.database_path(), &replacement.id).expect("replacement row");
        assert!(
            replacement_row[3].is_none() && replacement_row[4].is_none(),
            "a completed row has no backup records: {replacement_row:?}"
        );

        let snapshot = match command {
            "remove" => harness
                .engine()
                .remove_job(&replacement.id)
                .await
                .expect("remove a completed job while its pending backup is locked"),
            "clear" => harness
                .engine()
                .clear_completed_jobs()
                .await
                .expect("clear completed jobs while a pending backup is locked"),
            _ => unreachable!(),
        };
        match command {
            "remove" => {
                assert_eq!(job_ids(&snapshot), vec![normal.id.clone()]);
                assert!(job_row(&harness.database_path(), &replacement.id).is_none());
            }
            "clear" => {
                assert!(snapshot.jobs.is_empty());
                assert!(job_row(&harness.database_path(), &normal.id).is_none());
                assert!(job_row(&harness.database_path(), &replacement.id).is_none());
            }
            _ => unreachable!(),
        }
        assert!(
            backup.join("001.webp").is_file(),
            "the locked pending backup stays until cleanup can remove it"
        );
        assert_folder_contents(&normal_folder, &[VALID_WEBP]);
        assert_folder_contents(&replacement_output, &[VALID_PNG, VALID_JPEG]);
        assert_eq!(
            harness
                .engine()
                .completed_history()
                .await
                .expect("read history after the list command"),
            before_history,
            "list cleanup keeps Completed History"
        );

        drop(backup_handle);
        harness.close().await;
        harness.open().await;
        assert!(
            !backup.exists(),
            "the pending backup is cleaned on the next start"
        );
        assert!(!root.join(".hentaipaw-staging").exists());
        assert_eq!(
            harness.engine().snapshot().jobs.len(),
            if command == "remove" { 1 } else { 0 }
        );
        assert_folder_contents(&normal_folder, &[VALID_WEBP]);
        assert_folder_contents(&replacement_output, &[VALID_PNG, VALID_JPEG]);
        assert_eq!(
            harness
                .engine()
                .completed_history()
                .await
                .expect("read history after restart"),
            before_history
        );
        harness.close().await;
    }
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_job_waits_for_a_pending_staging_parent_deletion() {
    use crate::support::open_delete_pending_folder;

    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let failed = failed_job_with_one_slide(&harness, 9_604_701u64).await;
    let staging = staging_folder(&harness.database_path(), &failed.id);
    let staging_parent = root.join(".hentaipaw-staging");
    assert!(staging.is_dir());
    fs::remove_dir_all(&staging).expect("remove staging folder so only the parent remains");
    assert!(staging_parent.is_dir());
    let pending = open_delete_pending_folder(&staging_parent);

    let release = async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(pending);
    };
    let (result, ()) = tokio::join!(harness.engine().remove_job(&failed.id), release);

    let snapshot = result.expect("삭제 대기가 끝나면 작업을 목록에서 지워야 한다");
    assert!(!job_ids(&snapshot).contains(&failed.id));
    assert!(job_row(&harness.database_path(), &failed.id).is_none());
    harness.close().await;
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clear_completed_jobs_waits_for_a_pending_staging_parent_deletion() {
    use crate::support::open_delete_pending_folder;

    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let completed_a = complete_article(&harness, 9_604_711u64, &[VALID_WEBP]).await;
    let completed_b = complete_article(&harness, 9_604_712u64, &[VALID_JPEG]).await;
    wait_for_cleanup_at(&root).await;
    let staging_parent = root.join(".hentaipaw-staging");
    fs::create_dir_all(&staging_parent).expect("create empty staging parent");
    let pending = open_delete_pending_folder(&staging_parent);

    let release = async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(pending);
    };
    let (result, ()) = tokio::join!(harness.engine().clear_completed_jobs(), release);

    let snapshot = result.expect("삭제 대기가 끝나면 완료 작업을 모두 지워야 한다");
    assert!(snapshot.jobs.is_empty(), "{:?}", job_ids(&snapshot));
    assert!(job_row(&harness.database_path(), &completed_a.id).is_none());
    assert!(job_row(&harness.database_path(), &completed_b.id).is_none());
    harness.close().await;
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clear_completed_jobs_bounds_retries_while_other_jobs_progress() {
    use crate::support::open_delete_pending_folder;

    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let main_root = harness.default_download_root.clone();
    let other_root = main_root.with_file_name("other-downloads");
    let mut main_completed = Vec::new();
    for offset in 0..4u64 {
        main_completed.push(complete_article(&harness, 9_604_811u64 + offset, &[VALID_WEBP]).await);
    }
    wait_for_cleanup_at(&main_root).await;

    harness
        .engine()
        .update_settings(Settings {
            download_root: other_root.clone(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
            output_mode: OutputMode::Folder,
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        })
        .await
        .expect("switch to the other download root");
    let other_completed = complete_article(&harness, 9_604_815u64, &[VALID_PNG]).await;
    wait_for_cleanup_at(&other_root).await;

    let main_parent = main_root.join(".hentaipaw-staging");
    fs::create_dir_all(&main_parent).expect("create empty main staging parent");
    let pending = open_delete_pending_folder(&main_parent);
    let started = Instant::now();
    let clear = harness.engine().clear_completed_jobs();
    let during = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let snapshot_started = Instant::now();
        let snapshot = harness.engine().snapshot();
        let snapshot_elapsed = snapshot_started.elapsed();
        assert!(
            snapshot_elapsed < Duration::from_secs(1),
            "상태 조회가 기다림 때문에 멈추면 안 된다: {snapshot_elapsed:?}"
        );
        assert!(snapshot
            .jobs
            .iter()
            .any(|job| job.id == main_completed[0].id && job.status == JobStatus::Completed));
        let new_paths = publish_slides(&harness.site, 9_604_816u64, &[VALID_WEBP, VALID_PNG]);
        let gate = harness.site.hold_response(&new_paths[1]);
        let new_job =
            submit_one_article(harness.engine(), &article_url(&harness.site, 9_604_816u64)).await;
        let progressing = tokio::time::timeout(
            Duration::from_secs(2),
            wait_for_job(harness.engine(), &new_job.id, |job| {
                job.status == JobStatus::Downloading && job.progress.completed == 1
            }),
        )
        .await
        .expect("기다리는 동안 새 작업이 시작되고 진행되어야 한다");
        assert_eq!(progressing.id, new_job.id);
        gate.release();
        let new_completed = tokio::time::timeout(
            Duration::from_secs(2),
            wait_for_terminal(harness.engine(), &new_job.id),
        )
        .await
        .expect("기다리는 동안 새 작업이 완료되어야 한다");
        (snapshot_elapsed, new_completed)
    };
    let (clear_result, (snapshot_elapsed, new_completed)) = tokio::join!(clear, during);
    let elapsed = started.elapsed();

    let error = clear_result.expect_err("계속되는 접근 거부는 오류로 끝나야 한다");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert!(
        elapsed < Duration::from_secs(6),
        "한 번의 한도 수준이어야 한다: {elapsed:?}"
    );
    assert!(
        elapsed >= Duration::from_secs(2),
        "한도 안에서 다시 시도해야 한다: {elapsed:?}"
    );
    assert_eq!(
        new_completed.status,
        JobStatus::Completed,
        "{:?}",
        new_completed.error
    );
    assert!(snapshot_elapsed < Duration::from_secs(1));
    let snapshot = harness.engine().snapshot();
    let ids = job_ids(&snapshot);
    assert!(!ids.contains(&other_completed.id));
    assert!(job_row(&harness.database_path(), &other_completed.id).is_none());
    assert!(
        ids.contains(&new_completed.id),
        "기다리는 동안 완료된 작업은 이 명령의 대상이 아니므로 목록에 남아야 한다"
    );
    let new_row = job_row(&harness.database_path(), &new_completed.id)
        .expect("대기 중 완료된 작업의 행이 남아야 한다");
    assert_eq!(new_row[0].as_deref(), Some("completed"));
    for job in &main_completed {
        assert!(ids.contains(&job.id), "{}", job.id);
        let row = job_row(&harness.database_path(), &job.id).expect("failed job row stays");
        assert_eq!(row[0].as_deref(), Some("completed"));
    }
    drop(pending);
    harness.close().await;
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn startup_staging_cleanup_does_not_wait_for_a_pending_staging_parent_deletion() {
    use crate::support::open_delete_pending_folder;

    // 파일 시스템이 부하 중 잠깐 멈출 수 있으므로 새 하네스로 최대 3번 되풀이한다.
    // 대기 결함은 매번 늦어지지만 일시적 멈춤은 한 번만 늦어질 수 있다.
    let mut slow_attempts = Vec::new();
    for attempt in 1..=3u8 {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        settings_for(&harness, "{id}", OutputMode::Folder, true).await;
        let root = harness.default_download_root.clone();
        let article_id = 9_604_841u64;
        let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
        let folder = completed.output_folder.clone().expect("completed folder");
        let before_tree = tree_snapshot(&folder);
        wait_for_cleanup_at(&root).await;
        let before_job = harness
            .engine()
            .snapshot()
            .jobs
            .into_iter()
            .find(|job| job.id == completed.id)
            .expect("completed job before restart");
        harness.close().await;

        let recorded_staging = staging_folder(&harness.database_path(), &completed.id);
        assert!(
            !recorded_staging.exists(),
            "the staging folder was cleaned before restart"
        );
        let staging_parent = root.join(".hentaipaw-staging");
        fs::create_dir_all(&staging_parent).expect("create empty staging parent");
        let pending = open_delete_pending_folder(&staging_parent);

        let open_started = Instant::now();
        harness.open().await;
        let open_elapsed = open_started.elapsed();
        // 시작 정리 태스크가 첫 확인에 들어가게 잠시 기다린다. 태스크 시작은 밖에서
        // 관찰할 수 없지만, 확인이 한도까지 기다리면 이어지는 종료가 파일 작업을
        // 기다리며 1초를 넘게 된다.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let shutdown_started = Instant::now();
        harness.engine().shutdown().await;
        let shutdown_elapsed = shutdown_started.elapsed();
        drop(pending);

        let after_job = harness
            .engine()
            .snapshot()
            .jobs
            .into_iter()
            .find(|job| job.id == completed.id)
            .expect("completed job after restart");
        assert_eq!(after_job, before_job);
        assert_eq!(tree_snapshot(&folder), before_tree);
        let row =
            job_row(&harness.database_path(), &completed.id).expect("completed job row stays");
        assert_eq!(row[0].as_deref(), Some("completed"));
        let expected_folder = folder.to_string_lossy().into_owned();
        assert_eq!(row[1].as_deref(), Some(expected_folder.as_str()));
        harness.close().await;
        if open_elapsed < Duration::from_secs(1) && shutdown_elapsed < Duration::from_secs(1) {
            return;
        }
        slow_attempts.push((attempt, open_elapsed, shutdown_elapsed));
    }
    panic!(
        "open이 시작 정리의 한도를 기다리면 안 되고 시작 정리가 기다리면 종료가 늦어지면 안 된다: {slow_attempts:?}"
    );
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_ends_a_waiting_removal_with_the_shutting_down_error() {
    use crate::support::open_delete_pending_folder;

    // 파일 시스템이 부하 중 잠깐 멈출 수 있으므로 새 하네스로 최대 3번 되풀이한다.
    // 대기 결함은 매번 늦어지지만 일시적 멈춤은 한 번만 늦어질 수 있다.
    let mut slow_attempts = Vec::new();
    for attempt in 1..=3u8 {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        settings_for(&harness, "{id}", OutputMode::Folder, true).await;
        let root = harness.default_download_root.clone();
        let completed = complete_article(&harness, 9_604_821u64, &[VALID_WEBP]).await;
        wait_for_cleanup_at(&root).await;
        let staging_parent = root.join(".hentaipaw-staging");
        fs::create_dir_all(&staging_parent).expect("create empty staging parent");
        let pending = open_delete_pending_folder(&staging_parent);

        let remove = harness.engine().remove_job(&completed.id);
        let shutdown = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let started = Instant::now();
            harness.engine().shutdown().await;
            started.elapsed()
        };
        let (result, shutdown_elapsed) = tokio::join!(remove, shutdown);
        drop(pending);

        let error = result.expect_err("종료 중에는 지우기 명령이 종료 중 오류로 끝나야 한다");
        assert_eq!(error.code, ErrorCode::InternalError, "{error:?}");
        assert_eq!(error.message, "The download engine is shutting down.");
        let snapshot = harness.engine().snapshot();
        assert!(job_ids(&snapshot).contains(&completed.id));
        assert!(job_row(&harness.database_path(), &completed.id).is_some());
        harness.close().await;
        if shutdown_elapsed < Duration::from_secs(1) {
            return;
        }
        slow_attempts.push((attempt, shutdown_elapsed));
    }
    panic!("종료가 기다림 때문에 늦어지면 안 된다: {slow_attempts:?}");
}

#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn remove_job_retries_overlap_after_waiting_more_than_the_retry_budget() {
    use crate::support::open_delete_pending_folder;

    let mut harness = DurableHarness::start().await;
    let (trash_started_tx, trash_started_rx) = tokio::sync::oneshot::channel();
    let (trash_release_tx, trash_release_rx) = mpsc::channel();
    let trash = {
        let mut started = Some(trash_started_tx);
        FakeTrash::new(move |_| {
            if let Some(started) = started.take() {
                let _ = started.send(());
            }
            trash_release_rx.recv().expect("wait for trash release");
            Ok(())
        })
    };
    harness.use_trash(trash);
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let target = complete_article(&harness, 9_604_831u64, &[VALID_WEBP]).await;
    let trashed = complete_article(&harness, 9_604_832u64, &[VALID_PNG]).await;
    wait_for_cleanup_at(&root).await;
    let staging_parent = root.join(".hentaipaw-staging");
    fs::create_dir_all(&staging_parent).expect("create empty staging parent");
    let pending = open_delete_pending_folder(&staging_parent);

    let delete_files = harness.engine().delete_job_files(&trashed.id);
    let scenario = async {
        trash_started_rx
            .await
            .expect("delete_job_files must enter the trash operation");
        let command = harness.engine().remove_job(&target.id);
        let orchestrate = async {
            // remove_job이 cleanup_turn을 기다리는 동안 다른 이유로 3초 넘게
            // 기다린 상태를 만든다.
            tokio::time::sleep(Duration::from_millis(3_200)).await;
            trash_release_tx
                .send(())
                .expect("release the trash operation");
            tokio::time::sleep(Duration::from_millis(300)).await;
            drop(pending);
        };
        let (result, ()) = tokio::join!(command, orchestrate);
        result
    };
    let (delete_result, command_result) = tokio::join!(delete_files, scenario);
    delete_result.expect("delete_job_files finishes after the trash operation is released");
    let snapshot =
        command_result.expect("3초 넘게 기다린 뒤에도 겹침을 한도 안에서 다시 시도해야 한다");
    assert!(!job_ids(&snapshot).contains(&target.id));
    assert!(job_row(&harness.database_path(), &target.id).is_none());
    assert!(job_ids(&snapshot).contains(&trashed.id));
    assert!(job_row(&harness.database_path(), &trashed.id).is_some());
    harness.close().await;
}

type FakeTrashAction = Box<dyn FnMut(&Path) -> Result<(), EngineError> + Send>;

struct FakeTrash {
    calls: Mutex<Vec<PathBuf>>,
    action: Mutex<FakeTrashAction>,
}

impl FakeTrash {
    fn new(action: impl FnMut(&Path) -> Result<(), EngineError> + Send + 'static) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            action: Mutex::new(Box::new(action)),
        })
    }

    fn calls(&self) -> Vec<PathBuf> {
        self.calls.lock().expect("fake trash calls").clone()
    }
}

impl TrashBin for FakeTrash {
    fn recycle(&self, path: &Path) -> Result<(), EngineError> {
        self.calls
            .lock()
            .expect("fake trash calls")
            .push(path.to_path_buf());
        (self.action.lock().expect("fake trash action"))(path)
    }
}

fn move_into_fake_trash(path: &Path, trash_dir: &Path) -> Result<(), EngineError> {
    fs::create_dir_all(trash_dir).expect("create fake trash directory");
    let name = path.file_name().expect("path file name");
    let destination = trash_dir.join(name);
    fs::rename(path, &destination)
        .unwrap_or_else(|error| panic!("move {} to fake trash: {error}", path.display()));
    Ok(())
}

fn fake_trash_dir(harness: &DurableHarness) -> PathBuf {
    harness
        .data_root
        .parent()
        .expect("data root parent")
        .join("fake-trash")
}

#[tokio::test]
async fn delete_job_files_sends_the_completed_folder_to_trash_and_survives_restart() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let closure_dir = trash_dir.clone();
    let fake = FakeTrash::new(move |path| move_into_fake_trash(path, &closure_dir));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let completed = complete_article(&harness, 9_604_701u64, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let snapshot = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("delete completed folder");

    assert_eq!(fake.calls(), vec![folder.clone()]);
    assert_eq!(snapshot.jobs.len(), 1, "the job remains in the list");
    let job = job_by_id(&snapshot, &completed.id);
    assert_eq!(job.status, JobStatus::Completed);
    assert_eq!(job.output_folder, None);
    assert_eq!(job.output_archive, None);
    assert_eq!(job.progress, completed.progress);
    assert_eq!(job.metadata, completed.metadata);
    assert!(!folder.exists(), "the folder left its original location");
    assert!(
        trash_dir
            .join(folder.file_name().expect("folder name"))
            .is_dir(),
        "the boundary received the folder"
    );
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after delete"),
        before_history,
        "file deletion keeps Completed History"
    );
    assert_eq!(harness.engine().snapshot(), snapshot);

    harness.close().await;
    harness.open().await;
    let reopened = job_by_id(&harness.engine().snapshot(), &completed.id).clone();
    assert_eq!(reopened.status, JobStatus::Completed);
    assert_eq!(reopened.output_folder, None);
    assert_eq!(reopened.output_archive, None);
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after restart"),
        before_history
    );
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_sends_both_folder_and_archive_and_clears_each_location() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let closure_dir = trash_dir.clone();
    let fake = FakeTrash::new(move |path| move_into_fake_trash(path, &closure_dir));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let root = harness.default_download_root.clone();
    let completed = complete_article(&harness, 9_604_711u64, &[VALID_WEBP, VALID_PNG]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    let archive = completed.output_archive.clone().expect("completed archive");
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let snapshot = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("delete completed folder and archive");

    assert_eq!(fake.calls(), vec![folder.clone(), archive.clone()]);
    let job = job_by_id(&snapshot, &completed.id);
    assert_eq!(job.status, JobStatus::Completed);
    assert_eq!(job.output_folder, None);
    assert_eq!(job.output_archive, None);
    assert!(!folder.exists());
    assert!(!archive.exists());
    assert!(trash_dir
        .join(folder.file_name().expect("folder name"))
        .is_dir());
    assert!(trash_dir
        .join(archive.file_name().expect("archive name"))
        .is_file());
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after delete"),
        before_history
    );
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_does_nothing_for_missing_or_unfinished_jobs() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let fake = FakeTrash::new(move |path| move_into_fake_trash(path, &trash_dir));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let completed = complete_article(&harness, 9_604_721u64, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("delete completed folder");
    assert_eq!(fake.calls().len(), 1);
    let after_delete = harness.engine().snapshot();
    let again = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("a job without saved locations is a quiet no-op");
    assert_eq!(again, after_delete);
    let missing = harness
        .engine()
        .delete_job_files("missing-job")
        .await
        .expect("a missing job is a quiet no-op");
    assert_eq!(missing, after_delete);
    assert_eq!(fake.calls().len(), 1);

    let failed = failed_job_with_one_slide(&harness, 9_604_722u64).await;
    let failed_staging = staging_folder(&harness.database_path(), &failed.id);
    let before_failed = harness.engine().snapshot();
    let failed_delete = harness
        .engine()
        .delete_job_files(&failed.id)
        .await
        .expect("a failed job has no completed files to delete");
    assert_eq!(failed_delete, before_failed);
    assert!(failed_staging.join("001.webp").is_file());

    let paths = publish_slides(&harness.site, 9_604_723u64, &[VALID_PNG]);
    let gate = harness.site.hold_response(&paths[0]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, 9_604_723u64)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
    })
    .await;
    let paused = harness
        .engine()
        .pause_job(&submitted.id)
        .await
        .expect("pause the downloading job");
    let before_paused = harness.engine().snapshot();
    let paused_delete = harness
        .engine()
        .delete_job_files(&submitted.id)
        .await
        .expect("a paused job cannot delete files");
    assert_eq!(paused_delete, before_paused);
    assert_eq!(fake.calls().len(), 1);
    assert_eq!(job_by_id(&paused, &submitted.id).status, JobStatus::Paused);
    gate.release();
    harness
        .engine()
        .cancel_job(&submitted.id)
        .await
        .expect("clean up the paused job");
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_refuses_a_linked_folder_without_moving_anything() {
    let mut harness = DurableHarness::start().await;
    let fake = FakeTrash::new(|_| panic!("a linked path must never reach the trash boundary"));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let completed = complete_article(&harness, 9_604_731u64, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    let moved = root.join("moved-old-output");
    fs::rename(&folder, &moved).expect("move old output");
    create_directory_junction(&folder, &moved);
    let before = harness.engine().snapshot();
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let error = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect_err("a linked folder must be refused");
    assert_eq!(error.code, ErrorCode::OutputPathIsLink, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(folder.to_string_lossy().as_ref())
    );
    assert!(fake.calls().is_empty());
    assert_eq!(harness.engine().snapshot(), before);
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after refusal"),
        before_history
    );
    assert!(fs::symlink_metadata(&folder)
        .expect("junction metadata")
        .file_type()
        .is_symlink());
    assert_folder_contents(&moved, &[VALID_WEBP]);

    #[cfg(windows)]
    let _ = fs::remove_dir(&folder);
    #[cfg(not(windows))]
    let _ = fs::remove_file(&folder);
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_checks_both_paths_before_moving_when_archive_is_a_link() {
    let mut harness = DurableHarness::start().await;
    let fake = FakeTrash::new(|_| panic!("nothing may be moved when either path is refused"));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let root = harness.default_download_root.clone();
    let completed = complete_article(&harness, 9_604_741u64, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    let archive = completed.output_archive.clone().expect("completed archive");
    let archive_target = root.join("linked-archive-target");
    fs::create_dir(&archive_target).expect("create archive target directory");
    let moved_archive = archive_target.join("old.cbz");
    fs::rename(&archive, &moved_archive).expect("move old archive");
    create_directory_junction(&archive, &archive_target);
    let before = harness.engine().snapshot();
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let error = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect_err("a linked archive refuses the whole deletion");
    assert_eq!(error.code, ErrorCode::OutputPathIsLink, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(archive.to_string_lossy().as_ref())
    );
    assert!(fake.calls().is_empty(), "the folder must not be moved");
    assert_eq!(harness.engine().snapshot(), before);
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after refusal"),
        before_history
    );
    assert_folder_contents(&folder, &[VALID_WEBP]);
    assert!(moved_archive.is_file());

    #[cfg(windows)]
    let _ = fs::remove_dir(&archive);
    #[cfg(not(windows))]
    let _ = fs::remove_file(&archive);
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_refuses_a_path_shared_with_another_articles_history() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let fake = FakeTrash::new(move |path| move_into_fake_trash(path, &trash_dir));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_604_751u64;
    let other_id = 9_604_752u64;
    let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
    complete_article(&harness, other_id, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    {
        let connection = rusqlite::Connection::open(harness.database_path())
            .expect("open database for shared history setup");
        connection
            .execute(
                "UPDATE completed_history SET output_folder = ?1 WHERE article_id = ?2",
                rusqlite::params![folder.to_string_lossy(), other_id as i64],
            )
            .expect("make the other Article history share the path");
    }
    let before = harness.engine().snapshot();
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let error = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect_err("a shared output path must be refused");
    assert_eq!(error.code, ErrorCode::SharedOutputPath, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(folder.to_string_lossy().as_ref())
    );
    assert!(fake.calls().is_empty());
    assert_eq!(harness.engine().snapshot(), before);
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after refusal"),
        before_history
    );
    assert_folder_contents(&folder, &[VALID_WEBP]);

    harness
        .engine()
        .reset_completed_history()
        .await
        .expect("clear the shared Completed History");
    let snapshot = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("without the shared history the path can be deleted");
    assert_eq!(job_by_id(&snapshot, &completed.id).output_folder, None);
    assert_eq!(fake.calls(), vec![folder.clone()]);
    assert!(!folder.exists());
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_is_refused_while_a_replacement_job_is_downloading() {
    let mut harness = DurableHarness::start().await;
    let fake = FakeTrash::new(|_| panic!("a path in use by a replacement must never be trashed"));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_604_761u64;
    let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[0]);
    let replacement_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_job(harness.engine(), &replacement_id, |job| {
        job.status == JobStatus::Downloading
    })
    .await;
    let before = harness.engine().snapshot();
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let error = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect_err("a replacement handling the same Article refuses file deletion");
    assert_eq!(error.code, ErrorCode::OutputInUseByReplacement, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(folder.to_string_lossy().as_ref())
    );
    assert!(fake.calls().is_empty());
    assert_eq!(harness.engine().snapshot(), before);
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after refusal"),
        before_history
    );
    assert_folder_contents(&folder, &[VALID_WEBP]);

    gate.release();
    let replaced = wait_for_terminal(harness.engine(), &replacement_id).await;
    assert_eq!(
        replaced.status,
        JobStatus::Completed,
        "{:?}",
        replaced.error
    );
    assert_folder_contents(&folder, &[VALID_PNG, VALID_JPEG]);
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_is_refused_while_a_failed_replacement_keeps_its_backup() {
    let mut harness = DurableHarness::start().await;
    let fake =
        FakeTrash::new(|_| panic!("a path held by a pending replacement must never be trashed"));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_604_771u64;
    let (failed, old_folder, backup, staging_handle, backup_handle) =
        failed_replacement_with_locked_backup(&harness, article_id).await;
    let old_completed = harness
        .engine()
        .snapshot()
        .jobs
        .iter()
        .find(|job| job.article_id == article_id && job.status == JobStatus::Completed)
        .expect("old completed job")
        .clone();
    let before = harness.engine().snapshot();

    let error = harness
        .engine()
        .delete_job_files(&old_completed.id)
        .await
        .expect_err("a failed replacement with backups still handles the path");
    assert_eq!(error.code, ErrorCode::OutputInUseByReplacement, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(old_folder.to_string_lossy().as_ref())
    );
    assert!(fake.calls().is_empty());
    assert_eq!(harness.engine().snapshot(), before);
    assert!(backup.join("001.webp").is_file());

    drop(staging_handle);
    drop(backup_handle);
    harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect("restore the old folder and remove the failed replacement");
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_clears_only_the_successful_side_and_retries_the_remaining_side() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let fail_archive = Arc::new(AtomicBool::new(true));
    let fail_for_action = Arc::clone(&fail_archive);
    let fake = FakeTrash::new(move |path| {
        if path
            .extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("cbz"))
            && fail_for_action.load(Ordering::SeqCst)
        {
            return Err(EngineError::new(
                ErrorCode::IoError,
                "the archive is locked by another program",
            ));
        }
        move_into_fake_trash(path, &trash_dir)
    });
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let root = harness.default_download_root.clone();
    let completed = complete_article(&harness, 9_604_781u64, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    let archive = completed.output_archive.clone().expect("completed archive");
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");

    let error = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect_err("the second output fails after the first moved");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(archive.to_string_lossy().as_ref())
    );
    assert_eq!(fake.calls(), vec![folder.clone(), archive.clone()]);
    let partial = harness.engine().snapshot();
    let job = job_by_id(&partial, &completed.id);
    assert_eq!(job.status, JobStatus::Completed);
    assert_eq!(job.output_folder, None, "the moved side is cleared");
    assert_eq!(
        job.output_archive.as_deref(),
        Some(archive.as_path()),
        "the failed side stays recorded"
    );
    assert!(!folder.exists());
    assert!(archive.is_file());
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after partial failure"),
        before_history
    );

    fail_archive.store(false, Ordering::SeqCst);
    let snapshot = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("retry processes only the remaining side");
    assert_eq!(
        fake.calls(),
        vec![folder.clone(), archive.clone(), archive.clone()]
    );
    assert_eq!(job_by_id(&snapshot, &completed.id).output_archive, None);
    assert!(!archive.exists());
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after retry"),
        before_history
    );
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_treats_missing_outputs_as_already_deleted() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let fake = FakeTrash::new(move |path| move_into_fake_trash(path, &trash_dir));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let root = harness.default_download_root.clone();
    let both_missing = complete_article(&harness, 9_604_791u64, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = both_missing.output_folder.clone().expect("folder");
    let archive = both_missing.output_archive.clone().expect("archive");
    fs::remove_dir_all(&folder).expect("remove folder by hand");
    fs::remove_file(&archive).expect("remove archive by hand");
    let snapshot = harness
        .engine()
        .delete_job_files(&both_missing.id)
        .await
        .expect("missing files count as already deleted");
    let job = job_by_id(&snapshot, &both_missing.id);
    assert_eq!(job.status, JobStatus::Completed);
    assert_eq!(job.output_folder, None);
    assert_eq!(job.output_archive, None);
    assert!(
        fake.calls().is_empty(),
        "missing files are never sent to the trash boundary"
    );

    let one_missing = complete_article(&harness, 9_604_792u64, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = one_missing.output_folder.clone().expect("folder");
    let archive = one_missing.output_archive.clone().expect("archive");
    fs::remove_dir_all(&folder).expect("remove only the folder by hand");
    let snapshot = harness
        .engine()
        .delete_job_files(&one_missing.id)
        .await
        .expect("the remaining existing side is deleted");
    let job = job_by_id(&snapshot, &one_missing.id);
    assert_eq!(job.output_folder, None);
    assert_eq!(job.output_archive, None);
    assert_eq!(fake.calls(), vec![archive.clone()]);
    assert!(!archive.exists());
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_refuses_unavailable_trash_and_io_failures_without_changing_anything() {
    for (code, article_id) in [
        (ErrorCode::TrashUnavailable, 9_604_801u64),
        (ErrorCode::IoError, 9_604_802u64),
    ] {
        let mut harness = DurableHarness::start().await;
        let fake = FakeTrash::new(move |_| {
            Err(EngineError::new(
                code,
                "the trash boundary could not move the item",
            ))
        });
        harness.use_trash(fake.clone());
        harness.open().await;
        settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
        let root = harness.default_download_root.clone();
        let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
        wait_for_cleanup_at(&root).await;
        let folder = completed.output_folder.clone().expect("folder");
        let archive = completed.output_archive.clone().expect("archive");
        let before = harness.engine().snapshot();
        let before_history = harness
            .engine()
            .completed_history()
            .await
            .expect("read history");

        let error = harness
            .engine()
            .delete_job_files(&completed.id)
            .await
            .expect_err("a failed trash move must reject the deletion");
        assert_eq!(error.code, code, "{error:?}");
        assert_eq!(
            error.path.as_deref(),
            Some(folder.to_string_lossy().as_ref()),
            "the engine names the path whose trash move failed"
        );
        assert_eq!(
            fake.calls(),
            vec![folder.clone()],
            "the archive is not tried after the folder fails"
        );
        assert_eq!(harness.engine().snapshot(), before);
        assert_eq!(
            harness
                .engine()
                .completed_history()
                .await
                .expect("read history after failure"),
            before_history
        );
        assert_folder_contents(&folder, &[VALID_WEBP]);
        assert_archive_contents(&archive, &[VALID_WEBP]);
        harness.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_files_blocks_a_replacement_until_the_trash_move_finishes() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let closure_dir = trash_dir.clone();
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let first_call = Arc::new(AtomicBool::new(true));
    let first_for_action = Arc::clone(&first_call);
    let fake = FakeTrash::new(move |path| {
        if first_for_action.swap(false, Ordering::SeqCst) {
            entered_tx.send(()).expect("signal trash entry");
            release_rx
                .recv_timeout(STALL_TIMEOUT)
                .expect("wait for release");
        }
        move_into_fake_trash(path, &closure_dir)
    });
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_604_811u64;
    let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);

    let delete_engine = harness.engine().clone();
    let delete_job_id = completed.id.clone();
    let delete_task =
        tokio::spawn(async move { delete_engine.delete_job_files(&delete_job_id).await });
    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(STALL_TIMEOUT)
            .expect("delete entered the trash boundary")
    })
    .await
    .expect("trash entry signal task");
    assert_eq!(fake.calls(), vec![folder.clone()]);

    let replacement = harness
        .engine()
        .force_redownload(&[article_id])
        .await
        .expect("a replacement can be added while the trash move is blocked");
    assert_eq!(replacement.added.len(), 1);
    let replacement_id = replacement.added[0].job_id.clone();
    wait_for_job(harness.engine(), &replacement_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 2
    })
    .await;
    let waiting_row = replacement_job_row(&harness.database_path(), &replacement_id);
    assert!(
        waiting_row[1].is_none() && waiting_row[4].is_none() && waiting_row[5].is_none(),
        "the replacement must not claim or back up the path while deletion holds it: {waiting_row:?}"
    );
    assert!(
        folder.join("001.webp").is_file(),
        "the old folder waits at its original path until the trash move runs"
    );
    assert_eq!(
        fs::read(folder.join("001.webp")).expect("read old folder slide"),
        VALID_WEBP
    );

    release_tx.send(()).expect("release the trash move");
    let delete_result = delete_task
        .await
        .expect("join delete task")
        .expect("delete succeeds");
    let deleted_old = job_by_id(&delete_result, &completed.id);
    assert_eq!(deleted_old.output_folder, None);

    let completed_replacement = wait_for_terminal(harness.engine(), &replacement_id).await;
    assert_eq!(
        completed_replacement.status,
        JobStatus::Completed,
        "{:?}",
        completed_replacement.error
    );
    assert_eq!(
        completed_replacement.output_folder.as_deref(),
        Some(folder.as_path())
    );
    assert_folder_contents(&folder, &[VALID_PNG, VALID_JPEG]);
    let old_in_trash = trash_dir.join(folder.file_name().expect("folder name"));
    assert_eq!(
        fs::read(old_in_trash.join("001.webp")).expect("read the recycled old slide"),
        VALID_WEBP,
        "the trash holds the old output, not the newly placed output"
    );
    let final_snapshot = harness.engine().snapshot();
    assert_eq!(
        job_ids(&final_snapshot),
        vec![completed.id.clone(), replacement_id.clone()],
        "the completed replacement leaves the old job whose saved location was cleared"
    );
    let old_without_location = job_by_id(&final_snapshot, &completed.id);
    assert_eq!(old_without_location.status, JobStatus::Completed);
    assert_eq!(old_without_location.output_folder, None);
    assert_eq!(old_without_location.output_archive, None);
    assert_eq!(
        new_paths.len(),
        2,
        "both new slides were requested from the test site"
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_files_waits_for_a_normal_job_claiming_the_same_name() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let closure_dir = trash_dir.clone();
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let first_call = Arc::new(AtomicBool::new(true));
    let first_for_action = Arc::clone(&first_call);
    let fake = FakeTrash::new(move |path| {
        if first_for_action.swap(false, Ordering::SeqCst) {
            move_into_fake_trash(path, &closure_dir)?;
            entered_tx.send(()).expect("signal trash entry");
            release_rx
                .recv_timeout(STALL_TIMEOUT)
                .expect("wait for release");
            return Ok(());
        }
        move_into_fake_trash(path, &closure_dir)
    });
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_604_821u64;
    let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    harness
        .engine()
        .reset_completed_history()
        .await
        .expect("allow a normal submission for the same Article");
    publish_slides(&harness.site, article_id, &[VALID_PNG]);

    let delete_engine = harness.engine().clone();
    let delete_job_id = completed.id.clone();
    let delete_task =
        tokio::spawn(async move { delete_engine.delete_job_files(&delete_job_id).await });
    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(STALL_TIMEOUT)
            .expect("delete entered the trash boundary")
    })
    .await
    .expect("trash entry signal task");
    assert!(
        !folder.exists(),
        "the old folder has already moved to the trash boundary"
    );

    let submitted = harness
        .engine()
        .submit_text(&article_url(&harness.site, article_id))
        .await
        .expect("submit the same Article as a normal job");
    assert_eq!(submitted.added.len(), 1);
    let new_id = submitted.added[0].job_id.clone();
    let normal_completed = wait_for_terminal(harness.engine(), &new_id).await;
    assert_eq!(
        normal_completed.status,
        JobStatus::Completed,
        "{:?}",
        normal_completed.error
    );
    assert!(!normal_completed.is_replacement);
    let reserved_name = root.join(format!("{article_id} (2)"));
    assert_eq!(
        normal_completed.output_folder.as_deref(),
        Some(reserved_name.as_path()),
        "the name being deleted stays reserved, so the normal job takes the next name"
    );
    assert_folder_contents(&reserved_name, &[VALID_PNG]);
    assert!(
        !folder.exists(),
        "the normal job must not place anything at the deleting name"
    );
    let old_in_trash = trash_dir.join(folder.file_name().expect("folder name"));
    assert_eq!(
        fs::read(old_in_trash.join("001.webp")).expect("read the recycled old slide"),
        VALID_WEBP
    );

    release_tx.send(()).expect("release the trash move");
    let delete_result = delete_task
        .await
        .expect("join delete task")
        .expect("delete succeeds");
    assert_eq!(job_by_id(&delete_result, &completed.id).output_folder, None);
    assert_folder_contents(&reserved_name, &[VALID_PNG]);
    assert!(!folder.exists());
    let final_snapshot = harness.engine().snapshot();
    assert_eq!(final_snapshot.jobs.len(), 2);
    assert_eq!(
        job_by_id(&final_snapshot, &completed.id).output_folder,
        None
    );
    harness.close().await;
}

/// R10: 완료했지만 저장 위치를 이미 지운 작업은 남은 출력 필드가 없으므로
/// 같은 경로에 새로 받은 결과물의 파일 삭제를 막지 않아야 한다.
#[tokio::test]
async fn r10_deleted_completed_output_does_not_block_trashing_a_new_output_at_the_same_path() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let next_trash_name = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&next_trash_name);
    let closure_dir = trash_dir.clone();
    let fake = FakeTrash::new(move |path| {
        fs::create_dir_all(&closure_dir).expect("create fake trash directory");
        let index = counter.fetch_add(1, Ordering::SeqCst);
        let destination = closure_dir.join(format!(
            "{index}-{}",
            path.file_name().expect("file name").to_string_lossy()
        ));
        fs::rename(path, destination)
            .unwrap_or_else(|error| panic!("move {} to fake trash: {error}", path.display()));
        Ok(())
    });
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_604_861u64;
    let folder = root.join(article_id.to_string());
    let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;

    let first = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("delete the first completed output");
    assert_eq!(fake.calls(), vec![folder.clone()]);
    assert_eq!(job_by_id(&first, &completed.id).output_folder, None);
    let row = job_row(&harness.database_path(), &completed.id).expect("completed job row");
    assert_eq!(row[1], None, "the saved output location is cleared");
    assert_eq!(
        row[5].as_deref(),
        Some(folder.to_string_lossy().as_ref()),
        "the completed row still records the final folder"
    );

    harness
        .engine()
        .reset_completed_history()
        .await
        .expect("allow a normal submission for the same Article");
    publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let second = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(second.status, JobStatus::Completed, "{:?}", second.error);
    assert_eq!(second.output_folder.as_deref(), Some(folder.as_path()));
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history before deleting the new output");

    let snapshot = harness
        .engine()
        .delete_job_files(&second.id)
        .await
        .expect("delete the new output at the same path");
    assert_eq!(
        fake.calls(),
        vec![folder.clone(), folder.clone()],
        "the new output must be sent to the trash boundary, not merely cleared"
    );
    assert_eq!(job_by_id(&snapshot, &second.id).output_folder, None);
    assert_eq!(job_by_id(&snapshot, &completed.id).output_folder, None);
    assert!(!folder.exists(), "the new output left the original path");
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after deleting the new output"),
        before_history
    );
    harness.close().await;
}

#[tokio::test]
async fn after_file_deletion_a_restarted_job_is_redownloaded_at_its_recorded_path() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let closure_dir = trash_dir.clone();
    let fake = FakeTrash::new(move |path| move_into_fake_trash(path, &closure_dir));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_604_831u64;
    let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("delete the completed folder");
    assert!(!folder.exists());
    let history_after_delete = harness
        .engine()
        .completed_history()
        .await
        .expect("read history after deletion");

    harness.close().await;
    harness.open().await;
    let reopened_job = job_by_id(&harness.engine().snapshot(), &completed.id).clone();
    assert_eq!(reopened_job.status, JobStatus::Completed);
    assert_eq!(reopened_job.output_folder, None);
    assert_eq!(reopened_job.output_archive, None);
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after restart"),
        history_after_delete,
        "the recorded last location remains in Completed History for the duplicate check"
    );

    let submitted = harness
        .engine()
        .submit_text(&article_url(&harness.site, article_id))
        .await
        .expect("submit the same Article after restart");
    assert_eq!(
        submitted.already_downloaded.len(),
        1,
        "the completed job without a saved location still blocks a normal duplicate submission"
    );
    assert_eq!(submitted.added.len(), 0);

    publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let replacement_id = force_redownload_job(harness.engine(), article_id).await;
    let replaced = wait_for_terminal(harness.engine(), &replacement_id).await;
    assert_eq!(
        replaced.status,
        JobStatus::Completed,
        "{:?}",
        replaced.error
    );
    assert!(replaced.is_replacement);
    assert_eq!(
        replaced.output_folder.as_deref(),
        Some(folder.as_path()),
        "the replacement is saved at the path recorded in Completed History"
    );
    assert_folder_contents(&folder, &[VALID_PNG, VALID_JPEG]);
    let final_snapshot = harness.engine().snapshot();
    assert_eq!(
        job_ids(&final_snapshot),
        vec![completed.id.clone(), replacement_id.clone()],
        "the completed replacement leaves the earlier completed job whose files were deleted"
    );
    let old_without_location = job_by_id(&final_snapshot, &completed.id);
    assert_eq!(old_without_location.status, JobStatus::Completed);
    assert_eq!(old_without_location.output_folder, None);
    assert_eq!(old_without_location.output_archive, None);
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history after replacement");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].output_folder.as_deref(), Some(folder.as_path()));
    assert_eq!(history[0].slide_count, 2);
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn deleting_files_does_not_trash_a_name_a_normal_job_already_claimed() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let fake = FakeTrash::new(move |path| move_into_fake_trash(path, &trash_dir));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_604_841u64;
    let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    // 예전 결과물이 손으로 사라진 뒤 같은 이름이 비어 있던 상황을 만든다.
    // 이전 완료 작업의 기록에는 아직 그 경로가 남아 있다.
    fs::remove_dir_all(&folder).expect("remove the old folder by hand");
    harness
        .engine()
        .reset_completed_history()
        .await
        .expect("allow a normal submission for the same Article");
    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("the normal job claims the old name", || {
        stored_paths(&harness.database_path(), &submitted.id).1 == Some(folder.clone())
    })
    .await;

    let snapshot = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("a path claimed by another job is cleared, not trashed");
    assert!(
        fake.calls().is_empty(),
        "the path that the normal job already claimed must not go to the trash boundary"
    );
    let old_job = job_by_id(&snapshot, &completed.id);
    assert_eq!(old_job.status, JobStatus::Completed);
    assert_eq!(old_job.output_folder, None);
    assert!(
        !folder.exists(),
        "the normal job is still publishing and has not finished the folder move"
    );

    drop(handle);
    let normal = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(normal.status, JobStatus::Completed, "{:?}", normal.error);
    assert_eq!(normal.output_folder.as_deref(), Some(folder.as_path()));
    assert_folder_contents(&folder, &[VALID_PNG, VALID_JPEG]);
    assert!(fake.calls().is_empty());
    assert_eq!(
        job_by_id(&harness.engine().snapshot(), &completed.id).output_folder,
        None
    );
    harness.close().await;
}

#[tokio::test]
async fn delete_job_files_storage_failure_after_trash_is_resolved_by_retrying() {
    let mut harness = DurableHarness::start().await;
    let trash_dir = fake_trash_dir(&harness);
    let fake = FakeTrash::new(move |path| move_into_fake_trash(path, &trash_dir));
    harness.use_trash(fake.clone());
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let completed = complete_article(&harness, 9_604_851u64, &[VALID_WEBP]).await;
    wait_for_cleanup_at(&root).await;
    let folder = completed.output_folder.clone().expect("completed folder");
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");
    {
        let connection = rusqlite::Connection::open(harness.database_path())
            .expect("open database for failing output update trigger");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_output_clear BEFORE UPDATE OF output_folder ON jobs
                 BEGIN SELECT RAISE(ABORT, 'output clear blocked'); END;",
            )
            .expect("install failing output update trigger");
    }

    let error = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect_err("a failing state save must reject the deletion");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(harness.database_path().to_string_lossy().as_ref())
    );
    assert_eq!(fake.calls(), vec![folder.clone()]);
    assert!(!folder.exists(), "the folder was already moved to trash");
    let after_failure = harness.engine().snapshot();
    assert_eq!(
        job_by_id(&after_failure, &completed.id)
            .output_folder
            .as_deref(),
        Some(folder.as_path()),
        "the saved location is not cleared when recording the clear fails"
    );
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after failure"),
        before_history
    );

    {
        let connection = rusqlite::Connection::open(harness.database_path())
            .expect("open database to remove output update trigger");
        connection
            .execute_batch("DROP TRIGGER refuse_output_clear;")
            .expect("remove failing output update trigger");
    }
    let snapshot = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("retry treats the already moved path as already deleted");
    assert_eq!(job_by_id(&snapshot, &completed.id).output_folder, None);
    assert_eq!(
        fake.calls(),
        vec![folder.clone()],
        "the retry does not send the missing path to trash again"
    );
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read history after retry"),
        before_history
    );
    harness.close().await;
}
