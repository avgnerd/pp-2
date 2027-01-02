//! 이슈 #54: 정리 중 잠깐 남은 항목 때문에 staging 폴더가 남지 않는다.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use hentaipaw_engine::{DownloadJob, JobStatus, OutputMode};

use crate::redownload::{
    backup_folder, complete_article, force_redownload_job, settings_for, wait_for_cleanup_at,
};
use crate::support::{
    article_url, assert_archive_contents, create_directory_junction, open_handle_blocking_rename,
    publish_slides, staging_folder, submit_one_article, try_staging_folder, wait_for_condition,
    wait_for_job, wait_for_terminal, DurableHarness, TestArticle, TestResponse, VALID_JPEG,
    VALID_PNG, VALID_WEBP,
};

const TRANSIENT_NAME: &str = "001.WEBP.tmp";
const TRANSIENT_BYTES: &[u8] = b"not created by the app";
const RETRY_CREATED_FILES: [(&str, &[u8]); 2] = [
    (
        "001.tmp",
        b"created by another program during cleanup retry (tmp)",
    ),
    (
        "001.webp",
        b"created by another program during cleanup retry (webp)",
    ),
];

fn write_transient(directory: &Path) -> PathBuf {
    fs::create_dir_all(directory).expect("create transient parent");
    let path = directory.join(TRANSIENT_NAME);
    fs::write(&path, TRANSIENT_BYTES).expect("write transient file");
    path
}

fn write_retry_created_files(directory: &Path) {
    fs::create_dir_all(directory).expect("create retry-created parent");
    for (name, bytes) in RETRY_CREATED_FILES {
        fs::write(directory.join(name), bytes).expect("write retry-created file");
    }
}

fn assert_retry_created_files_intact(case: &str, directory: &Path, failures: &mut Vec<String>) {
    for (name, bytes) in RETRY_CREATED_FILES {
        let path = directory.join(name);
        match fs::read(&path) {
            Ok(actual) if actual == bytes => {}
            Ok(_) => failures.push(format!(
                "{}: cleanup retry changed the content of {}",
                case,
                path.display()
            )),
            Err(error) => failures.push(format!(
                "{}: cleanup retry removed or made unreadable {}: {error}",
                case,
                path.display()
            )),
        }
    }
}

fn pending_cleanup_count(database_path: &Path) -> i64 {
    rusqlite::Connection::open(database_path)
        .expect("open database for pending cleanup count")
        .query_row("SELECT COUNT(*) FROM pending_cleanup", [], |row| row.get(0))
        .expect("count pending cleanup rows")
}

async fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if condition() {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn assert_transient_intact(path: &Path) {
    assert_eq!(
        fs::read(path).expect("read transient file"),
        TRANSIENT_BYTES,
        "transient file content must stay unchanged: {}",
        path.display()
    );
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
    assert_eq!(failed.status, JobStatus::Failed, "{:?}", failed.error);
    assert_eq!(failed.progress.completed, 1);
    failed
}

/// 첫 Slide 검증 뒤 두 번째 Slide를 붙잡아 staging에 항목을 심을 시간을 만든다.
async fn held_second_slide_job(
    harness: &DurableHarness,
    article_id: u64,
    mode: OutputMode,
) -> (DownloadJob, PathBuf, crate::support::ResponseGate) {
    settings_for(harness, "{id}", mode, true).await;
    let paths = publish_slides(&harness.site, article_id, &[VALID_WEBP, VALID_PNG]);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    (submitted, staging, gate)
}

#[derive(Clone, Copy)]
enum LeftoverCase {
    Completed,
    Cancelled,
    StartOver,
    ListRemovedFailed,
    ListRemovedCompleted,
    ClearCompleted,
}

impl LeftoverCase {
    fn label(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Cancelled => "cancelled",
            Self::StartOver => "start_over",
            Self::ListRemovedFailed => "list_removed_failed",
            Self::ListRemovedCompleted => "list_removed_completed",
            Self::ClearCompleted => "clear_completed",
        }
    }
}

async fn completed_job_with_transient_staging(
    harness: &DurableHarness,
    database: &Path,
    article_id: u64,
) -> (DownloadJob, PathBuf, PathBuf) {
    settings_for(harness, "{id}", OutputMode::Folder, true).await;
    let completed = complete_article(harness, article_id, &[VALID_WEBP]).await;
    let root = harness.default_download_root.clone();
    wait_for_cleanup_at(&root).await;
    let staging = staging_folder(database, &completed.id);
    fs::create_dir_all(&staging).expect("recreate completed staging folder");
    fs::write(staging.join("ComicInfo.xml"), b"<xml/>").expect("write app sidecar");
    let foreign = write_transient(&staging);
    (completed, staging, foreign)
}

async fn run_leftover_case(case: LeftoverCase) -> Vec<String> {
    let mut failures = Vec::new();
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let database = harness.database_path();
    let (staging, foreign) = match case {
        LeftoverCase::Completed => {
            let article_id = 9_980_101u64;
            let (submitted, staging, gate) =
                held_second_slide_job(&harness, article_id, OutputMode::Cbz).await;
            let foreign = write_transient(&staging);
            gate.release();
            let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
            assert_eq!(
                completed.status,
                JobStatus::Completed,
                "{:?}",
                completed.error
            );
            wait_for_condition("completed first cleanup attempt removes app files", || {
                !staging.join("001.webp").exists()
                    && !staging.join("002.webp").exists()
                    && foreign.is_file()
            })
            .await;
            (staging, foreign)
        }
        LeftoverCase::Cancelled => {
            let article_id = 9_980_102u64;
            let (submitted, staging, gate) =
                held_second_slide_job(&harness, article_id, OutputMode::Cbz).await;
            let foreign = write_transient(&staging);
            let cancelled = tokio::time::timeout(
                Duration::from_secs(5),
                harness.engine().cancel_job(&submitted.id),
            )
            .await
            .expect("cancel must not wait for the transient file")
            .expect("cancel succeeds");
            assert_eq!(
                cancelled
                    .jobs
                    .iter()
                    .find(|job| job.id == submitted.id)
                    .expect("cancelled job")
                    .status,
                JobStatus::Cancelled
            );
            gate.release();
            assert!(staging.is_dir(), "first cleanup attempt must reach staging");
            assert!(foreign.is_file());
            assert!(
                !staging.join("001.webp").exists(),
                "first cleanup attempt must remove app-created Slide files"
            );
            (staging, foreign)
        }
        LeftoverCase::StartOver => {
            let article_id = 9_980_103u64;
            settings_for(&harness, "{id}", OutputMode::Cbz, true).await;
            let failed = failed_job_with_one_slide(&harness, article_id).await;
            let staging = staging_folder(&database, &failed.id);
            let foreign = write_transient(&staging);
            harness.site.serve(
                &format!("/cdn/{article_id}/2.webp"),
                TestResponse::bytes(VALID_PNG.to_vec()),
            );
            let gate = harness
                .site
                .hold_response(&format!("/articles/{article_id}"));
            tokio::time::timeout(
                Duration::from_secs(5),
                harness.engine().start_over_job(&failed.id),
            )
            .await
            .expect("start over must not wait for the transient file")
            .expect("start over succeeds");
            assert!(staging.is_dir(), "first cleanup attempt must reach staging");
            assert!(foreign.is_file());
            assert!(
                !staging.join("001.webp").exists(),
                "first cleanup attempt must remove the old staging Slide"
            );
            fs::remove_file(&foreign).expect("remove transient file");
            if !wait_until(Duration::from_secs(2), || {
                !staging.exists() && !staging.parent().expect("parent").exists()
            })
            .await
            {
                failures.push(format!(
                    "{}: staging folder and parent must disappear after the transient file is removed",
                    case.label()
                ));
            }
            gate.release();
            let completed = tokio::time::timeout(
                Duration::from_secs(10),
                wait_for_terminal(harness.engine(), &failed.id),
            )
            .await
            .expect("restarted job finishes");
            assert_eq!(
                completed.status,
                JobStatus::Completed,
                "{:?}",
                completed.error
            );
            assert_archive_contents(
                &harness
                    .default_download_root
                    .join(format!("{article_id}.cbz")),
                &[VALID_WEBP, VALID_PNG],
            );
            harness.close().await;
            return failures;
        }
        LeftoverCase::ListRemovedFailed => {
            let article_id = 9_980_104u64;
            settings_for(&harness, "{id}", OutputMode::Cbz, true).await;
            let failed = failed_job_with_one_slide(&harness, article_id).await;
            let staging = staging_folder(&database, &failed.id);
            let foreign = write_transient(&staging);
            let snapshot = tokio::time::timeout(
                Duration::from_secs(5),
                harness.engine().remove_job(&failed.id),
            )
            .await
            .expect("remove must not wait for the transient file")
            .expect("failed job is removed from the list");
            assert!(snapshot.jobs.is_empty());
            assert!(staging.is_dir(), "first cleanup attempt must reach staging");
            assert!(foreign.is_file());
            assert!(
                !staging.join("001.webp").exists(),
                "first cleanup attempt must remove the recorded staging Slide"
            );
            (staging, foreign)
        }
        LeftoverCase::ListRemovedCompleted => {
            let (completed, staging, foreign) =
                completed_job_with_transient_staging(&harness, &database, 9_980_106u64).await;
            let snapshot = tokio::time::timeout(
                Duration::from_secs(5),
                harness.engine().remove_job(&completed.id),
            )
            .await
            .expect("remove must not wait for the transient file")
            .expect("completed job is removed from the list");
            assert!(snapshot.jobs.is_empty());
            assert!(staging.is_dir(), "first cleanup attempt must reach staging");
            assert!(foreign.is_file());
            assert!(
                !staging.join("ComicInfo.xml").exists(),
                "first cleanup attempt must remove the app-created sidecar"
            );
            (staging, foreign)
        }
        LeftoverCase::ClearCompleted => {
            let (_completed, staging, foreign) =
                completed_job_with_transient_staging(&harness, &database, 9_980_107u64).await;
            let snapshot = tokio::time::timeout(
                Duration::from_secs(5),
                harness.engine().clear_completed_jobs(),
            )
            .await
            .expect("clear must not wait for the transient file")
            .expect("completed jobs are cleared from the list");
            assert!(snapshot.jobs.is_empty());
            assert!(staging.is_dir(), "first cleanup attempt must reach staging");
            assert!(foreign.is_file());
            assert!(
                !staging.join("ComicInfo.xml").exists(),
                "first cleanup attempt must remove the app-created sidecar"
            );
            (staging, foreign)
        }
    };
    fs::remove_file(&foreign).expect("remove transient file");
    let parent = staging.parent().expect("staging parent").to_path_buf();
    if !wait_until(Duration::from_secs(2), || {
        !staging.exists() && !parent.exists()
    })
    .await
    {
        failures.push(format!(
            "{}: staging folder ({}) and parent ({}) must disappear after the transient file is removed",
            case.label(),
            staging.display(),
            parent.display()
        ));
    }
    harness.close().await;
    failures
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transient_file_leftovers_remove_staging_folder_and_parent() {
    let cases = [
        LeftoverCase::Completed,
        LeftoverCase::Cancelled,
        LeftoverCase::StartOver,
        LeftoverCase::ListRemovedFailed,
        LeftoverCase::ListRemovedCompleted,
        LeftoverCase::ClearCompleted,
    ];
    let mut failures = Vec::new();
    for case in cases {
        failures.extend(run_leftover_case(case).await);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[derive(Clone, Copy)]
enum ParentOnlyCase {
    Cancelled,
    ListRemovedFailed,
}

impl ParentOnlyCase {
    fn label(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::ListRemovedFailed => "list_removed_failed",
        }
    }
}

async fn run_parent_only_case(case: ParentOnlyCase) -> Vec<String> {
    let mut failures = Vec::new();
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let database = harness.database_path();
    let root = harness.default_download_root.clone();
    let parent = root.join(".hentaipaw-staging");
    let foreign = match case {
        ParentOnlyCase::Cancelled => {
            let article_id = 9_980_201u64;
            let (submitted, staging, gate) =
                held_second_slide_job(&harness, article_id, OutputMode::Cbz).await;
            let foreign = write_transient(&parent);
            harness
                .engine()
                .cancel_job(&submitted.id)
                .await
                .expect("cancel succeeds");
            gate.release();
            assert!(
                !staging.exists(),
                "first cleanup attempt must remove the staging folder"
            );
            assert!(parent.is_dir());
            assert!(foreign.is_file());
            foreign
        }
        ParentOnlyCase::ListRemovedFailed => {
            let article_id = 9_980_202u64;
            settings_for(&harness, "{id}", OutputMode::Cbz, true).await;
            let failed = failed_job_with_one_slide(&harness, article_id).await;
            let staging = staging_folder(&database, &failed.id);
            let foreign = write_transient(&parent);
            tokio::time::timeout(
                Duration::from_secs(5),
                harness.engine().remove_job(&failed.id),
            )
            .await
            .expect("remove must not wait for the transient file")
            .expect("failed job is removed from the list");
            assert!(
                !staging.exists(),
                "first cleanup attempt must remove the staging folder"
            );
            assert!(parent.is_dir());
            assert!(foreign.is_file());
            foreign
        }
    };
    fs::remove_file(&foreign).expect("remove transient file");
    if !wait_until(Duration::from_secs(2), || !parent.exists()).await {
        failures.push(format!(
            "{}: empty staging parent must disappear after the transient file is removed",
            case.label()
        ));
    }
    harness.close().await;
    failures
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transient_file_in_parent_removes_empty_staging_parent() {
    let cases = [ParentOnlyCase::Cancelled, ParentOnlyCase::ListRemovedFailed];
    let mut failures = Vec::new();
    for case in cases {
        failures.extend(run_parent_only_case(case).await);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[derive(Clone, Copy)]
enum BackupForeignPlace {
    InsideBackupFolder,
    InParent,
}

impl BackupForeignPlace {
    fn label(self) -> &'static str {
        match self {
            Self::InsideBackupFolder => "inside_backup_folder",
            Self::InParent => "in_parent",
        }
    }
}

async fn completed_replacement_with_foreign(
    harness: &DurableHarness,
    article_id: u64,
    place: BackupForeignPlace,
) -> (DownloadJob, PathBuf, PathBuf, PathBuf) {
    settings_for(harness, "{id}", OutputMode::Folder, true).await;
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
    let parent = root.join(".hentaipaw-staging");
    let backup = backup_folder(&root, &job_id);
    wait_for_condition("old folder moved to its backup name", || {
        backup.join("001.webp").is_file() && !old_folder.exists()
    })
    .await;
    let foreign = match place {
        BackupForeignPlace::InsideBackupFolder => write_transient(&backup),
        BackupForeignPlace::InParent => write_transient(&parent),
    };
    drop(staging_handle);
    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    (completed, backup, foreign, parent)
}

async fn run_pending_backup_case(case: BackupForeignPlace) -> Vec<String> {
    let mut failures = Vec::new();
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let database = harness.database_path();
    let article_id = match case {
        BackupForeignPlace::InsideBackupFolder => 9_980_301u64,
        BackupForeignPlace::InParent => 9_980_302u64,
    };
    let (completed, backup, foreign, parent) =
        completed_replacement_with_foreign(&harness, article_id, case).await;
    match case {
        BackupForeignPlace::InsideBackupFolder => {
            wait_for_condition(
                "first pending cleanup attempt leaves the foreign file",
                || {
                    !backup.join("001.webp").exists()
                        && foreign.is_file()
                        && pending_cleanup_count(&database) == 1
                },
            )
            .await;
        }
        BackupForeignPlace::InParent => {
            wait_for_condition(
                "pending backup folder is cleaned before parent retry",
                || !backup.exists() && foreign.is_file() && pending_cleanup_count(&database) == 0,
            )
            .await;
        }
    }
    assert_transient_intact(&foreign);
    assert!(
        completed
            .output_folder
            .as_ref()
            .is_some_and(|folder| folder.join("001.webp").is_file()),
        "{}: completed output must stay in place",
        case.label()
    );
    fs::remove_file(&foreign).expect("remove transient file");
    if !wait_until(Duration::from_secs(2), || {
        !backup.exists() && !parent.exists() && pending_cleanup_count(&database) == 0
    })
    .await
    {
        failures.push(format!(
            "{}: backup folder, empty parent, and pending_cleanup row must disappear after the transient file is removed",
            case.label()
        ));
    }
    harness.close().await;
    failures
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn transient_file_leftovers_remove_replacement_backup_and_pending_record() {
    let mut failures = Vec::new();
    for case in [
        BackupForeignPlace::InsideBackupFolder,
        BackupForeignPlace::InParent,
    ] {
        failures.extend(run_pending_backup_case(case).await);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

async fn completed_cbz_with_persistent_staging_foreign(
    harness: &DurableHarness,
    article_id: u64,
) -> (DownloadJob, PathBuf, PathBuf) {
    let (submitted, staging, gate) =
        held_second_slide_job(harness, article_id, OutputMode::Cbz).await;
    let foreign = write_transient(&staging);
    gate.release();
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    wait_for_condition(
        "completed first cleanup attempt leaves the foreign file",
        || {
            !staging.join("001.webp").exists()
                && !staging.join("002.webp").exists()
                && foreign.is_file()
        },
    )
    .await;
    (completed, staging, foreign)
}

#[derive(Clone, Copy)]
enum RetryDeleteCase {
    StagingFolder,
    ReplacementBackupFolder,
}

impl RetryDeleteCase {
    fn label(self) -> &'static str {
        match self {
            Self::StagingFolder => "staging_folder",
            Self::ReplacementBackupFolder => "replacement_backup_folder",
        }
    }
}

async fn run_retry_delete_case(case: RetryDeleteCase) -> Vec<String> {
    let mut failures = Vec::new();
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let database = harness.database_path();
    let folder = match case {
        RetryDeleteCase::StagingFolder => {
            let (_completed, staging, foreign) =
                completed_cbz_with_persistent_staging_foreign(&harness, 9_980_801u64).await;
            assert_transient_intact(&foreign);
            staging
        }
        RetryDeleteCase::ReplacementBackupFolder => {
            let (_completed, backup, foreign, _parent) = completed_replacement_with_foreign(
                &harness,
                9_980_802u64,
                BackupForeignPlace::InsideBackupFolder,
            )
            .await;
            wait_for_condition(
                "first pending cleanup attempt leaves the foreign file",
                || {
                    !backup.join("001.webp").exists()
                        && foreign.is_file()
                        && pending_cleanup_count(&database) == 1
                },
            )
            .await;
            assert_transient_intact(&foreign);
            backup
        }
    };
    // 첫 정리 뒤 재시도가 도는 동안 다른 프로그램이 앱 이름 모양의 파일을
    // 만든다. 재시도가 여러 번 돈 뒤에도 그대로 남아 있어야 한다.
    tokio::time::sleep(Duration::from_millis(50)).await;
    write_retry_created_files(&folder);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_retry_created_files_intact(case.label(), &folder, &mut failures);
    harness.close().await;
    failures
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cleanup_retry_does_not_delete_files_created_after_first_cleanup() {
    let mut failures = Vec::new();
    for case in [
        RetryDeleteCase::StagingFolder,
        RetryDeleteCase::ReplacementBackupFolder,
    ] {
        failures.extend(run_retry_delete_case(case).await);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn persistent_leftover_does_not_block_other_jobs_list_removal_or_open() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    let article_a = 9_980_401u64;
    let (completed_a, staging_a, foreign_a) =
        completed_cbz_with_persistent_staging_foreign(&harness, article_a).await;
    let archive_a = root.join(format!("{article_a}.cbz"));
    assert_archive_contents(&archive_a, &[VALID_WEBP, VALID_PNG]);
    let before_a = harness
        .engine()
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == completed_a.id)
        .expect("completed job A");
    let retry_started = tokio::time::Instant::now();

    let article_b = 9_980_402u64;
    publish_slides(&harness.site, article_b, &[VALID_PNG]);
    let completed_b = tokio::time::timeout(Duration::from_millis(2_500), async {
        let submitted_b =
            submit_one_article(harness.engine(), &article_url(&harness.site, article_b)).await;
        wait_for_terminal(harness.engine(), &submitted_b.id).await
    })
    .await
    .expect("job B must be submitted and completed while job A's cleanup retry is still running");
    assert_eq!(
        completed_b.status,
        JobStatus::Completed,
        "{:?}",
        completed_b.error
    );
    let archive_b = root.join(format!("{article_b}.cbz"));
    assert_archive_contents(&archive_b, &[VALID_PNG]);
    assert!(staging_a.is_dir());
    assert_transient_intact(&foreign_a);
    let after_b = harness
        .engine()
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == completed_a.id)
        .expect("completed job A after job B");
    assert_eq!(after_b, before_a, "job A state must stay unchanged");

    tokio::time::timeout(
        Duration::from_secs(2),
        harness.engine().remove_job(&completed_b.id),
    )
    .await
    .expect("list removal must not wait for the persistent foreign file")
    .expect("job B is removed from the list");
    assert!(
        retry_started.elapsed() < Duration::from_secs(3),
        "list removal must be checked while job A's cleanup retry is still running"
    );
    assert!(staging_a.is_dir());
    assert_transient_intact(&foreign_a);
    assert_archive_contents(&archive_b, &[VALID_PNG]);
    assert_eq!(
        harness
            .engine()
            .snapshot()
            .jobs
            .into_iter()
            .find(|job| job.id == completed_a.id)
            .expect("completed job A after list removal"),
        before_a
    );

    harness.close().await;
    tokio::time::timeout(Duration::from_secs(2), harness.open())
        .await
        .expect("open must not wait for the persistent foreign file");
    let reopened_a = harness
        .engine()
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == completed_a.id)
        .expect("completed job A after reopen");
    assert_eq!(reopened_a.status, JobStatus::Completed);
    assert_eq!(reopened_a.output_archive, before_a.output_archive);
    assert!(staging_a.is_dir());
    assert_transient_intact(&foreign_a);
    assert_archive_contents(&archive_a, &[VALID_WEBP, VALID_PNG]);
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_during_cleanup_retry_finishes_within_one_second() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_980_501u64;
    let (_completed, staging, foreign) =
        completed_cbz_with_persistent_staging_foreign(&harness, article_id).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    tokio::time::timeout(Duration::from_secs(1), harness.close())
        .await
        .expect("shutdown must not wait for cleanup retries");
    assert!(staging.is_dir());
    assert_transient_intact(&foreign);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn new_download_completes_while_parent_cleanup_retries() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    let parent = root.join(".hentaipaw-staging");
    let article_a = 9_980_601u64;
    let (submitted_a, staging_a, gate_a) =
        held_second_slide_job(&harness, article_a, OutputMode::Cbz).await;
    let foreign = write_transient(&parent);
    gate_a.release();
    let completed_a = wait_for_terminal(harness.engine(), &submitted_a.id).await;
    assert_eq!(
        completed_a.status,
        JobStatus::Completed,
        "{:?}",
        completed_a.error
    );
    wait_for_condition(
        "first cleanup attempt removes staging A but not the parent",
        || !staging_a.exists() && parent.is_dir() && foreign.is_file(),
    )
    .await;

    let article_b = 9_980_602u64;
    let paths_b = publish_slides(&harness.site, article_b, &[VALID_WEBP, VALID_PNG]);
    let gate_b = harness.site.hold_response(&paths_b[0]);
    let submitted_b =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_b)).await;
    wait_for_condition(
        "new job creates its staging folder while waiting for Slide 1",
        || {
            try_staging_folder(&harness.database_path(), &submitted_b.id)
                .is_some_and(|staging| staging.is_dir())
        },
    )
    .await;
    let staging_b = staging_folder(&harness.database_path(), &submitted_b.id);
    assert!(
        foreign.is_file(),
        "parent transient file must stay until job B's staging folder exists"
    );
    fs::remove_file(&foreign)
        .expect("remove transient file after job B creates its staging folder");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        staging_b.is_dir(),
        "parent cleanup retry must leave the staging folder used by job B"
    );
    gate_b.release();
    let completed_b = wait_for_terminal(harness.engine(), &submitted_b.id).await;
    assert_eq!(
        completed_b.status,
        JobStatus::Completed,
        "{:?}",
        completed_b.error
    );
    assert_archive_contents(
        &root.join(format!("{article_b}.cbz")),
        &[VALID_WEBP, VALID_PNG],
    );
    assert_archive_contents(
        &root.join(format!("{article_a}.cbz")),
        &[VALID_WEBP, VALID_PNG],
    );
    assert!(
        wait_until(Duration::from_secs(2), || {
            !parent.exists() && !staging_b.exists()
        })
        .await,
        "staging parent and job B's staging folder must disappear after job B finishes"
    );
    harness.close().await;
}

#[derive(Clone, Copy)]
enum ParentBudgetCase {
    StagingFolder,
    ReplacementBackupFolder,
}

impl ParentBudgetCase {
    fn label(self) -> &'static str {
        match self {
            Self::StagingFolder => "staging_folder",
            Self::ReplacementBackupFolder => "replacement_backup_folder",
        }
    }
}

async fn run_parent_budget_case(case: ParentBudgetCase) -> Vec<String> {
    let mut failures = Vec::new();
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let database = harness.database_path();
    let root = harness.default_download_root.clone();
    let parent = root.join(".hentaipaw-staging");
    let (folder, foreign_in_folder, foreign_in_parent) = match case {
        ParentBudgetCase::StagingFolder => {
            let article_id = 9_980_811u64;
            let (submitted, staging, gate) =
                held_second_slide_job(&harness, article_id, OutputMode::Cbz).await;
            let foreign_in_folder = write_transient(&staging);
            let foreign_in_parent = write_transient(&parent);
            gate.release();
            let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
            assert_eq!(
                completed.status,
                JobStatus::Completed,
                "{:?}",
                completed.error
            );
            wait_for_condition(
                "first cleanup attempt leaves the staging and parent transient files",
                || {
                    !staging.join("001.webp").exists()
                        && !staging.join("002.webp").exists()
                        && foreign_in_folder.is_file()
                        && foreign_in_parent.is_file()
                },
            )
            .await;
            (staging, foreign_in_folder, foreign_in_parent)
        }
        ParentBudgetCase::ReplacementBackupFolder => {
            let article_id = 9_980_812u64;
            let (_completed, backup, foreign_in_folder, _parent) =
                completed_replacement_with_foreign(
                    &harness,
                    article_id,
                    BackupForeignPlace::InsideBackupFolder,
                )
                .await;
            wait_for_condition(
                "first pending cleanup attempt leaves the backup transient file",
                || {
                    !backup.join("001.webp").exists()
                        && foreign_in_folder.is_file()
                        && pending_cleanup_count(&database) == 1
                },
            )
            .await;
            let foreign_in_parent = write_transient(&parent);
            (backup, foreign_in_folder, foreign_in_parent)
        }
    };
    tokio::time::sleep(Duration::from_millis(50)).await;
    let retry_started = tokio::time::Instant::now();
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    fs::remove_file(&foreign_in_folder).expect("remove transient file in folder");
    if !wait_until(Duration::from_millis(1_200), || !folder.exists()).await {
        failures.push(format!(
            "{}: folder {} must disappear after its transient file is removed within the retry budget",
            case.label(),
            folder.display()
        ));
    }
    let remaining = Duration::from_millis(3_500).saturating_sub(retry_started.elapsed());
    tokio::time::sleep(remaining).await;
    assert!(
        foreign_in_parent.is_file(),
        "{}: parent transient file must still exist before its own removal",
        case.label()
    );
    fs::remove_file(&foreign_in_parent).expect("remove transient file in parent");
    if !wait_until(Duration::from_secs(2), || {
        !folder.exists() && !parent.exists()
    })
    .await
    {
        failures.push(format!(
            "{}: parent {} must disappear after its transient file is removed past the first retry budget (folder exists: {}, parent exists: {})",
            case.label(),
            parent.display(),
            folder.exists(),
            parent.exists()
        ));
    }
    harness.close().await;
    failures
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn separate_parent_retry_budget_removes_staging_and_backup_parents() {
    let mut failures = Vec::new();
    for case in [
        ParentBudgetCase::StagingFolder,
        ParentBudgetCase::ReplacementBackupFolder,
    ] {
        failures.extend(run_parent_budget_case(case).await);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clear_completed_jobs_keeps_retries_for_distinct_parents_that_share_a_path_key() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let base = harness
        .default_download_root
        .parent()
        .expect("temp root")
        .to_path_buf();
    let roots = [base.join("Straße"), base.join("Strasse")];
    let mut parents = Vec::new();
    let mut foreign_files = Vec::new();
    for (index, root) in roots.iter().enumerate() {
        let mut settings = harness.engine().settings();
        settings.download_root = root.clone();
        settings.output_template = "{id}".to_string();
        settings.output_mode = OutputMode::Cbz;
        settings.metadata_sidecars = true;
        harness
            .engine()
            .update_settings(settings)
            .await
            .expect("save Settings for the test download root");
        let parent = root.join(".hentaipaw-staging");
        let foreign = write_transient(&parent);
        let completed =
            complete_article(&harness, 9_980_821u64 + index as u64, &[VALID_WEBP]).await;
        let staging = staging_folder(&harness.database_path(), &completed.id);
        wait_for_condition(
            "completion cleanup removes staging while the parent transient file stays",
            || !staging.exists() && parent.is_dir() && foreign.is_file(),
        )
        .await;
        parents.push(parent);
        foreign_files.push(foreign);
    }

    // 완료 직후의 재시도가 부모를 대신 지우지 않도록 엔진을 다시 연 뒤 비운다.
    harness.reopen().await;
    let snapshot = harness
        .engine()
        .clear_completed_jobs()
        .await
        .expect("completed jobs are cleared from the list");
    assert!(
        snapshot.jobs.is_empty(),
        "completed jobs must leave the list"
    );

    tokio::time::sleep(Duration::from_millis(50)).await;
    for foreign in &foreign_files {
        assert_transient_intact(foreign);
    }
    for foreign in &foreign_files {
        fs::remove_file(foreign).expect("remove transient file from parent");
    }
    assert!(
        wait_until(Duration::from_secs(2), || {
            parents.iter().all(|parent| !parent.exists())
        })
        .await,
        "both separate parent folders must disappear after their transient files are removed (exists: {:?})",
        parents
            .iter()
            .map(|parent| parent.exists())
            .collect::<Vec<_>>()
    );
    harness.close().await;
}

#[derive(Clone, Copy)]
enum JunctionCase {
    StagingFolder,
    StagingParent,
    ReplacementBackupFolder,
}

impl JunctionCase {
    fn label(self) -> &'static str {
        match self {
            Self::StagingFolder => "staging_folder",
            Self::StagingParent => "staging_parent",
            Self::ReplacementBackupFolder => "replacement_backup_folder",
        }
    }
}

async fn run_junction_case(case: JunctionCase) -> Vec<String> {
    let mut failures = Vec::new();
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    let parent = root.join(".hentaipaw-staging");
    let target = root.join(format!("junction-target-{}", case.label()));
    let moved = root
        .parent()
        .expect("download root parent")
        .join(format!("moved-{}", case.label()));
    fs::create_dir_all(&target).expect("create junction target");
    fs::write(target.join("keep.txt"), b"keep me").expect("write junction sentinel");

    let link = match case {
        JunctionCase::StagingFolder => {
            let article_id = 9_980_701u64;
            let (submitted, staging, gate) =
                held_second_slide_job(&harness, article_id, OutputMode::Cbz).await;
            let foreign = write_transient(&staging);
            harness
                .engine()
                .cancel_job(&submitted.id)
                .await
                .expect("cancel succeeds");
            gate.release();
            assert!(staging.is_dir());
            assert!(foreign.is_file());
            fs::create_dir_all(&parent).expect("ensure staging parent");
            fs::write(parent.join("anchor.tmp"), b"keep parent").expect("write parent anchor");
            fs::rename(&staging, &moved).expect("move staging folder with foreign file aside");
            create_directory_junction(&staging, &target);
            staging
        }
        JunctionCase::StagingParent => {
            let article_id = 9_980_702u64;
            let (submitted, staging, gate) =
                held_second_slide_job(&harness, article_id, OutputMode::Cbz).await;
            let foreign = write_transient(&parent);
            harness
                .engine()
                .cancel_job(&submitted.id)
                .await
                .expect("cancel succeeds");
            gate.release();
            assert!(!staging.exists());
            assert!(foreign.is_file());
            fs::rename(&parent, &moved).expect("move staging parent with foreign file aside");
            create_directory_junction(&parent, &target);
            parent
        }
        JunctionCase::ReplacementBackupFolder => {
            let article_id = 9_980_703u64;
            let (_completed, backup, foreign, _parent) = completed_replacement_with_foreign(
                &harness,
                article_id,
                BackupForeignPlace::InsideBackupFolder,
            )
            .await;
            wait_for_condition(
                "first pending cleanup attempt fails on the foreign file",
                || {
                    !backup.join("001.webp").exists()
                        && foreign.is_file()
                        && pending_cleanup_count(&harness.database_path()) == 1
                },
            )
            .await;
            let backup_parent = backup.parent().expect("backup parent");
            fs::write(backup_parent.join("anchor.tmp"), b"keep parent")
                .expect("write parent anchor");
            fs::rename(&backup, &moved).expect("move backup folder with foreign file aside");
            create_directory_junction(&backup, &target);
            backup
        }
    };
    tokio::time::sleep(Duration::from_millis(500)).await;
    if !fs::symlink_metadata(&link)
        .expect("inspect link")
        .file_type()
        .is_symlink()
    {
        failures.push(format!(
            "{}: cleanup retry must not delete the junction {}",
            case.label(),
            link.display()
        ));
    }
    if fs::read(target.join("keep.txt")).ok().as_deref() != Some(b"keep me".as_slice()) {
        failures.push(format!(
            "{}: cleanup retry must not touch the junction target {}",
            case.label(),
            target.display()
        ));
    }
    harness.close().await;
    failures
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cleanup_retry_does_not_delete_a_junction_or_its_target() {
    let mut failures = Vec::new();
    for case in [
        JunctionCase::StagingFolder,
        JunctionCase::StagingParent,
        JunctionCase::ReplacementBackupFolder,
    ] {
        failures.extend(run_junction_case(case).await);
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
