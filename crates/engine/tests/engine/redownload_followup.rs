//! 이슈 #12 재검토 B1~B4 회귀 시험.

use std::fs;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hentaipaw_engine::{EngineError, ErrorCode, JobStatus, OutputMode};

use crate::redownload::{backup_folder, complete_article, force_redownload_job, settings_for};
use crate::support::{
    article_url, assert_archive_contents, assert_folder_contents, naming_archive_path,
    open_handle_blocking_rename, publish_slides, staging_folder, stored_paths, submit_one_article,
    wait_for_condition, wait_for_job, wait_for_terminal, DurableHarness, VALID_JPEG, VALID_PNG,
    VALID_WEBP,
};

fn backup_archive(root: &Path, job_id: &str) -> PathBuf {
    root.join(".hentaipaw-staging")
        .join(format!("{job_id}.hentaipaw-backup.cbz"))
}

/// 폴더 자체의 이름 바꾸기·삭제를 막는다.
fn open_directory_blocking_rename(path: &Path) -> File {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0x1 | 0x2)
            .custom_flags(0x0200_0000)
            .open(path)
            .unwrap_or_else(|error| panic!("open directory {}: {error}", path.display()))
    }
    #[cfg(not(windows))]
    {
        File::open(path).unwrap_or_else(|error| panic!("open {}: {error}", path.display()))
    }
}

fn backups_recorded(database_path: &Path, job_id: &str) -> bool {
    rusqlite::Connection::open(database_path)
        .expect("open database to observe backups")
        .query_row(
            "SELECT replacement_backup_folder IS NOT NULL
                    OR replacement_backup_archive IS NOT NULL
             FROM jobs WHERE id = ?1",
            [job_id],
            |row| row.get::<_, bool>(0),
        )
        .expect("read replacement backup records")
}

fn stored_job_error(database_path: &Path, job_id: &str) -> Option<EngineError> {
    let raw: Option<String> = rusqlite::Connection::open(database_path)
        .expect("open database to read the job error")
        .query_row(
            "SELECT error_json FROM jobs WHERE id = ?1",
            [job_id],
            |row| row.get(0),
        )
        .expect("read stored job error");
    raw.map(|raw| serde_json::from_str(&raw).expect("parse stored job error"))
}

fn job_status(database_path: &Path, job_id: &str) -> Option<String> {
    rusqlite::Connection::open(database_path)
        .expect("open database to read job status")
        .query_row("SELECT status FROM jobs WHERE id = ?1", [job_id], |row| {
            row.get(0)
        })
        .ok()
}

fn pending_cleanup_count(database_path: &Path) -> i64 {
    rusqlite::Connection::open(database_path)
        .expect("open database to read pending cleanup")
        .query_row("SELECT COUNT(*) FROM pending_cleanup", [], |row| row.get(0))
        .expect("count pending cleanup rows")
}

/// B1: 되돌리기는 최종 폴더에 이 작업이 만드는 이름이 아닌 항목이 있으면
/// 그 폴더를 통째로 staging으로 옮기지 않는다. 이름만 보고, 내용 변경이나
/// 일부 누락은 막지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b1_rollback_refuses_to_move_foreign_entries_out_of_the_replacement_folder() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_730_001u64;
    let old_folder = root.join(article_id.to_string());
    complete_article(&harness, article_id, &[VALID_WEBP]).await;
    rusqlite::Connection::open(harness.database_path())
        .expect("open database for failing history trigger")
        .execute_batch(
            "CREATE TRIGGER refuse_history_insert BEFORE INSERT ON completed_history
             BEGIN SELECT RAISE(ABORT, 'history insert blocked'); END;",
        )
        .expect("install failing history trigger");

    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition(
        "replacement target claimed while folder publish waits",
        || {
            stored_paths(&harness.database_path(), &job_id).1 == Some(old_folder.clone())
                && backups_recorded(&harness.database_path(), &job_id)
        },
    )
    .await;
    let blocker =
        rusqlite::Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    drop(staging_handle);
    wait_for_condition(
        "new folder placed while completion record is blocked",
        || {
            old_folder.join("001.webp").is_file()
                && old_folder.join("002.webp").is_file()
                && fs::read(old_folder.join("002.webp")).is_ok_and(|bytes| bytes == VALID_JPEG)
        },
    )
    .await;
    let folder_lock = open_directory_blocking_rename(&old_folder);
    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);

    let failed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.clone().expect("replacement failure detail");
    assert_eq!(
        error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{error:?}"
    );
    let backup = backup_folder(&root, &job_id);
    assert!(backup.join("001.webp").is_file());
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);

    // A의 최종 폴더 안에 다른 완료 폴더가 생긴 상태.
    let foreign = old_folder.join("other-article");
    fs::create_dir_all(&foreign).expect("create another completed folder");
    fs::write(foreign.join("001.webp"), b"other article slide").expect("write foreign slide");
    drop(folder_lock);

    let error = harness
        .engine()
        .remove_job(&job_id)
        .await
        .expect_err("rollback must not move a foreign folder into staging");
    assert_eq!(
        error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{error:?}"
    );
    assert!(
        error
            .path
            .as_deref()
            .is_some_and(|path| path.contains(&job_id)),
        "the remaining backup must be named: {error:?}"
    );
    let snapshot = harness.engine().snapshot();
    let job = snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .expect("the failed replacement must stay in the list");
    assert_eq!(job.status, JobStatus::Failed);
    assert!(foreign.join("001.webp").is_file(), "foreign folder moved");
    assert!(old_folder.join("001.webp").is_file(), "new folder moved");
    assert!(backup.join("001.webp").is_file(), "backup moved");

    // 다른 항목을 치우고 새 폴더의 내용을 바꾸고 일부를 빠뜨려도 이름만 보므로
    // 다음 되돌리기는 성공한다.
    let moved_foreign = root.join("moved-other-article");
    fs::rename(&foreign, &moved_foreign).expect("move foreign folder out of the way");
    fs::write(old_folder.join("001.webp"), b"changed slide bytes").expect("change new slide");
    fs::remove_file(old_folder.join("002.webp")).expect("drop one new slide");
    let snapshot = harness
        .engine()
        .remove_job(&job_id)
        .await
        .expect("rollback succeeds after the foreign folder is cleared");
    assert!(snapshot.jobs.iter().all(|job| job.id != job_id));
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert!(!backup.exists());
    assert_eq!(
        fs::read(moved_foreign.join("001.webp")).expect("read moved foreign slide"),
        b"other article slide"
    );
    harness.close().await;
}

/// B2: 폴더 백업이 남은 A의 최종 폴더 아래에 B가 저장되려 하면, A를 먼저
/// 되돌리고 실패하면 B를 `io_error`(path=A 최종 폴더)로 막는다. 잠금을 풀고
/// B를 재시도하면 A가 복원된 뒤 B가 완료된다. 숫자 접두사만 같은 형제 경로는
/// 상하위로 보지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b2_nested_saved_folder_is_blocked_until_the_ancestor_replacement_restores() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_a = 100u64;
    let old_folder = root.join("100");
    complete_article(&harness, article_a, &[VALID_WEBP]).await;

    let new_paths = publish_slides(&harness.site, article_a, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let a_job = force_redownload_job(harness.engine(), article_a).await;
    wait_for_job(harness.engine(), &a_job, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let a_staging = staging_folder(&harness.database_path(), &a_job);
    let a_staging_handle = open_handle_blocking_rename(&a_staging.join("001.webp"));
    gate.release();
    let a_backup = backup_folder(&root, &a_job);
    wait_for_condition("A old folder backed up", || {
        a_backup.join("001.webp").is_file() && !old_folder.exists()
    })
    .await;
    let a_backup_handle = open_handle_blocking_rename(&a_backup.join("001.webp"));
    let a_failed = wait_for_terminal(harness.engine(), &a_job).await;
    assert_eq!(a_failed.status, JobStatus::Failed);
    assert_eq!(
        a_failed.error.as_ref().map(|error| error.code),
        Some(ErrorCode::ReplacementBackupRemaining)
    );
    assert!(backups_recorded(&harness.database_path(), &a_job));

    // 1000은 100의 하위 경로가 아니므로 A가 실패한 상태에서도 완료된다.
    publish_slides(&harness.site, 1000, &[VALID_PNG]);
    let sibling = submit_one_article(harness.engine(), &article_url(&harness.site, 1000)).await;
    let sibling_done = wait_for_terminal(harness.engine(), &sibling.id).await;
    assert_eq!(
        sibling_done.status,
        JobStatus::Completed,
        "{:?}",
        sibling_done.error
    );
    assert_eq!(
        sibling_done.output_folder.as_deref(),
        Some(root.join("1000").as_path())
    );

    settings_for(&harness, "100/{id}", OutputMode::Folder, true).await;
    let article_b = 200u64;
    publish_slides(&harness.site, article_b, &[VALID_PNG]);
    let b_job = submit_one_article(harness.engine(), &article_url(&harness.site, article_b)).await;
    let b_failed = wait_for_terminal(harness.engine(), &b_job.id).await;
    assert_eq!(b_failed.status, JobStatus::Failed, "{:?}", b_failed.error);
    let b_error = b_failed.error.as_ref().expect("B failure detail");
    assert_eq!(b_error.code, ErrorCode::IoError, "{b_error:?}");
    assert_eq!(
        b_error.path.as_deref(),
        Some(old_folder.to_string_lossy().as_ref())
    );
    assert!(!b_error.message.is_empty());
    assert!(backups_recorded(&harness.database_path(), &a_job));
    assert!(!old_folder.exists());

    drop(a_staging_handle);
    drop(a_backup_handle);
    harness
        .engine()
        .retry_job(&b_job.id)
        .await
        .expect("retry B after A's backup is unlocked");
    let b_done = wait_for_terminal(harness.engine(), &b_job.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    let b_folder = old_folder.join("200");
    assert_eq!(b_done.output_folder.as_deref(), Some(b_folder.as_path()));
    assert_folder_contents(&b_folder, &[VALID_PNG]);
    assert_eq!(
        fs::read(old_folder.join("001.webp")).expect("read restored old A slide"),
        VALID_WEBP
    );
    assert!(!a_backup.exists());
    assert!(!backups_recorded(&harness.database_path(), &a_job));
    let a_after = harness
        .engine()
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == a_job)
        .expect("A remains in the list after restore");
    assert_eq!(a_after.status, JobStatus::Failed);
    assert_eq!(
        a_after.error.as_ref().map(|error| error.code),
        Some(ErrorCode::ReplacementFailed)
    );
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert!(history.iter().any(|record| record.article_id == article_b
        && record.output_folder.as_deref() == Some(b_folder.as_path())));
    assert!(history.iter().any(|record| record.article_id == article_a
        && record.output_folder.as_deref() == Some(old_folder.as_path())));
    harness.close().await;
}

/// B2 반대 방향: 끝나지 않은 다른 작업이 A의 최종 폴더 아래를 이미 차지했으면
/// `begin_replacement_publishing`이 `false`를 돌려주어 A가 새 이름을 쓴다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b2_replacement_uses_a_new_name_when_an_unfinished_job_reserves_a_nested_path() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_a = 300u64;
    let old_folder = root.join("300");
    complete_article(&harness, article_a, &[VALID_WEBP]).await;

    settings_for(&harness, "300/{id}", OutputMode::Folder, true).await;
    let article_b = 301u64;
    let b_paths = publish_slides(&harness.site, article_b, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&b_paths[1]);
    let b_job = submit_one_article(harness.engine(), &article_url(&harness.site, article_b)).await;
    wait_for_job(harness.engine(), &b_job.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let b_staging = staging_folder(&harness.database_path(), &b_job.id);
    let b_staging_handle = open_handle_blocking_rename(&b_staging.join("001.webp"));
    gate.release();
    let b_final = old_folder.join("301");
    wait_for_condition("B reserves its nested final folder", || {
        stored_paths(&harness.database_path(), &b_job.id).1 == Some(b_final.clone())
    })
    .await;

    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    publish_slides(&harness.site, article_a, &[VALID_PNG]);
    let a_job = force_redownload_job(harness.engine(), article_a).await;
    let a_done = wait_for_terminal(harness.engine(), &a_job).await;
    assert_eq!(a_done.status, JobStatus::Completed, "{:?}", a_done.error);
    let next = root.join("300 (2)");
    assert_eq!(
        a_done.output_folder.as_deref(),
        Some(next.as_path()),
        "a reserved nested path must push the replacement to the next name"
    );
    assert_eq!(
        fs::read(old_folder.join("001.webp")).expect("read old A slide"),
        VALID_WEBP
    );

    drop(b_staging_handle);
    let b_done = wait_for_terminal(harness.engine(), &b_job.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    assert_eq!(b_done.output_folder.as_deref(), Some(b_final.as_path()));
    assert_folder_contents(&b_final, &[VALID_PNG, VALID_JPEG]);
    assert_eq!(
        fs::read(old_folder.join("001.webp")).expect("old A output stays in place"),
        VALID_WEBP
    );
    assert_folder_contents(&next, &[VALID_PNG]);
    harness.close().await;
}

/// B2 반대 방향: `.cbz`만 만드는 교체는 최종 폴더를 옮기거나 만들지 않으므로
/// 끝나지 않은 다른 작업이 하위 폴더를 예약해도 제자리에서 `.cbz`를 바꾼다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b2_cbz_replacement_ignores_an_unfinished_nested_folder() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Cbz, true).await;
    let article_a = 350u64;
    let old_archive = naming_archive_path(&root.join(article_a.to_string()));
    let old = complete_article(&harness, article_a, &[VALID_WEBP]).await;
    assert_eq!(old.output_archive.as_deref(), Some(old_archive.as_path()));

    settings_for(&harness, "350/{id}", OutputMode::Folder, true).await;
    let article_b = 351u64;
    let b_paths = publish_slides(&harness.site, article_b, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&b_paths[1]);
    let b_job = submit_one_article(harness.engine(), &article_url(&harness.site, article_b)).await;
    wait_for_job(harness.engine(), &b_job.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let b_staging = staging_folder(&harness.database_path(), &b_job.id);
    let b_staging_handle = open_handle_blocking_rename(&b_staging.join("001.webp"));
    gate.release();
    let b_final = root.join("350").join("351");
    wait_for_condition("B reserves its nested final folder", || {
        stored_paths(&harness.database_path(), &b_job.id).1 == Some(b_final.clone())
    })
    .await;

    settings_for(&harness, "{id}", OutputMode::Cbz, true).await;
    publish_slides(&harness.site, article_a, &[VALID_PNG]);
    let a_job = force_redownload_job(harness.engine(), article_a).await;
    let a_done = wait_for_terminal(harness.engine(), &a_job).await;
    assert_eq!(a_done.status, JobStatus::Completed, "{:?}", a_done.error);
    assert_eq!(
        a_done.output_archive.as_deref(),
        Some(old_archive.as_path()),
        "a .cbz-only replacement must replace its recorded archive in place"
    );
    assert_eq!(a_done.output_folder, None);
    assert_archive_contents(&old_archive, &[VALID_PNG]);
    assert!(!root.join("350 (2).cbz").exists());

    drop(b_staging_handle);
    let b_done = wait_for_terminal(harness.engine(), &b_job.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    assert_eq!(b_done.output_folder.as_deref(), Some(b_final.as_path()));
    assert_folder_contents(&b_final, &[VALID_PNG, VALID_JPEG]);
    assert_archive_contents(&old_archive, &[VALID_PNG]);
    harness.close().await;
}

/// B2 이름 선택: 재시도 작업이 처음 기록한 이름 R이 막혀 C를 기록한 뒤 공개가
/// `TargetExists`로 돌아오고 R이 다시 비면, R을 공개할 때 DB에도 R을 기록해야 한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b2_retry_records_the_rechosen_final_path_again_after_target_exists() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_730_601u64;
    let first = root.join(article_id.to_string());
    let paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&paths[1]);
    let job_id = submit_one_article(harness.engine(), &article_url(&harness.site, article_id))
        .await
        .id;
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let first_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("first final path recorded", || {
        stored_paths(&harness.database_path(), &job_id).1 == Some(first.clone())
    })
    .await;
    let failed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(
        stored_paths(&harness.database_path(), &job_id).1,
        Some(first.clone())
    );
    assert!(!first.exists());
    drop(first_handle);

    // 재시도 때 R을 막아 C를 기록하게 하고, C 공개가 TargetExists로 돌아오기
    // 전에 R을 비운다.
    fs::create_dir(&first).expect("block the first recorded name");
    let retry_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    harness
        .engine()
        .retry_job(&job_id)
        .await
        .expect("retry the failed job");
    let second = root.join(format!("{article_id} (2)"));
    wait_for_condition("next final path recorded", || {
        stored_paths(&harness.database_path(), &job_id).1 == Some(second.clone())
    })
    .await;
    fs::remove_dir(&first).expect("free the first recorded name");
    fs::create_dir(&second).expect("competing target appears at the recorded name");
    fs::write(second.join("keep.txt"), b"other owner").expect("write competing sentinel");
    drop(retry_handle);

    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.output_folder.as_deref(), Some(first.as_path()));
    assert_eq!(
        stored_paths(&harness.database_path(), &job_id).1.as_deref(),
        Some(first.as_path()),
        "the last recorded final path must match the folder that was published"
    );
    assert_folder_contents(&first, &[VALID_PNG, VALID_JPEG]);
    assert_eq!(
        fs::read(second.join("keep.txt")).expect("read competing sentinel"),
        b"other owner"
    );
    harness.close().await;
}

/// B2 실행 중 대기: A가 백업을 만든 뒤 공개를 재시도하는 동안 B가 A의 폴더
/// 아래 이름을 차지하려다 기다린다. 그때 B의 일시정지·취소는 A를 기다리지
/// 않고 바로 통하며, A의 최종 폴더 아래에 아무것도 만들지 않는다. 잠금을 풀어
/// A가 끝난 뒤 B를 다시 시작하면 완료된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b2_running_replacement_waits_while_a_nested_job_can_pause_or_cancel() {
    for (command, article_a, article_b) in [("pause", 400u64, 401u64), ("cancel", 410u64, 411u64)] {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        let root = harness.default_download_root.clone();
        settings_for(&harness, "{id}", OutputMode::Folder, true).await;
        let a_old_folder = root.join(article_a.to_string());
        complete_article(&harness, article_a, &[VALID_WEBP]).await;

        // B는 A의 최종 폴더 아래 이름을 쓰도록 미리 제출하고 Slide 응답을 잡아 둔다.
        settings_for(
            &harness,
            &format!("{article_a}/{{id}}"),
            OutputMode::Folder,
            true,
        )
        .await;
        let b_paths = publish_slides(&harness.site, article_b, &[VALID_PNG]);
        let b_gate = harness.site.hold_response(&b_paths[0]);
        let b_job =
            submit_one_article(harness.engine(), &article_url(&harness.site, article_b)).await;
        wait_for_job(harness.engine(), &b_job.id, |job| {
            job.status == JobStatus::Downloading
        })
        .await;
        let b_staging = staging_folder(&harness.database_path(), &b_job.id);

        // A의 교체는 이제 "{id}"로 시작한다. staging 이름 바꾸기를 막아 두면
        // A는 이전 폴더를 백업으로 옮긴 뒤 새 폴더 공개를 다시 시도하며 실행 중으로 남는다.
        settings_for(&harness, "{id}", OutputMode::Folder, true).await;
        let a_paths = publish_slides(&harness.site, article_a, &[VALID_PNG, VALID_JPEG]);
        let a_gate = harness.site.hold_response(&a_paths[1]);
        let a_job = force_redownload_job(harness.engine(), article_a).await;
        wait_for_job(harness.engine(), &a_job, |job| {
            job.status == JobStatus::Downloading && job.progress.completed == 1
        })
        .await;
        let a_staging = staging_folder(&harness.database_path(), &a_job);
        let a_staging_handle = open_handle_blocking_rename(&a_staging.join("001.webp"));
        let a_backup = backup_folder(&root, &a_job);
        a_gate.release();
        wait_for_condition(
            "A backs up its old folder while its publish is blocked",
            || {
                stored_paths(&harness.database_path(), &a_job).1 == Some(a_old_folder.clone())
                    && backups_recorded(&harness.database_path(), &a_job)
                    && a_backup.join("001.webp").is_file()
                    && !a_old_folder.exists()
            },
        )
        .await;

        // B가 Slide와 Sidecar를 준비하고 A의 백업 아래 이름을 차지하려는 동안
        // A는 아직 실행 중이어야 한다.
        b_gate.release();
        wait_for_condition("B waits under the running replacement", || {
            b_staging.join("001.webp").is_file()
                && b_staging.join("ComicInfo.xml").is_file()
                && b_staging.join("info.json").is_file()
                && backups_recorded(&harness.database_path(), &a_job)
                && job_status(&harness.database_path(), &a_job).as_deref() == Some("downloading")
        })
        .await;

        let snapshot = if command == "pause" {
            harness
                .engine()
                .pause_job(&b_job.id)
                .await
                .expect("pause B")
        } else {
            harness
                .engine()
                .cancel_job(&b_job.id)
                .await
                .expect("cancel B")
        };
        let expected = if command == "pause" {
            JobStatus::Paused
        } else {
            JobStatus::Cancelled
        };
        let b_after = snapshot
            .jobs
            .iter()
            .find(|job| job.id == b_job.id)
            .expect("B remains in the list");
        assert_eq!(b_after.status, expected, "{command}");
        assert_eq!(b_after.output_folder, None, "{command}");
        assert_eq!(
            job_status(&harness.database_path(), &a_job).as_deref(),
            Some("downloading"),
            "{command}: B must stop without waiting for A to finish"
        );
        assert!(
            backups_recorded(&harness.database_path(), &a_job),
            "{command}: A must still be publishing"
        );
        let b_final = a_old_folder.join(article_b.to_string());
        assert!(
            !b_final.exists(),
            "{command}: B must not create anything under A's folder"
        );
        assert!(!a_old_folder.exists(), "{command}");

        // A의 잠금을 풀어 완료하게 하고, B를 다시 시작해 완료한다.
        drop(a_staging_handle);
        let a_done = wait_for_terminal(harness.engine(), &a_job).await;
        assert_eq!(
            a_done.status,
            JobStatus::Completed,
            "{command}: {:?}",
            a_done.error
        );
        assert_eq!(
            a_done.output_folder.as_deref(),
            Some(a_old_folder.as_path())
        );
        assert_folder_contents(&a_old_folder, &[VALID_PNG, VALID_JPEG]);
        assert!(
            !b_final.exists(),
            "{command}: B did not publish before resuming"
        );

        let b_done = if command == "pause" {
            harness
                .engine()
                .resume_job(&b_job.id)
                .await
                .expect("resume B");
            wait_for_terminal(harness.engine(), &b_job.id).await
        } else {
            settings_for(
                &harness,
                &format!("{article_a}/{{id}}"),
                OutputMode::Folder,
                true,
            )
            .await;
            let retry_b =
                submit_one_article(harness.engine(), &article_url(&harness.site, article_b)).await;
            wait_for_terminal(harness.engine(), &retry_b.id).await
        };
        assert_eq!(
            b_done.status,
            JobStatus::Completed,
            "{command}: {:?}",
            b_done.error
        );
        assert_eq!(b_done.output_folder.as_deref(), Some(b_final.as_path()));
        assert_folder_contents(&b_final, &[VALID_PNG]);
        assert_eq!(
            fs::read(a_old_folder.join("001.webp")).expect("read A slide"),
            VALID_PNG
        );
        assert_eq!(
            fs::read(a_old_folder.join("002.webp")).expect("read A slide"),
            VALID_JPEG
        );
        harness.close().await;
    }
}

/// B3 (가): 이전 결과물을 백업으로 옮긴 뒤 worker가 멈춘 상태에서 download
/// root가 없으면 백업 기록을 유지해야 하며, 다시 연결한 뒤 시작하면 되돌리기가
/// 끝나야 한다. 강제 종료 대신 엔진 종료로 worker 중단 상태를 만든다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b3_rollback_keeps_backup_records_while_the_download_root_is_away() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let article_id = 9_730_201u64;
    let old_folder = root.join(article_id.to_string());
    let old_archive = naming_archive_path(&old_folder);
    complete_article(&harness, article_id, &[VALID_WEBP]).await;

    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let backup = backup_folder(&root, &job_id);
    let backup_archive = backup_archive(&root, &job_id);
    wait_for_condition("old outputs moved to backups", || {
        backup.join("001.webp").is_file() && backup_archive.is_file() && !old_folder.exists()
    })
    .await;
    harness.close().await;
    drop(staging_handle);
    assert_eq!(
        job_status(&harness.database_path(), &job_id).as_deref(),
        Some("downloading")
    );
    assert!(backups_recorded(&harness.database_path(), &job_id));

    let detached = root.with_file_name("downloads-detached-b3-backup");
    fs::rename(&root, &detached).expect("detach download root");
    harness.open().await;
    let failed = tokio::time::timeout(
        Duration::from_secs(10),
        wait_for_terminal(harness.engine(), &job_id),
    )
    .await
    .expect("job reaches terminal state while root is unavailable");
    assert_eq!(failed.status, JobStatus::Failed, "{:?}", failed.error);
    let error = failed.error.expect("missing root failure detail");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(error.path.as_deref(), Some(root.to_string_lossy().as_ref()));
    assert!(backups_recorded(&harness.database_path(), &job_id));
    assert!(detached
        .join(".hentaipaw-staging")
        .join(format!("{job_id}.hentaipaw-backup"))
        .join("001.webp")
        .is_file());
    assert!(detached
        .join(".hentaipaw-staging")
        .join(format!("{job_id}.hentaipaw-backup.cbz"))
        .is_file());
    assert!(!root.exists());
    harness.close().await;

    fs::rename(&detached, &root).expect("reattach download root");
    harness.open().await;
    assert!(!backups_recorded(&harness.database_path(), &job_id));
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert_archive_contents(&old_archive, &[VALID_WEBP]);
    assert!(!backup.exists());
    assert!(!backup_archive.exists());
    harness
        .engine()
        .retry_job(&job_id)
        .await
        .expect("retry after reconnecting the download root");
    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    assert_archive_contents(&old_archive, &[VALID_PNG, VALID_JPEG]);
    harness.close().await;
}

/// B3 (나): 완료 커밋 뒤 `.cbz` 백업 정리가 보류된 상태에서 download root가
/// 없으면 `pending_cleanup` 행을 유지하고, 다시 연결한 뒤 시작하면 정리한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b3_pending_cleanup_keeps_its_row_while_the_download_root_is_away() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let article_id = 9_730_301u64;
    let old_folder = root.join(article_id.to_string());
    let old_archive = naming_archive_path(&old_folder);
    complete_article(&harness, article_id, &[VALID_WEBP]).await;

    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let backup = backup_folder(&root, &job_id);
    let backup_archive = backup_archive(&root, &job_id);
    wait_for_condition("both old outputs backed up before completion", || {
        backup.join("001.webp").is_file() && backup_archive.is_file() && !old_folder.exists()
    })
    .await;
    let backup_handle = open_handle_blocking_rename(&backup_archive);
    drop(staging_handle);
    wait_for_condition("completion leaves the .cbz backup pending cleanup", || {
        job_status(&harness.database_path(), &job_id).as_deref() == Some("completed")
            && pending_cleanup_count(&harness.database_path()) == 1
            && !backup.exists()
            && backup_archive.is_file()
    })
    .await;
    drop(backup_handle);
    harness.close().await;

    let detached = root.with_file_name("downloads-detached-b3-pending");
    fs::rename(&root, &detached).expect("detach download root");
    harness.open().await;
    assert_eq!(
        pending_cleanup_count(&harness.database_path()),
        1,
        "pending cleanup row must survive an unavailable download root"
    );
    assert!(detached
        .join(".hentaipaw-staging")
        .join(format!("{job_id}.hentaipaw-backup.cbz"))
        .is_file());
    assert!(!root.exists());
    harness.close().await;

    fs::rename(&detached, &root).expect("reattach download root");
    harness.open().await;
    assert_eq!(pending_cleanup_count(&harness.database_path()), 0);
    assert!(!backup_archive.exists());
    assert!(!root.join(".hentaipaw-staging").exists());
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    assert_archive_contents(&old_archive, &[VALID_PNG, VALID_JPEG]);
    harness.close().await;
}

/// B3: 이미 실패한 교체 작업의 저장 오류는 다운로드 루트 접근 불가 `io_error`로
/// 덮어쓰지 않는다. 목록 제거는 오류를 돌려주고 작업과 백업 기록을 남기며,
/// 루트를 다시 연결하면 되돌리기와 오류 갱신이 끝난다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b3_failed_backup_keeps_its_error_and_row_while_the_download_root_is_away() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_730_501u64;
    let old_folder = root.join(article_id.to_string());
    complete_article(&harness, article_id, &[VALID_WEBP]).await;
    rusqlite::Connection::open(harness.database_path())
        .expect("open database for failing history trigger")
        .execute_batch(
            "CREATE TRIGGER refuse_history_insert BEFORE INSERT ON completed_history
             BEGIN SELECT RAISE(ABORT, 'history insert blocked'); END;",
        )
        .expect("install failing history trigger");

    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let backup = backup_folder(&root, &job_id);
    wait_for_condition("old folder moved to backup", || {
        backup.join("001.webp").is_file() && !old_folder.exists()
    })
    .await;
    let backup_handle = open_handle_blocking_rename(&backup.join("001.webp"));
    drop(staging_handle);

    let failed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let first_error = failed.error.expect("replacement failure detail");
    assert_eq!(
        first_error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{first_error:?}"
    );
    assert!(backups_recorded(&harness.database_path(), &job_id));
    drop(backup_handle);
    harness.close().await;

    let detached = root.with_file_name("downloads-detached-b3-error");
    fs::rename(&root, &detached).expect("detach download root");
    harness.open().await;
    assert_eq!(
        job_status(&harness.database_path(), &job_id).as_deref(),
        Some("failed")
    );
    assert_eq!(
        stored_job_error(&harness.database_path(), &job_id).map(|error| error.code),
        Some(ErrorCode::ReplacementBackupRemaining),
        "an inaccessible root must not overwrite the stored failure"
    );
    assert!(backups_recorded(&harness.database_path(), &job_id));
    let error = harness
        .engine()
        .remove_job(&job_id)
        .await
        .expect_err("removal must fail while the download root is away");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(error.path.as_deref(), Some(root.to_string_lossy().as_ref()));
    let snapshot = harness.engine().snapshot();
    assert!(snapshot.jobs.iter().any(|job| job.id == job_id));
    assert_eq!(
        job_status(&harness.database_path(), &job_id).as_deref(),
        Some("failed")
    );
    assert_eq!(
        stored_job_error(&harness.database_path(), &job_id).map(|error| error.code),
        Some(ErrorCode::ReplacementBackupRemaining)
    );
    assert!(backups_recorded(&harness.database_path(), &job_id));
    harness.close().await;

    fs::rename(&detached, &root).expect("reattach download root");
    harness.open().await;
    assert!(!backups_recorded(&harness.database_path(), &job_id));
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert!(!backup.exists());
    let restored =
        stored_job_error(&harness.database_path(), &job_id).expect("restored failure detail");
    assert_eq!(restored.code, ErrorCode::ReplacementFailed, "{restored:?}");
    let snapshot = harness
        .engine()
        .remove_job(&job_id)
        .await
        .expect("removal succeeds after the download root is reconnected");
    assert!(snapshot.jobs.iter().all(|job| job.id != job_id));
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    harness.close().await;
}

/// B4: 일부만 복원하면 저장된 오류와 스냅샷도 남은 `.cbz` 백업을 가리켜야
/// 하며, 잠금을 풀고 다시 제거하면 성공해야 한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b4_partial_restore_refreshes_the_stored_failed_error_to_the_remaining_backup() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let article_id = 9_730_401u64;
    let old_folder = root.join(article_id.to_string());
    let old_archive = naming_archive_path(&old_folder);
    complete_article(&harness, article_id, &[VALID_WEBP]).await;
    rusqlite::Connection::open(harness.database_path())
        .expect("open database for failing history trigger")
        .execute_batch(
            "CREATE TRIGGER refuse_history_insert BEFORE INSERT ON completed_history
             BEGIN SELECT RAISE(ABORT, 'history insert blocked'); END;",
        )
        .expect("install failing history trigger");

    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let backup = backup_folder(&root, &job_id);
    let backup_archive = backup_archive(&root, &job_id);
    wait_for_condition(
        "both old outputs backed up before new outputs publish",
        || backup.join("001.webp").is_file() && backup_archive.is_file() && !old_folder.exists(),
    )
    .await;
    let folder_handle = open_handle_blocking_rename(&backup.join("001.webp"));
    let archive_handle = open_handle_blocking_rename(&backup_archive);
    drop(staging_handle);

    let failed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let first_error = failed.error.clone().expect("replacement failure detail");
    assert_eq!(
        first_error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{first_error:?}"
    );
    assert_eq!(
        first_error.path.as_deref(),
        Some(backup.to_string_lossy().as_ref())
    );
    assert!(backup.join("001.webp").is_file());
    assert!(backup_archive.is_file());

    drop(folder_handle);
    let error = harness
        .engine()
        .remove_job(&job_id)
        .await
        .expect_err("remaining .cbz backup keeps the job in the list");
    assert_eq!(
        error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{error:?}"
    );
    assert_eq!(
        error.path.as_deref(),
        Some(backup_archive.to_string_lossy().as_ref()),
        "the command error must point at the remaining .cbz backup"
    );
    let snapshot = harness.engine().snapshot();
    let job = snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .expect("the failed job must remain in the list");
    assert_eq!(job.status, JobStatus::Failed);
    assert_eq!(
        job.error.as_ref(),
        Some(&error),
        "the snapshot error must match the new remaining backup"
    );
    assert_eq!(
        stored_job_error(&harness.database_path(), &job_id),
        Some(error.clone()),
        "the stored error must match the new remaining backup"
    );
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert!(!backup.exists());
    assert!(backup_archive.is_file());

    drop(archive_handle);
    let snapshot = harness
        .engine()
        .remove_job(&job_id)
        .await
        .expect("remove after the .cbz backup is unlocked");
    assert!(snapshot.jobs.iter().all(|job| job.id != job_id));
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert_archive_contents(&old_archive, &[VALID_WEBP]);
    assert!(!backup_archive.exists());
    assert!(!root.join(".hentaipaw-staging").exists());
    harness.close().await;
}

/// N2: 루트에 접근할 수 없어 `io_error`로 실패한 교체 작업을 다시 연결한 뒤
/// 일부만 복원하면, 명령 오류뿐 아니라 DB·스냅샷 오류도 남은 `.cbz` 백업을
/// 가리켜야 한다. 잠금을 풀면 제거가 성공한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn b4_reconnected_partial_restore_refreshes_a_stored_io_error() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let article_id = 9_730_701u64;
    let old_folder = root.join(article_id.to_string());
    let old_archive = naming_archive_path(&old_folder);
    complete_article(&harness, article_id, &[VALID_WEBP]).await;

    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let backup = backup_folder(&root, &job_id);
    let backup_archive = backup_archive(&root, &job_id);
    wait_for_condition("both old outputs backed up before interruption", || {
        backup.join("001.webp").is_file() && backup_archive.is_file() && !old_folder.exists()
    })
    .await;
    harness.close().await;
    drop(staging_handle);
    assert_eq!(
        job_status(&harness.database_path(), &job_id).as_deref(),
        Some("downloading")
    );
    assert!(backups_recorded(&harness.database_path(), &job_id));

    let detached = root.with_file_name("downloads-detached-n2");
    fs::rename(&root, &detached).expect("detach download root");
    harness.open().await;
    let failed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let root_error = failed.error.expect("missing root failure detail");
    assert_eq!(root_error.code, ErrorCode::IoError, "{root_error:?}");
    assert_eq!(
        root_error.path.as_deref(),
        Some(root.to_string_lossy().as_ref())
    );

    // 엔진을 켠 채 download root를 되돌리고 `.cbz` 백업만 잠근다.
    fs::rename(&detached, &root).expect("reattach download root");
    let archive_handle = open_handle_blocking_rename(&backup_archive);
    let error = harness
        .engine()
        .remove_job(&job_id)
        .await
        .expect_err("remaining .cbz backup keeps the job in the list");
    assert_eq!(
        error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{error:?}"
    );
    assert_eq!(
        error.path.as_deref(),
        Some(backup_archive.to_string_lossy().as_ref()),
        "the command error must point at the remaining .cbz backup"
    );
    let snapshot = harness.engine().snapshot();
    let job = snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .expect("the failed job must remain in the list");
    assert_eq!(job.status, JobStatus::Failed);
    assert_eq!(
        job.error.as_ref(),
        Some(&error),
        "the snapshot error must replace the earlier root io_error"
    );
    assert_eq!(
        stored_job_error(&harness.database_path(), &job_id),
        Some(error.clone()),
        "the stored error must replace the earlier root io_error"
    );
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert!(!backup.exists());
    assert!(backup_archive.is_file());

    drop(archive_handle);
    let snapshot = harness
        .engine()
        .remove_job(&job_id)
        .await
        .expect("remove after the .cbz backup is unlocked");
    assert!(snapshot.jobs.iter().all(|job| job.id != job_id));
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert_archive_contents(&old_archive, &[VALID_WEBP]);
    assert!(!backup.exists());
    assert!(!backup_archive.exists());
    assert!(!root.join(".hentaipaw-staging").exists());
    harness.close().await;
}
