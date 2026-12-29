//! 이슈 #12 첫 리뷰에서 나온 R1~R9, R12, R13 회귀 시험.
//!
//! 새 백업 배치는 `.hentaipaw-staging` 안에 있다. 고치기 전 결함을 그대로
//! 재현하기 위해 백업 위치를 찾는 도우미는 새 배치와 옛 배치를 모두 본다.

use std::fs;
use std::fs::File;
use std::path::{Path, PathBuf};

use hentaipaw_engine::{DownloadJob, ErrorCode, JobStatus, OutputMode};

use crate::redownload::{
    complete_article, complete_titled_article, force_redownload_job, publish_titled_slides,
    settings_for,
};
use crate::support::{
    article_url, assert_folder_contents, list_dir_sorted, open_handle_blocking_rename,
    publish_slides, read_archive, request_count, staging_folder, stored_paths, submit_one_article,
    try_staging_folder, wait_for_condition, wait_for_job, wait_for_terminal, DurableHarness,
    TestResponse, VALID_JPEG, VALID_PNG, VALID_WEBP,
};

fn staged_backup_folder(root: &Path, job_id: &str) -> PathBuf {
    root.join(".hentaipaw-staging")
        .join(format!("{job_id}.hentaipaw-backup"))
}

fn staged_backup_archive(root: &Path, job_id: &str) -> PathBuf {
    root.join(".hentaipaw-staging")
        .join(format!("{job_id}.hentaipaw-backup.cbz"))
}

fn old_backup_folder(root: &Path, job_id: &str) -> PathBuf {
    root.join(format!("{job_id}.hentaipaw-backup"))
}

fn old_backup_archive(root: &Path, job_id: &str) -> PathBuf {
    root.join(format!("{job_id}.hentaipaw-backup.cbz"))
}

fn locate_backup_folder(root: &Path, job_id: &str) -> Option<PathBuf> {
    let staged = staged_backup_folder(root, job_id);
    if staged.exists() {
        return Some(staged);
    }
    let old = old_backup_folder(root, job_id);
    old.exists().then_some(old)
}

fn locate_backup_archive(root: &Path, job_id: &str) -> Option<PathBuf> {
    let staged = staged_backup_archive(root, job_id);
    if staged.exists() {
        return Some(staged);
    }
    let old = old_backup_archive(root, job_id);
    old.exists().then_some(old)
}

fn replacement_backups_recorded(database_path: &Path, job_id: &str) -> bool {
    let connection =
        rusqlite::Connection::open(database_path).expect("open database to observe backups");
    connection
        .query_row(
            "SELECT replacement_backup_folder IS NOT NULL
                    OR replacement_backup_archive IS NOT NULL
             FROM jobs WHERE id = ?1",
            [job_id],
            |row| row.get::<_, bool>(0),
        )
        .expect("read replacement backup records")
}

fn database_error_code(database_path: &Path, job_id: &str) -> Option<String> {
    let connection =
        rusqlite::Connection::open(database_path).expect("open database to read job error");
    let raw: Option<String> = connection
        .query_row(
            "SELECT error_json FROM jobs WHERE id = ?1",
            [job_id],
            |row| row.get(0),
        )
        .expect("read stored job error");
    raw.map(|raw| {
        serde_json::from_str::<serde_json::Value>(&raw)
            .expect("parse stored job error")
            .get("code")
            .and_then(serde_json::Value::as_str)
            .expect("stored job error code")
            .to_string()
    })
}

async fn wait_for_folder_backup(root: &Path, job_id: &str, old_folder: &Path) -> PathBuf {
    let mut found = None;
    wait_for_condition("old folder moved to its backup", || {
        found =
            locate_backup_folder(root, job_id).filter(|backup| backup.join("001.webp").is_file());
        found.is_some() && !old_folder.exists()
    })
    .await;
    found.expect("backup folder path")
}

async fn wait_for_archive_backup(root: &Path, job_id: &str) -> PathBuf {
    let mut found = None;
    wait_for_condition("old archive moved to its backup", || {
        found = locate_backup_archive(root, job_id).filter(|backup| backup.is_file());
        found.is_some()
    })
    .await;
    found.expect("backup archive path")
}

fn assert_archive_only_slides(archive: &Path, slides: &[&[u8]]) {
    let entries = read_archive(archive);
    let expected = (1..=slides.len())
        .map(|number| format!("{number:03}.webp"))
        .collect::<Vec<_>>();
    assert_eq!(
        entries
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        expected,
        "archive entries in {}",
        archive.display()
    );
    for (offset, bytes) in slides.iter().enumerate() {
        assert_eq!(entries[offset].1, *bytes, "archive Slide {}", offset + 1);
    }
}

/// 폴더 자체의 이름 바꾸기·삭제를 막아 파일만 먼저 지워지는 되돌리기 실패를 만든다.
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

/// R1: 이전 폴더를 옮기는 동안 그 안에 다른 Article의 새 결과물이 생기면,
/// 옮긴 뒤 다시 확인해 되돌리고 실패해야 하며 다른 Article의 폴더를 지우면 안 된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r1_moved_backup_is_rechecked_before_replacing_and_keeps_nested_outputs() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_a = 9_710_001u64;
    let article_b = 9_710_002u64;
    let old_folder = root.join(article_a.to_string());
    complete_article(&harness, article_a, &[VALID_WEBP]).await;

    let a_paths = publish_slides(&harness.site, article_a, &[VALID_PNG, VALID_JPEG]);
    let b_paths = publish_slides(&harness.site, article_b, &[VALID_PNG]);
    let old_handle = open_handle_blocking_rename(&old_folder.join("001.webp"));
    let job_id = force_redownload_job(harness.engine(), article_a).await;
    wait_for_condition(
        "replacement records its backup plan while the old folder is locked",
        || {
            replacement_backups_recorded(&harness.database_path(), &job_id)
                && old_folder.exists()
                && try_staging_folder(&harness.database_path(), &job_id)
                    .is_some_and(|staging| staging.join("002.webp").is_file())
        },
    )
    .await;

    // A의 옛 폴더가 이름 바꾸기를 재시도하는 동안 이름 규칙을 A의 번호 아래로
    // 바꾸고 B를 완료해 B의 폴더를 A의 옛 폴더 안에 만든다.
    settings_for(
        &harness,
        &format!("{article_a}/{{id}}"),
        OutputMode::Folder,
        false,
    )
    .await;
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_b)).await;
    let b_done = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    assert_eq!(
        b_done.output_folder.as_deref(),
        Some(old_folder.join(article_b.to_string()).as_path())
    );
    let b_folder = old_folder.join(article_b.to_string());
    assert_eq!(
        fs::read(b_folder.join("001.webp")).expect("read B's Slide"),
        VALID_PNG
    );
    assert_eq!(list_dir_sorted(&b_folder), vec!["001.webp"]);
    assert_eq!(
        request_count(&harness.site, &b_paths[0]),
        1,
        "B must finish while A is retrying its old-folder move"
    );

    drop(old_handle);
    let a_done = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        a_done.status,
        JobStatus::Failed,
        "A's moved folder now contains B, so A must restore it and fail: {:?}",
        a_done.error
    );
    let error = a_done.error.expect("A replacement error");
    assert_eq!(error.code, ErrorCode::ReplacementFailed, "{error:?}");
    assert!(
        b_folder.join("001.webp").is_file(),
        "B's completed folder must survive A's failed replacement"
    );
    assert_eq!(
        fs::read(b_folder.join("001.webp")).expect("read B's restored Slide"),
        VALID_PNG
    );
    assert_eq!(
        fs::read(old_folder.join("001.webp")).expect("read A's restored Slide"),
        VALID_WEBP,
        "A's old output is restored around B"
    );
    assert!(
        locate_backup_folder(&root, &job_id).is_none(),
        "A's backup is gone after rollback"
    );
    assert_eq!(
        request_count(&harness.site, &a_paths[1]),
        1,
        "A's new second Slide stays in staging for retry"
    );
    harness.close().await;
}

/// R2: 완료된 교체의 `.cbz` 백업이 잠겨 남은 채 다른 이름 규칙으로 저장한
/// Article의 폴더가 그 백업 이름과 겹쳐도, 다음 시작이 그 폴더를 지우면 안 된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r2_completed_backup_cleanup_never_deletes_an_output_using_the_old_backup_name() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let article_a = 9_710_101u64;
    let article_b = 9_710_102u64;
    let old_folder = root.join(article_a.to_string());
    let old_archive = root.join(format!("{article_a}.cbz"));
    complete_article(&harness, article_a, &[VALID_WEBP]).await;

    let new_paths = publish_slides(&harness.site, article_a, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let job_id = force_redownload_job(harness.engine(), article_a).await;
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let backup_folder = wait_for_folder_backup(&root, &job_id, &old_folder).await;
    let backup_archive = wait_for_archive_backup(&root, &job_id).await;
    assert_eq!(
        backup_folder,
        staged_backup_folder(&root, &job_id),
        "replacement backups live inside the staging parent"
    );
    assert_eq!(
        backup_archive,
        staged_backup_archive(&root, &job_id),
        "replacement archive backups live inside the staging parent"
    );
    assert!(!old_backup_folder(&root, &job_id).exists());
    assert!(!old_backup_archive(&root, &job_id).exists());
    let backup_archive_handle = open_handle_blocking_rename(&backup_archive);
    drop(staging_handle);

    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    wait_for_condition(
        "folder backup removed while archive backup stays locked",
        || !backup_folder.exists() && backup_archive.is_file(),
    )
    .await;

    // 이름 규칙을 남은 백업 이름과 같은 글자로 바꾸고 다른 Article을 저장한다.
    let old_backup_leaf = format!("{job_id}.hentaipaw-backup");
    settings_for(&harness, &old_backup_leaf, OutputMode::Folder, false).await;
    publish_slides(&harness.site, article_b, &[VALID_PNG]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_b)).await;
    let b_done = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(b_done.status, JobStatus::Completed, "{:?}", b_done.error);
    let b_folder = root.join(&old_backup_leaf);
    assert_eq!(
        b_done.output_folder.as_deref(),
        Some(b_folder.as_path()),
        "B uses the literal naming rule that matches the old backup name"
    );
    assert_eq!(
        fs::read(b_folder.join("001.webp")).expect("read B's Slide"),
        VALID_PNG
    );

    drop(backup_archive_handle);
    harness.close().await;
    harness.open().await;
    assert!(
        !backup_archive.exists() && !staged_backup_archive(&root, &job_id).exists(),
        "the locked archive backup is cleaned on restart"
    );
    assert!(
        !root.join(".hentaipaw-staging").exists(),
        "the empty staging parent is removed on restart"
    );
    assert!(
        b_folder.is_dir(),
        "B's folder must not be deleted with A's old backup"
    );
    assert_eq!(list_dir_sorted(&b_folder), vec!["001.webp"]);
    assert_eq!(
        fs::read(b_folder.join("001.webp")).expect("read B's folder after restart"),
        VALID_PNG
    );
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    assert!(old_archive.is_file());
    harness.close().await;
}

/// R3: 새 결과물과 같은 내용의 이전 `.cbz`를 새 결과물로 착각해 staging으로
/// 옮기면 안 된다. 백업 계획만 있고 아직 옮기지 않았으면 이전 결과물은 제자리에 있다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r3_old_archive_with_identical_content_stays_in_place_when_backups_were_not_taken() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::FolderAndCbz, false).await;
    let article_id = 9_710_201u64;
    let old_folder = root.join(article_id.to_string());
    let old_archive = root.join(format!("{article_id}.cbz"));
    complete_article(&harness, article_id, &[VALID_WEBP]).await;
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old_handle = open_handle_blocking_rename(&old_folder.join("001.webp"));
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_condition(
        "replacement records its backup plan before the locked move fails",
        || {
            replacement_backups_recorded(&harness.database_path(), &job_id)
                && old_folder.exists()
                && old_archive.is_file()
                && locate_backup_folder(&root, &job_id).is_none()
                && locate_backup_archive(&root, &job_id).is_none()
        },
    )
    .await;
    harness.close().await;
    assert!(
        replacement_backups_recorded(&harness.database_path(), &job_id),
        "the backup plan stays recorded across the abrupt worker stop"
    );
    assert!(old_archive.is_file(), "old .cbz must exist before restart");
    assert!(old_folder.exists());

    harness.open().await;
    let failed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed, "{:?}", failed.error);
    assert_eq!(
        failed.error.as_ref().map(|error| error.code),
        Some(ErrorCode::ReplacementFailed),
        "{:?}",
        failed.error
    );
    assert!(
        old_archive.is_file(),
        "the old .cbz with identical content must not be mistaken for the new archive"
    );
    assert_archive_only_slides(&old_archive, &[VALID_WEBP]);
    assert_eq!(list_dir_sorted(&old_folder), vec!["001.webp"]);
    assert_eq!(
        fs::read(old_folder.join("001.webp")).expect("read old Slide"),
        VALID_WEBP
    );
    assert!(locate_backup_folder(&root, &job_id).is_none());
    assert!(locate_backup_archive(&root, &job_id).is_none());

    drop(old_handle);
    harness
        .engine()
        .retry_job(&job_id)
        .await
        .expect("retry after old outputs stayed in place");
    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    wait_for_condition("replacement cleanup", || {
        !root.join(".hentaipaw-staging").exists()
            && !staged_backup_folder(&root, &job_id).exists()
            && !staged_backup_archive(&root, &job_id).exists()
    })
    .await;
    assert_eq!(list_dir_sorted(&old_folder), vec!["001.webp"]);
    assert_eq!(
        fs::read(old_folder.join("001.webp")).expect("read new Slide"),
        VALID_WEBP
    );
    assert_archive_only_slides(&old_archive, &[VALID_WEBP]);
    harness.close().await;
}

async fn failed_replacement_with_locked_backup(
    harness: &DurableHarness,
    article_id: u64,
) -> (DownloadJob, PathBuf, PathBuf, PathBuf, File, File) {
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
    gate.release();
    let backup = wait_for_folder_backup(&root, &job_id, &old_folder).await;
    let backup_handle = open_handle_blocking_rename(&backup.join("001.webp"));
    let failed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.clone().expect("replacement failure detail");
    assert_eq!(
        error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{error:?}"
    );
    (
        failed,
        old_folder,
        backup,
        staging,
        staging_handle,
        backup_handle,
    )
}

/// R4: 백업을 되돌리지 못한 실패 교체가 남아 있을 때 같은 Article을 다시
/// 받아 완료하고 실패 작업을 지우면, 먼저 남은 백업을 되돌려 백업이 고아로 남지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r4_new_replacement_restores_a_pending_backup_before_replacing_again() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_710_301u64;
    let (failed, old_folder, backup, _staging, staging_handle, backup_handle) =
        failed_replacement_with_locked_backup(&harness, article_id).await;
    drop(staging_handle);
    drop(backup_handle);
    assert!(
        backup.join("001.webp").is_file(),
        "the failed replacement still owns the old backup"
    );
    assert!(!old_folder.exists());

    publish_slides(&harness.site, article_id, &[VALID_JPEG]);
    let job3_id = force_redownload_job(harness.engine(), article_id).await;
    let completed = wait_for_terminal(harness.engine(), &job3_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(old_folder.as_path())
    );
    assert_folder_contents(&old_folder, &[VALID_JPEG]);
    assert!(
        !backup.exists(),
        "the earlier pending backup was restored and then replaced, not left behind"
    );

    let snapshot = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect("remove the failed replacement");
    assert!(snapshot.jobs.iter().all(|job| job.id != failed.id));
    assert!(
        !backup.exists(),
        "removing the failed job must not orphan its backup"
    );
    assert_eq!(locate_backup_folder(&root, &failed.id), None);
    assert_eq!(
        snapshot
            .jobs
            .iter()
            .map(|job| (job.id.as_str(), job.status))
            .collect::<Vec<_>>(),
        vec![(job3_id.as_str(), JobStatus::Completed)]
    );
    assert_folder_contents(&old_folder, &[VALID_JPEG]);
    wait_for_condition(
        "staging cleanup after removing the failed replacement",
        || !root.join(".hentaipaw-staging").exists(),
    )
    .await;
    assert!(!root.join(".hentaipaw-staging").exists());
    harness.close().await;
}

/// R4 보강: 남은 백업을 되돌리지 못하면 같은 Article의 새 교체는 그 최종
/// 이름을 쓰지 않고 다음 이름을 쓰며, 남은 백업 기록을 건드리지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pending_backup_reserves_its_final_name_while_restore_is_blocked() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_710_351u64;
    let (failed, old_folder, backup, _staging, staging_handle, backup_handle) =
        failed_replacement_with_locked_backup(&harness, article_id).await;

    publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let job3_id = force_redownload_job(harness.engine(), article_id).await;
    let completed = wait_for_terminal(harness.engine(), &job3_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let next = root.join(format!("{article_id} (2)"));
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(next.as_path()),
        "the pending backup keeps the old final name reserved"
    );
    assert_folder_contents(&next, &[VALID_PNG]);
    assert!(
        backup.join("001.webp").is_file(),
        "the failed job's backup stays where its record points"
    );
    assert!(!old_folder.exists());
    let row = rusqlite::Connection::open(harness.database_path())
        .expect("open database to observe failed job")
        .query_row(
            "SELECT final_folder, replacement_backup_folder FROM jobs WHERE id = ?1",
            [&failed.id],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                ))
            },
        )
        .expect("read failed job row");
    assert_eq!(
        row.0.as_deref(),
        Some(old_folder.to_string_lossy().as_ref())
    );
    assert_eq!(row.1.as_deref(), Some(backup.to_string_lossy().as_ref()));

    drop(staging_handle);
    drop(backup_handle);
    let restored = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect("restore the backup and remove the failed replacement");
    assert!(restored.jobs.iter().all(|job| job.id != failed.id));
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert!(!backup.exists());
    harness.close().await;
}

/// 백업 기록은 있는데 복원 대상이 없으면 `NotNeeded`로 넘기지 않고 오류를
/// 돌려주며, 작업과 남은 백업을 그대로 둔다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn backup_record_without_a_restore_target_is_not_not_needed() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_711_101u64;
    let (failed, old_folder, backup, _staging, staging_handle, backup_handle) =
        failed_replacement_with_locked_backup(&harness, article_id).await;
    drop(staging_handle);
    drop(backup_handle);
    rusqlite::Connection::open(harness.database_path())
        .expect("open database to clear the restore target")
        .execute(
            "UPDATE jobs SET final_folder = NULL WHERE id = ?1",
            [&failed.id],
        )
        .expect("remove the recorded restore target");

    let error = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect_err("a backup record without a restore target must not be ignored");
    assert_eq!(
        error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{error:?}"
    );
    assert_eq!(
        error.path.as_deref(),
        Some(backup.to_string_lossy().as_ref())
    );
    assert!(backup.join("001.webp").is_file());
    assert!(!old_folder.exists());
    assert!(replacement_backups_recorded(
        &harness.database_path(),
        &failed.id
    ));
    assert!(harness
        .engine()
        .snapshot()
        .jobs
        .iter()
        .any(|job| job.id == failed.id));
    harness.close().await;
}

/// 이전 완료 작업 행을 교체 완료와 함께 없앨 때 그 작업의 staging 정리가
/// 남아 있으면 정리 계획도 함께 보존되어야 한다.
#[tokio::test]
async fn superseded_completed_job_leftover_staging_is_still_cleaned() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_711_201u64;
    let old_folder = root.join(article_id.to_string());
    let old = complete_article(&harness, article_id, &[VALID_WEBP]).await;
    wait_for_condition("old completed job cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    let leftover_staging = staging_folder(&harness.database_path(), &old.id);
    fs::create_dir_all(&leftover_staging).expect("recreate the old job's staging folder");
    fs::write(leftover_staging.join("001.webp"), VALID_WEBP).expect("write leftover staging Slide");

    publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    wait_for_condition(
        "the superseded completed job's leftover staging is still cleaned",
        || !leftover_staging.exists() && !root.join(".hentaipaw-staging").exists(),
    )
    .await;
    assert_folder_contents(&old_folder, &[VALID_PNG]);
    assert_eq!(harness.engine().snapshot().jobs.len(), 1);
    harness.close().await;
}

/// R5: 오래된 교체 시도가 이전 결과물을 백업으로 옮긴 직후 죽었을 때, 새
/// 완료 작업이 있어도 다음 시작이 이전 결과물을 원래 자리로 되돌려야 한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r5_startup_restores_an_older_attempts_backup_even_when_a_newer_job_exists() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_710_401u64;
    let old_folder = root.join(article_id.to_string());
    complete_article(&harness, article_id, &[VALID_WEBP]).await;

    // job-2 fails after verifying its first Slide, leaving a resumable staging.
    let failing_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    harness
        .site
        .serve(&failing_paths[1], TestResponse::status(500));
    let job2_id = force_redownload_job(harness.engine(), article_id).await;
    let failed2 = wait_for_terminal(harness.engine(), &job2_id).await;
    assert_eq!(failed2.status, JobStatus::Failed);
    assert_eq!(failed2.progress.completed, 1);
    assert_folder_contents(&old_folder, &[VALID_WEBP]);

    // job-3 completes a newer replacement with the same two-Slide sequence
    // (so job-2's saved sequence can still resume) and removes job-1.
    publish_slides(&harness.site, article_id, &[VALID_JPEG, VALID_PNG]);
    let job3_id = force_redownload_job(harness.engine(), article_id).await;
    let completed3 = wait_for_terminal(harness.engine(), &job3_id).await;
    assert_eq!(
        completed3.status,
        JobStatus::Completed,
        "{:?}",
        completed3.error
    );
    assert_folder_contents(&old_folder, &[VALID_JPEG, VALID_PNG]);
    // Retrying job-2 moves job-3's output to its backup, then stops while the
    // new folder publish is blocked.
    harness
        .site
        .serve(&failing_paths[1], TestResponse::bytes(VALID_JPEG.to_vec()));
    let staging2 = staging_folder(&harness.database_path(), &job2_id);
    let staging_handle = open_handle_blocking_rename(&staging2.join("001.webp"));
    harness
        .engine()
        .retry_job(&job2_id)
        .await
        .expect("retry job-2 while job-3 is the completed latest job");
    let backup = wait_for_folder_backup(&root, &job2_id, &old_folder).await;
    assert_eq!(
        fs::read(backup.join("001.webp")).expect("read old backup Slide"),
        VALID_JPEG
    );
    harness.close().await;
    assert!(replacement_backups_recorded(
        &harness.database_path(),
        &job2_id
    ));
    assert!(backup.join("001.webp").is_file());
    assert!(!old_folder.exists());

    harness.open().await;
    let snapshot = harness.engine().snapshot();
    let failed_job2 = snapshot
        .jobs
        .iter()
        .find(|job| job.id == job2_id)
        .expect("older unfinished replacement becomes failed");
    assert_eq!(failed_job2.status, JobStatus::Failed);
    assert!(
        old_folder.join("001.webp").is_file(),
        "the old output must be back at its original name, not only in a backup"
    );
    assert_folder_contents(&old_folder, &[VALID_JPEG, VALID_PNG]);
    assert_eq!(
        locate_backup_folder(&root, &job2_id),
        None,
        "startup rollback must remove the backup record and path"
    );
    assert!(
        snapshot
            .jobs
            .iter()
            .any(|job| job.id == job3_id && job.status == JobStatus::Completed),
        "the newer completed job stays in the list"
    );
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].output_folder.as_deref(),
        Some(old_folder.as_path())
    );
    assert_eq!(history[0].slide_count, 2);
    drop(staging_handle);
    harness.close().await;
}

/// R6: 첫 교체의 백업이 잠겨 남은 상태에서 두 번째 교체가 완료되어 이전
/// 완료 작업 행을 없애도, 잠금 해제 뒤 다시 시작하면 첫 백업을 지워야 한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r6_pending_backup_survives_superseded_completed_job_deletion() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_710_501u64;
    let old_folder = root.join(article_id.to_string());
    complete_article(&harness, article_id, &[VALID_WEBP]).await;

    let first_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&first_paths[1]);
    let job2_id = force_redownload_job(harness.engine(), article_id).await;
    wait_for_job(harness.engine(), &job2_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job2_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let backup1 = wait_for_folder_backup(&root, &job2_id, &old_folder).await;
    assert_eq!(
        backup1,
        staged_backup_folder(&root, &job2_id),
        "replacement backups live inside the staging parent"
    );
    assert!(!old_backup_folder(&root, &job2_id).exists());
    let backup1_handle = open_handle_blocking_rename(&backup1.join("001.webp"));
    drop(staging_handle);
    let completed2 = wait_for_terminal(harness.engine(), &job2_id).await;
    assert_eq!(
        completed2.status,
        JobStatus::Completed,
        "{:?}",
        completed2.error
    );
    wait_for_condition("first backup cleanup blocked by the lock", || {
        backup1.join("001.webp").is_file() && old_folder.join("002.webp").is_file()
    })
    .await;
    assert!(backup1.join("001.webp").is_file());

    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let job3_id = force_redownload_job(harness.engine(), article_id).await;
    let completed3 = wait_for_terminal(harness.engine(), &job3_id).await;
    assert_eq!(
        completed3.status,
        JobStatus::Completed,
        "{:?}",
        completed3.error
    );
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert!(
        backup1.join("001.webp").is_file(),
        "the still-locked first backup stays until restart"
    );
    let jobs = harness.engine().snapshot().jobs;
    assert!(
        jobs.iter().all(|job| job.id != job2_id),
        "the older completed replacement row is removed: {:?}",
        jobs.iter().map(|job| job.id.as_str()).collect::<Vec<_>>()
    );
    assert!(jobs.iter().any(|job| job.id == job3_id));

    // 시작 staging 정리가 건드리면 안 되는, 기록되지 않은 백업 모양 경로.
    let lookalike = root
        .join(".hentaipaw-staging")
        .join("unrecorded-job.hentaipaw-backup");
    fs::create_dir_all(&lookalike).expect("create unrecorded backup lookalike");
    fs::write(lookalike.join("keep.txt"), b"not an app backup")
        .expect("write unrecorded backup lookalike file");

    drop(backup1_handle);
    harness.close().await;
    harness.open().await;
    assert!(
        !backup1.exists() && !staged_backup_folder(&root, &job2_id).exists(),
        "the first backup must not become an orphan after job-2's row is deleted"
    );
    assert_eq!(
        fs::read(lookalike.join("keep.txt")).expect("read unrecorded backup lookalike"),
        b"not an app backup",
        "startup cleanup must not touch an unrecorded backup-shaped path"
    );
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert_eq!(harness.engine().snapshot().jobs.len(), 1);
    harness.close().await;
}

/// R7: 긴 한글 제목이 든 중첩 템플릿에서도 백업 이름이 짧아져 교체가
/// 같은 이름에서 이뤄져야 하며 `(2)` 사본을 만들면 안 된다.
#[tokio::test]
async fn r7_long_nested_title_still_replaces_at_the_recorded_name() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{title}/{id}", OutputMode::Folder, true).await;
    let article_id = 9_710_601u64;
    let title = "가".repeat(300);
    let old = complete_titled_article(&harness, article_id, &title, &[VALID_WEBP]).await;
    let old_folder = old.output_folder.clone().expect("old output folder");
    let old_name = old_folder
        .file_name()
        .expect("old folder name")
        .to_string_lossy()
        .into_owned();
    assert_eq!(old_name, article_id.to_string());

    publish_titled_slides(&harness.site, article_id, &title, &[VALID_PNG, VALID_JPEG]);
    let job_id = force_redownload_job(harness.engine(), article_id).await;
    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(old_folder.as_path()),
        "the long nested output must be replaced at the recorded name, not copied as (2)"
    );
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    wait_for_condition("replacement cleanup with no backup or staging", || {
        !root.join(".hentaipaw-staging").exists() && locate_backup_folder(&root, &job_id).is_none()
    })
    .await;
    let snapshot = harness.engine().snapshot();
    assert_eq!(snapshot.jobs.len(), 1);
    assert_eq!(snapshot.jobs[0].id, job_id);
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].output_folder.as_deref(),
        Some(old_folder.as_path())
    );
    harness.close().await;
}

/// R8: 새 폴더를 놓은 뒤 완료 기록 저장이 실패하고 되돌리기가 막혀도 새
/// 폴더를 일부만 지우지 않아야 하며, 잠금 해제·재시작 뒤 재시도와 제거가 모두 복원된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r8_blocked_rollback_keeps_the_new_folder_intact_and_recovers_after_restart() {
    for command in ["retry", "remove"] {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        let root = harness.default_download_root.clone();
        settings_for(&harness, "{id}", OutputMode::Folder, true).await;
        let article_id = if command == "retry" {
            9_710_701u64
        } else {
            9_710_702u64
        };
        let old_folder = root.join(article_id.to_string());
        complete_article(&harness, article_id, &[VALID_WEBP]).await;
        {
            let connection =
                rusqlite::Connection::open(harness.database_path()).expect("open database");
            connection
                .execute_batch(
                    "CREATE TRIGGER refuse_history_insert BEFORE INSERT ON completed_history
                     BEGIN SELECT RAISE(ABORT, 'history insert blocked'); END;",
                )
                .expect("install failing history trigger");
        }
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
                    && replacement_backups_recorded(&harness.database_path(), &job_id)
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
                    && fs::read(old_folder.join("002.webp")).expect("read new Slide 2")
                        == VALID_JPEG
            },
        )
        .await;

        let locked_folder = open_directory_blocking_rename(&old_folder);
        blocker
            .execute_batch("ROLLBACK;")
            .expect("release SQLite writer lock");
        drop(blocker);

        let failed = wait_for_terminal(harness.engine(), &job_id).await;
        assert_eq!(
            failed.status,
            JobStatus::Failed,
            "{command}: {:?}",
            failed.error
        );
        let error = failed.error.clone().expect("replacement failure detail");
        assert_eq!(
            error.code,
            ErrorCode::ReplacementBackupRemaining,
            "{command}: {error:?}"
        );
        assert!(
            old_folder.join("001.webp").is_file()
                && old_folder.join("002.webp").is_file()
                && old_folder.join("ComicInfo.xml").is_file()
                && old_folder.join("info.json").is_file(),
            "{command}: a blocked rollback must rename the folder, not delete some files first"
        );

        drop(locked_folder);
        {
            let connection =
                rusqlite::Connection::open(harness.database_path()).expect("open database");
            connection
                .execute_batch("DROP TRIGGER refuse_history_insert;")
                .expect("drop failing history trigger");
        }
        harness.close().await;
        harness.open().await;
        match command {
            "retry" => {
                harness
                    .engine()
                    .retry_job(&job_id)
                    .await
                    .expect("retry after the rollback lock is released");
                let completed = wait_for_terminal(harness.engine(), &job_id).await;
                assert_eq!(
                    completed.status,
                    JobStatus::Completed,
                    "{command}: {:?}",
                    completed.error
                );
                assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
                assert_eq!(harness.engine().snapshot().jobs.len(), 1);
                let history = harness
                    .engine()
                    .completed_history()
                    .await
                    .expect("read Completed History");
                assert_eq!(history.len(), 1);
                assert_eq!(history[0].slide_count, 2);
            }
            "remove" => {
                let snapshot = harness
                    .engine()
                    .remove_job(&job_id)
                    .await
                    .expect("remove the failed replacement after its rollback failed");
                assert!(snapshot.jobs.iter().all(|job| job.id != job_id));
                assert_folder_contents(&old_folder, &[VALID_WEBP]);
                let history = harness
                    .engine()
                    .completed_history()
                    .await
                    .expect("read Completed History");
                assert_eq!(history.len(), 1);
                assert_eq!(history[0].slide_count, 1);
            }
            _ => unreachable!(),
        }
        wait_for_condition("staging cleanup after the replacement command", || {
            !root.join(".hentaipaw-staging").exists()
        })
        .await;
        assert!(!root.join(".hentaipaw-staging").exists());
        assert!(locate_backup_folder(&root, &job_id).is_none());
        harness.close().await;
    }
}

/// R9: 이전 결과물을 백업으로 옮긴 교체 작업이 재시작 뒤 대기열에 남아 있을
/// 때 취소해도, 이전 결과물이 원래 자리로 돌아와야 한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r9_cancelling_a_queued_replacement_after_restart_restores_its_backup() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_a = 9_710_801u64;
    let article_b = 9_710_802u64;
    let article_c = 9_710_803u64;
    let old_folder = root.join(article_a.to_string());
    complete_article(&harness, article_a, &[VALID_WEBP]).await;

    // B와 C를 일시정지해 둔다.
    let b_paths = publish_slides(&harness.site, article_b, &[VALID_PNG]);
    let c_paths = publish_slides(&harness.site, article_c, &[VALID_PNG]);
    let b_gate = harness.site.hold_response(&b_paths[0]);
    let c_gate = harness.site.hold_response(&c_paths[0]);
    let b_job = submit_one_article(harness.engine(), &article_url(&harness.site, article_b)).await;
    let c_job = submit_one_article(harness.engine(), &article_url(&harness.site, article_c)).await;
    wait_for_job(harness.engine(), &b_job.id, |job| {
        job.status == JobStatus::Downloading
    })
    .await;
    wait_for_job(harness.engine(), &c_job.id, |job| {
        job.status == JobStatus::Downloading
    })
    .await;
    harness
        .engine()
        .pause_job(&b_job.id)
        .await
        .expect("pause B");
    harness
        .engine()
        .pause_job(&c_job.id)
        .await
        .expect("pause C");

    // A의 교체 작업을 시작한다.
    let a_paths = publish_slides(&harness.site, article_a, &[VALID_PNG, VALID_JPEG]);
    let a_gate = harness.site.hold_response(&a_paths[1]);
    let replacement_id = force_redownload_job(harness.engine(), article_a).await;
    wait_for_job(harness.engine(), &replacement_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &replacement_id);
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));

    // 교체 작업이 실행 중일 때 B와 C를 재개한다. B만 두 번째 활성 슬롯을
    // 차지하고 C는 대기열에 남는다.
    let b_gate2 = harness.site.hold_response(&b_paths[0]);
    let c_gate2 = harness.site.hold_response(&c_paths[0]);
    drop(b_gate);
    drop(c_gate);
    harness
        .engine()
        .resume_job(&b_job.id)
        .await
        .expect("resume B");
    harness
        .engine()
        .resume_job(&c_job.id)
        .await
        .expect("resume C");
    wait_for_job(harness.engine(), &b_job.id, |job| {
        matches!(job.status, JobStatus::Resolving | JobStatus::Downloading)
    })
    .await;

    a_gate.release();
    let backup = wait_for_folder_backup(&root, &replacement_id, &old_folder).await;
    harness.close().await;
    assert!(replacement_backups_recorded(
        &harness.database_path(),
        &replacement_id
    ));
    assert!(backup.join("001.webp").is_file());
    assert!(!old_folder.exists());

    // 재시작: B와 C가 앞선 순서로 두 슬롯을 차지하므로 교체 작업은 대기한다.
    harness.open().await;
    wait_for_job(harness.engine(), &replacement_id, |job| {
        job.status == JobStatus::Queued
    })
    .await;
    drop(staging_handle);
    let cancelled = harness
        .engine()
        .cancel_job(&replacement_id)
        .await
        .expect("cancel the queued replacement");
    let cancelled_job = cancelled
        .jobs
        .iter()
        .find(|job| job.id == replacement_id)
        .expect("cancelled replacement job");
    assert_eq!(cancelled_job.status, JobStatus::Cancelled);
    assert!(
        old_folder.join("001.webp").is_file(),
        "cancelling a queued replacement must restore the old output first"
    );
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert!(!backup.exists(), "the backup is restored, not left behind");
    assert!(!staging.exists(), "cancel cleans the replacement staging");
    assert!(locate_backup_folder(&root, &replacement_id).is_none());
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].output_folder.as_deref(),
        Some(old_folder.as_path())
    );
    drop(b_gate2);
    drop(c_gate2);
    harness.close().await;
}

/// R12: 완료한 Article의 Completed History를 초기화한 뒤 `force_redownload`를
/// 해도 조용히 건너뛰지 않고 작업을 추가하며, 이전 결과물을 모르므로 이름 겹침
/// 규칙에 따라 다음 이름에 저장한다.
#[tokio::test]
async fn r12_force_redownload_adds_a_job_after_completed_history_is_reset() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_710_901u64;
    let old_folder = root.join(article_id.to_string());
    let old = complete_article(&harness, article_id, &[VALID_WEBP]).await;

    let duplicate = harness
        .engine()
        .submit_text(&article_url(&harness.site, article_id))
        .await
        .expect("submit the completed Article");
    assert_eq!(duplicate.added.len(), 0);
    assert_eq!(duplicate.already_downloaded.len(), 1);
    harness
        .engine()
        .reset_completed_history()
        .await
        .expect("reset Completed History");

    publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let forced = harness
        .engine()
        .force_redownload(&[article_id])
        .await
        .expect("force redownload after resetting Completed History");
    assert_eq!(
        forced.added.len(),
        1,
        "force_redownload must add a job even without a Completed History record"
    );
    assert!(forced.duplicates.is_empty());
    assert!(forced.already_downloaded.is_empty());
    let completed = wait_for_terminal(harness.engine(), &forced.added[0].job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert!(completed.is_replacement);
    let next = root.join(format!("{article_id} (2)"));
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(next.as_path()),
        "without a history record the existing folder is avoided by the name-overlap rule"
    );
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert_folder_contents(&next, &[VALID_PNG]);
    wait_for_condition("new output cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    let snapshot = harness.engine().snapshot();
    assert_eq!(snapshot.jobs.len(), 2);
    assert!(snapshot.jobs.iter().any(|job| job.id == old.id));
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].output_folder.as_deref(), Some(next.as_path()));
    harness.close().await;
}

/// R13: 백업만 잠금 해제한 뒤 목록에서 제거하면, 되돌리기는 성공하고
/// staging 정리만 실패한 상태다. 이때 작업 오류가 실제 상태에 맞게 DB·메모리·
/// 스냅샷에 갱신되어 없어진 백업 위치를 계속 가리키면 안 된다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn r13_successful_rollback_updates_the_replacement_error_before_staging_cleanup_fails() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_711_001u64;
    let (failed, old_folder, backup, staging, staging_handle, backup_handle) =
        failed_replacement_with_locked_backup(&harness, article_id).await;
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read history");
    let old_completed_id = harness
        .engine()
        .snapshot()
        .jobs
        .iter()
        .find(|job| job.article_id == article_id && job.status == JobStatus::Completed)
        .expect("old completed job")
        .id
        .clone();
    let mut snapshots = harness.engine().subscribe();
    let before = snapshots.borrow_and_update().clone();

    drop(backup_handle);
    let error = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect_err("the locked staging file keeps the job in the list");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");

    let observed = snapshots.borrow_and_update().clone();
    assert!(
        observed.revision > before.revision,
        "the restored state must be published even though removing the job fails"
    );
    let job = observed
        .jobs
        .iter()
        .find(|job| job.id == failed.id)
        .expect("failed job stays in the list");
    assert_eq!(job.status, JobStatus::Failed);
    let restored_error = job.error.clone().expect("updated failure detail");
    assert_ne!(
        restored_error.code,
        ErrorCode::ReplacementBackupRemaining,
        "the backup was restored, so the error must not claim it remains: {restored_error:?}"
    );
    assert_eq!(restored_error.code, ErrorCode::ReplacementFailed);
    assert!(
        restored_error.path.is_none(),
        "the restored error must not point at the removed backup: {restored_error:?}"
    );
    assert_ne!(
        database_error_code(&harness.database_path(), &failed.id).as_deref(),
        Some("replacement_backup_remaining"),
        "the database error must match the restored state"
    );
    assert_eq!(
        database_error_code(&harness.database_path(), &failed.id).as_deref(),
        Some("replacement_failed")
    );
    assert!(
        old_folder.join("001.webp").is_file(),
        "the backup was restored to the original folder"
    );
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    assert!(!backup.exists());
    assert!(
        staging.join("001.webp").is_file(),
        "the locked staging remains so cleanup still fails"
    );
    assert_eq!(
        job_by_id(&harness.engine().snapshot(), &failed.id).error,
        Some(restored_error.clone())
    );

    drop(staging_handle);
    let snapshot = harness
        .engine()
        .remove_job(&failed.id)
        .await
        .expect("removing succeeds after the staging lock is released");
    assert_eq!(
        snapshot
            .jobs
            .iter()
            .map(|job| job.id.clone())
            .collect::<Vec<_>>(),
        vec![old_completed_id]
    );
    assert!(!staging.exists());
    assert!(!root.join(".hentaipaw-staging").exists());
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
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

fn job_by_id<'a>(snapshot: &'a hentaipaw_engine::EngineSnapshot, job_id: &str) -> &'a DownloadJob {
    snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .unwrap_or_else(|| panic!("job {job_id} missing from snapshot"))
}
