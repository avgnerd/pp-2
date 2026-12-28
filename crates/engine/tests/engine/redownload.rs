//! 이슈 #12 구현 계약 1~10, 16: 중복 확인과 안전한 다시 받기.

use std::path::{Path, PathBuf};

use hentaipaw_engine::{
    DownloadJob, DuplicateArticle, DuplicateReason, ErrorCode, JobStatus, OutputMode, Settings,
};

use crate::support::{
    article_url, assert_archive_contents, assert_folder_contents, create_directory_junction,
    list_dir_sorted, naming_archive_path, open_handle_blocking_rename, publish_slides,
    request_count, staging_folder, submit_one_article, wait_for_condition, wait_for_job,
    wait_for_terminal, DurableHarness, EngineHarness, TestArticle, TestResponse, TestSite,
    VALID_JPEG, VALID_PNG, VALID_WEBP,
};

async fn settings_for(harness: &DurableHarness, template: &str, mode: OutputMode, sidecars: bool) {
    harness
        .engine()
        .update_settings(Settings {
            download_root: harness.default_download_root.clone(),
            metadata_sidecars: sidecars,
            output_template: template.to_string(),
            output_mode: mode,
        })
        .await
        .expect("save test Settings");
}

async fn use_settings(harness: &EngineHarness, template: &str, mode: OutputMode, sidecars: bool) {
    harness
        .engine
        .update_settings(Settings {
            download_root: harness.download_root(),
            metadata_sidecars: sidecars,
            output_template: template.to_string(),
            output_mode: mode,
        })
        .await
        .expect("save test Settings");
}

fn backup_folder(root: &Path, job_id: &str) -> PathBuf {
    root.join(format!("{job_id}.hentaipaw-backup"))
}

fn backup_archive(root: &Path, job_id: &str) -> PathBuf {
    root.join(format!("{job_id}.hentaipaw-backup.cbz"))
}

fn has_replacement_backup(root: &Path) -> bool {
    list_dir_sorted(root)
        .iter()
        .any(|name| name.ends_with(".hentaipaw-backup") || name.ends_with(".hentaipaw-backup.cbz"))
}

fn writes_folder(mode: OutputMode) -> bool {
    matches!(mode, OutputMode::Folder | OutputMode::FolderAndCbz)
}

fn writes_archive(mode: OutputMode) -> bool {
    matches!(mode, OutputMode::Cbz | OutputMode::FolderAndCbz)
}

async fn wait_for_replacement_cleanup(harness: &EngineHarness) {
    let root = harness.download_root();
    wait_for_condition("replacement backups and staging to be cleaned", || {
        !has_replacement_backup(&root) && !root.join(".hentaipaw-staging").exists()
    })
    .await;
}

async fn force_and_wait(harness: &EngineHarness, article_id: u64) -> DownloadJob {
    let result = harness
        .engine
        .force_redownload(&[article_id])
        .await
        .expect("force redownload succeeds");
    assert_eq!(result.added.len(), 1);
    assert_eq!(result.added[0].article_id, article_id);
    assert!(result.duplicates.is_empty());
    assert!(result.already_downloaded.is_empty());
    wait_for_terminal(&harness.engine, &result.added[0].job_id).await
}

type ReplacementJobRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

fn replacement_job_row(database_path: &Path, job_id: &str) -> ReplacementJobRow {
    rusqlite::Connection::open(database_path)
        .expect("open database to inspect the replacement job")
        .query_row(
            "SELECT status, final_folder, output_folder, output_archive,
                    replacement_backup_folder, replacement_backup_archive
             FROM jobs WHERE id = ?1",
            [job_id],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .expect("read the replacement job row")
}

async fn run_control(harness: &EngineHarness, job_id: &str, command: &str) -> Vec<DownloadJob> {
    let snapshot = match command {
        "retry" => harness.engine.retry_job(job_id).await,
        "start_over" => harness.engine.start_over_job(job_id).await,
        _ => unreachable!("unknown test command {command}"),
    }
    .expect("a command that does not apply still returns the current snapshot");
    snapshot.jobs
}

async fn exercise_control_on_completed_replacement(command: &str) {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let article_id = 9_602_801u64;
    let folder = root.join(article_id.to_string());
    let archive = naming_archive_path(&folder);
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    assert_eq!(
        wait_for_terminal(&harness.engine, &old.id).await.status,
        JobStatus::Completed
    );
    publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let forced = harness
        .engine
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    let job_id = forced.added[0].job_id.clone();
    let completed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert!(completed.is_replacement);
    let mut expected_root = vec![article_id.to_string(), format!("{article_id}.cbz")];
    expected_root.sort();
    wait_for_condition("completed replacement cleanup", || {
        let row = replacement_job_row(&harness.database_path(), &job_id);
        row.4.is_none() && row.5.is_none() && list_dir_sorted(&root) == expected_root
    })
    .await;

    let before_row = replacement_job_row(&harness.database_path(), &job_id);
    let before_jobs = harness.engine.snapshot().jobs;
    let before_history = harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History");

    let jobs_after = run_control(&harness, &job_id, command).await;

    assert_eq!(
        replacement_job_row(&harness.database_path(), &job_id),
        before_row,
        "{command}: an inapplicable command must not change the job row"
    );
    assert_eq!(
        jobs_after, before_jobs,
        "{command}: an inapplicable command must return the current snapshot"
    );
    assert_eq!(
        list_dir_sorted(&root),
        expected_root,
        "{command}: the completed outputs and no backup must remain"
    );
    assert_folder_contents(&folder, &[VALID_PNG, VALID_JPEG]);
    assert_archive_contents(&archive, &[VALID_PNG, VALID_JPEG]);
    assert_eq!(
        harness
            .engine
            .completed_history()
            .await
            .expect("read Completed History after the command"),
        before_history,
        "{command}: Completed History must not change"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn retry_does_nothing_for_a_completed_replacement() {
    exercise_control_on_completed_replacement("retry").await;
}

#[tokio::test]
async fn start_over_does_nothing_for_a_completed_replacement() {
    exercise_control_on_completed_replacement("start_over").await;
}

async fn exercise_control_on_running_replacement(command: &str) {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_602_811u64;
    let old_folder = root.join(article_id.to_string());
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    assert_eq!(
        wait_for_terminal(&harness.engine, &old.id).await.status,
        JobStatus::Completed
    );
    publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let old_handle = open_handle_blocking_rename(&old_folder.join("001.webp"));
    let forced = harness
        .engine
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    let job_id = forced.added[0].job_id.clone();
    wait_for_condition(
        "replacement backup recorded before moving the old folder",
        || {
            replacement_job_row(&harness.database_path(), &job_id)
                .4
                .is_some()
        },
    )
    .await;

    let before_row = replacement_job_row(&harness.database_path(), &job_id);
    let backup = PathBuf::from(before_row.4.clone().expect("recorded folder backup"));
    let before_jobs = harness.engine.snapshot().jobs;
    let jobs_after = run_control(&harness, &job_id, command).await;

    assert_eq!(
        replacement_job_row(&harness.database_path(), &job_id),
        before_row,
        "{command}: a command for a running replacement must not clear its backup record"
    );
    assert_eq!(
        jobs_after, before_jobs,
        "{command}: a command for a running replacement must return the current snapshot"
    );
    assert!(
        old_folder.join("001.webp").is_file(),
        "{command}: the old output is still in place while its move is blocked"
    );
    assert!(
        !backup.exists(),
        "{command}: the backup move has not happened yet"
    );

    drop(old_handle);
    let completed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{command}: the running replacement must still complete: {:?}",
        completed.error
    );
    let expected_root = vec![article_id.to_string()];
    wait_for_condition("running replacement cleanup", || {
        let row = replacement_job_row(&harness.database_path(), &job_id);
        row.4.is_none() && row.5.is_none() && list_dir_sorted(&root) == expected_root
    })
    .await;
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    assert_eq!(harness.engine.snapshot().jobs.len(), 1);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn retry_does_nothing_while_a_replacement_is_running() {
    exercise_control_on_running_replacement("retry").await;
}

#[tokio::test]
async fn start_over_does_nothing_while_a_replacement_is_running() {
    exercise_control_on_running_replacement("start_over").await;
}

async fn complete_article(harness: &DurableHarness, article_id: u64, slides: &[&[u8]]) {
    publish_slides(&harness.site, article_id, slides);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "error: {:?}",
        completed.error
    );
}

fn publish_titled_slides(
    site: &TestSite,
    article_id: u64,
    title: &str,
    slides: &[&[u8]],
) -> Vec<String> {
    let mut article = TestArticle::new(article_id);
    article.title = title.to_string();
    let mut paths = Vec::new();
    for (offset, bytes) in slides.iter().enumerate() {
        let path = format!("/cdn/{article_id}/{}.webp", offset + 1);
        site.serve(&path, TestResponse::bytes(bytes.to_vec()));
        article.slide_urls.push(site.url(&path));
        paths.push(path);
    }
    site.publish(&article);
    paths
}

async fn complete_titled_article(
    harness: &DurableHarness,
    article_id: u64,
    title: &str,
    slides: &[&[u8]],
) -> DownloadJob {
    publish_titled_slides(&harness.site, article_id, title, slides);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "error: {:?}",
        completed.error
    );
    completed
}

#[tokio::test]
async fn completed_article_is_reported_as_already_downloaded_with_history_details() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let done_id = 9_600_001u64;
    complete_article(&harness, done_id, &[VALID_WEBP, VALID_PNG]).await;
    let record = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History")
        .pop()
        .expect("one Completed History record");
    let before = harness.engine().snapshot();

    let result = harness
        .engine()
        .submit_text(&article_url(&harness.site, done_id))
        .await
        .expect("resubmitting a completed Article is a normal result");

    assert!(result.added.is_empty());
    assert!(result.duplicates.is_empty());
    assert_eq!(result.already_downloaded.len(), 1);
    let already = &result.already_downloaded[0];
    assert_eq!(already.article_id, done_id);
    assert_eq!(already.title, record.title);
    assert_eq!(already.completed_at, record.completed_at);
    assert_eq!(already.output_folder, record.output_folder);
    assert_eq!(already.output_archive, record.output_archive);
    assert_eq!(
        result.snapshot, before,
        "already completed Articles create no job and publish no snapshot"
    );
    let json = serde_json::to_value(&result).expect("serialize SubmissionResult");
    let already_json = &json["alreadyDownloaded"][0];
    let record_json = serde_json::to_value(&record).expect("serialize history record");
    assert_eq!(already_json["articleId"], done_id);
    assert_eq!(already_json["title"], record.title);
    assert_eq!(already_json["completedAt"], record_json["completedAt"]);
    assert_eq!(
        already_json["outputFolder"],
        serde_json::to_value(&record.output_folder).expect("serialize output folder")
    );
    assert_eq!(already_json["outputArchive"], serde_json::json!(null));
    assert_eq!(harness.engine().snapshot().jobs.len(), 1);
    harness.close().await;
}

#[tokio::test]
async fn mixed_submission_adds_new_articles_while_already_downloaded_articles_get_no_job() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let done_id = 9_600_011u64;
    let new_id = 9_600_012u64;
    complete_article(&harness, done_id, &[VALID_WEBP]).await;
    publish_slides(&harness.site, new_id, &[VALID_PNG]);
    let before = harness.engine().snapshot();

    let result = harness
        .engine()
        .submit_text(&format!(
            "{}\n{}\n{}",
            article_url(&harness.site, done_id),
            article_url(&harness.site, new_id),
            harness
                .site
                .url(&format!("/viewer?articleId={done_id}&page=2")),
        ))
        .await
        .expect("mixed submission succeeds");

    assert_eq!(result.added.len(), 1);
    assert_eq!(result.added[0].article_id, new_id);
    assert!(result.duplicates.is_empty());
    assert_eq!(result.already_downloaded.len(), 1);
    assert_eq!(result.already_downloaded[0].article_id, done_id);
    assert_eq!(
        result
            .snapshot
            .jobs
            .iter()
            .filter(|job| job.article_id == done_id)
            .count(),
        1,
        "the already downloaded Article must not gain another job"
    );
    assert_eq!(result.snapshot.jobs.len(), before.jobs.len() + 1);
    let new_job = wait_for_terminal(harness.engine(), &result.added[0].job_id).await;
    assert_eq!(new_job.status, JobStatus::Completed, "{:?}", new_job.error);
    harness.close().await;
}

#[tokio::test]
async fn moving_completed_files_does_not_change_already_downloaded_detection() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let done_id = 9_600_021u64;
    complete_article(&harness, done_id, &[VALID_WEBP]).await;
    let folder = harness.default_download_root.join(done_id.to_string());
    let moved = harness.default_download_root.join("moved-elsewhere");
    std::fs::rename(&folder, &moved).expect("move the completed folder");
    let record = harness
        .engine()
        .completed_history()
        .await
        .expect("read history")
        .pop()
        .expect("history record");

    let result = harness
        .engine()
        .submit_text(&article_url(&harness.site, done_id))
        .await
        .expect("resubmission succeeds");

    assert!(result.added.is_empty());
    assert_eq!(result.already_downloaded.len(), 1);
    assert_eq!(
        result.already_downloaded[0].output_folder, record.output_folder,
        "duplicate checking must not inspect whether files still exist"
    );
    assert!(moved.is_dir());
    harness.close().await;
}

#[tokio::test]
async fn force_redownload_adds_a_replacement_job_and_captures_current_settings() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_031u64;
    complete_article(&harness, article_id, &[VALID_WEBP]).await;
    let old_folder = harness.default_download_root.join(article_id.to_string());
    let new_template = "redownloaded/{id}";
    settings_for(&harness, new_template, OutputMode::FolderAndCbz, false).await;

    let result = harness
        .engine()
        .force_redownload(&[article_id])
        .await
        .expect("force redownload succeeds");

    assert_eq!(result.added.len(), 1);
    assert_eq!(result.added[0].article_id, article_id);
    assert!(result.duplicates.is_empty());
    assert!(result.already_downloaded.is_empty());
    let replacement = result
        .snapshot
        .jobs
        .iter()
        .find(|job| job.id == result.added[0].job_id)
        .expect("the added replacement job is in the snapshot");
    assert!(replacement.is_replacement);
    let result_json = serde_json::to_value(&result).expect("serialize force result");
    assert_eq!(
        result_json["snapshot"]["jobs"]
            .as_array()
            .expect("snapshot jobs")
            .iter()
            .find(|job| job["id"] == replacement.id.as_str())
            .expect("replacement job JSON")["isReplacement"],
        serde_json::json!(true)
    );
    let completed = wait_for_terminal(harness.engine(), &replacement.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "error: {:?}",
        completed.error
    );
    assert!(completed.is_replacement);
    let new_folder = harness
        .default_download_root
        .join("redownloaded")
        .join(article_id.to_string());
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(new_folder.as_path())
    );
    assert_eq!(
        completed.output_archive.as_deref(),
        Some(
            harness
                .default_download_root
                .join("redownloaded")
                .join(format!("{article_id}.cbz"))
                .as_path()
        )
    );
    assert!(new_folder.join("001.webp").is_file());
    assert!(!new_folder.join("ComicInfo.xml").exists());
    assert!(
        old_folder.join("001.webp").is_file(),
        "an old output at another name is left untouched"
    );
    harness.close().await;
}

#[tokio::test]
async fn force_redownload_reports_an_article_that_became_active_as_a_duplicate() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_600_041u64;
    let paths = publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let first = submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    assert_eq!(
        wait_for_terminal(harness.engine(), &first.id).await.status,
        JobStatus::Completed
    );
    let gate = harness.site.hold_response(&paths[0]);
    let forced = harness
        .engine()
        .force_redownload(vec![article_id])
        .await
        .expect("first force redownload succeeds");
    assert_eq!(forced.added.len(), 1);
    let replacement_id = forced.added[0].job_id.clone();
    wait_for_condition_request(&harness, &paths[0]).await;

    let raced = harness
        .engine()
        .force_redownload(&[article_id, article_id, 9_600_999])
        .await
        .expect("a raced force redownload is a normal duplicate result");
    assert!(raced.added.is_empty());
    assert_eq!(
        raced.duplicates,
        vec![DuplicateArticle {
            article_id,
            reason: DuplicateReason::AlreadyActive,
        }],
        "active wins, one duplicate entry per Article, and unknown ids are ignored"
    );
    assert_eq!(
        raced
            .snapshot
            .jobs
            .iter()
            .filter(|job| job.article_id == article_id)
            .count(),
        2,
        "the active replacement job and the old completed job remain"
    );
    gate.release();
    let done = wait_for_terminal(harness.engine(), &replacement_id).await;
    assert_eq!(done.status, JobStatus::Completed, "{:?}", done.error);
    harness.close().await;
}

async fn wait_for_condition_request(harness: &DurableHarness, path: &str) {
    crate::support::wait_for_condition("held Slide request", || {
        crate::support::request_count(&harness.site, path) >= 2
    })
    .await;
}

#[tokio::test]
async fn replacement_replaces_outputs_at_the_same_name_in_all_three_modes() {
    let old_slides: [&[u8]; 1] = [VALID_WEBP];
    let new_slides: [&[u8]; 2] = [VALID_PNG, VALID_JPEG];
    for (index, mode) in [
        OutputMode::Folder,
        OutputMode::Cbz,
        OutputMode::FolderAndCbz,
    ]
    .into_iter()
    .enumerate()
    {
        let harness = EngineHarness::start().await;
        let root = harness.download_root();
        use_settings(&harness, "{id}", mode, true).await;
        let article_id = 9_601_000u64 + index as u64;
        let base = root.join(article_id.to_string());
        let archive = naming_archive_path(&base);
        publish_slides(&harness.site, article_id, &old_slides);
        let old_job =
            submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
        let old_job = wait_for_terminal(&harness.engine, &old_job.id).await;
        assert_eq!(old_job.status, JobStatus::Completed, "{:?}", old_job.error);
        let old_record = harness
            .engine
            .completed_history()
            .await
            .expect("read old history")
            .pop()
            .expect("old history record");
        match mode {
            OutputMode::Folder => assert_folder_contents(&base, &old_slides),
            OutputMode::Cbz => assert_archive_contents(&archive, &old_slides),
            OutputMode::FolderAndCbz => {
                assert_folder_contents(&base, &old_slides);
                assert_archive_contents(&archive, &old_slides);
            }
        }

        publish_slides(&harness.site, article_id, &new_slides);
        let forced = harness
            .engine
            .force_redownload(&[article_id])
            .await
            .expect("force replacement");
        assert_eq!(forced.added.len(), 1);
        let forced_job = forced.added[0].job_id.clone();
        let completed = wait_for_terminal(&harness.engine, &forced_job).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{mode:?}: {:?}",
            completed.error
        );
        assert!(completed.is_replacement, "{mode:?}");
        assert_eq!(
            completed.output_folder.as_deref(),
            writes_folder(mode).then_some(base.as_path()),
            "{mode:?}"
        );
        assert_eq!(
            completed.output_archive.as_deref(),
            writes_archive(mode).then_some(archive.as_path()),
            "{mode:?}"
        );
        wait_for_replacement_cleanup(&harness).await;
        match mode {
            OutputMode::Folder => assert_folder_contents(&base, &new_slides),
            OutputMode::Cbz => assert_archive_contents(&archive, &new_slides),
            OutputMode::FolderAndCbz => {
                assert_folder_contents(&base, &new_slides);
                assert_archive_contents(&archive, &new_slides);
            }
        }
        let mut expected_root: Vec<String> = match mode {
            OutputMode::Folder => vec![article_id.to_string()],
            OutputMode::Cbz => vec![format!("{article_id}.cbz")],
            OutputMode::FolderAndCbz => {
                vec![article_id.to_string(), format!("{article_id}.cbz")]
            }
        };
        expected_root.sort();
        assert_eq!(
            list_dir_sorted(&root),
            expected_root,
            "{mode:?}: exactly one set, no backup or staging"
        );
        let history = harness
            .engine
            .completed_history()
            .await
            .expect("read new history");
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].output_folder, completed.output_folder);
        assert_eq!(history[0].output_archive, completed.output_archive);
        assert_eq!(history[0].slide_count, 2);
        assert!(history[0].completed_at > old_record.completed_at);
        let snapshot = harness.engine.snapshot();
        assert_eq!(
            snapshot.jobs.len(),
            1,
            "{mode:?}: old completed job removed"
        );
        assert_eq!(snapshot.jobs[0].id, forced_job, "{mode:?}");
        assert_eq!(snapshot.jobs[0].status, JobStatus::Completed, "{mode:?}");
        let duplicate = harness
            .engine
            .submit_text(&article_url(&harness.site, article_id))
            .await
            .expect("resubmit after replacement");
        assert!(duplicate.added.is_empty(), "{mode:?}");
        assert_eq!(duplicate.already_downloaded.len(), 1, "{mode:?}");
        let already = &duplicate.already_downloaded[0];
        assert_eq!(already.output_folder, completed.output_folder, "{mode:?}");
        assert_eq!(already.output_archive, completed.output_archive, "{mode:?}");
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn replacement_only_changes_paths_the_new_output_mode_writes() {
    // 이전에는 폴더와 .cbz를 모두 만들었고, 새 작업은 폴더만 만든다.
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
    let article_id = 9_601_101u64;
    let base = root.join(article_id.to_string());
    let archive = naming_archive_path(&base);
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    assert_eq!(
        wait_for_terminal(&harness.engine, &old.id).await.status,
        JobStatus::Completed
    );

    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let completed = force_and_wait(&harness, article_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.output_folder.as_deref(), Some(base.as_path()));
    assert_eq!(completed.output_archive, None);
    wait_for_replacement_cleanup(&harness).await;
    assert_folder_contents(&base, &[VALID_PNG, VALID_JPEG]);
    assert_archive_contents(&archive, &[VALID_WEBP]);
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].output_folder.as_deref(), Some(base.as_path()));
    assert_eq!(history[0].output_archive, None);
    assert_eq!(history[0].slide_count, 2);
    assert_eq!(harness.engine.snapshot().jobs.len(), 1);
    harness.engine.shutdown().await;

    // 이전에는 폴더만 만들었고, 새 작업은 .cbz만 만든다.
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_601_102u64;
    let base = root.join(article_id.to_string());
    let archive = naming_archive_path(&base);
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let old = wait_for_terminal(&harness.engine, &old.id).await;
    assert_eq!(old.status, JobStatus::Completed);

    use_settings(&harness, "{id}", OutputMode::Cbz, true).await;
    publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let completed = force_and_wait(&harness, article_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.output_folder, None);
    assert_eq!(completed.output_archive.as_deref(), Some(archive.as_path()));
    wait_for_replacement_cleanup(&harness).await;
    assert_folder_contents(&base, &[VALID_WEBP]);
    assert_archive_contents(&archive, &[VALID_PNG]);
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].output_folder, None);
    assert_eq!(
        history[0].output_archive.as_deref(),
        Some(archive.as_path())
    );
    let snapshot = harness.engine.snapshot();
    assert!(
        snapshot.jobs.iter().any(|job| job.id == old.id),
        "the old folder was not replaced, so its completed job stays"
    );
    assert_eq!(
        snapshot
            .jobs
            .iter()
            .filter(|job| job.article_id == article_id)
            .count(),
        2
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn unsafe_old_folders_are_not_replaced_and_get_the_next_name() {
    for (case, mutate) in [
        (
            "extra file",
            (|folder: &Path| {
                std::fs::write(folder.join("keep.txt"), b"user file").expect("write extra file");
            }) as fn(&Path),
        ),
        (
            "subfolder",
            (|folder: &Path| {
                std::fs::create_dir(folder.join("user-folder")).expect("make subfolder");
            }) as fn(&Path),
        ),
        (
            "slide count mismatch",
            (|folder: &Path| {
                std::fs::write(folder.join("002.webp"), VALID_WEBP).expect("add extra Slide");
            }) as fn(&Path),
        ),
    ] {
        let harness = EngineHarness::start().await;
        let root = harness.download_root();
        use_settings(&harness, "{id}", OutputMode::Folder, true).await;
        let article_id = 9_601_200u64
            + match case {
                "extra file" => 0,
                "subfolder" => 1,
                _ => 2,
            };
        let old_folder = root.join(article_id.to_string());
        publish_slides(&harness.site, article_id, &[VALID_WEBP]);
        let old =
            submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
        assert_eq!(
            wait_for_terminal(&harness.engine, &old.id).await.status,
            JobStatus::Completed
        );
        mutate(&old_folder);
        let old_listing = list_dir_sorted(&old_folder);

        publish_slides(&harness.site, article_id, &[VALID_PNG]);
        let completed = force_and_wait(&harness, article_id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{case}: {:?}",
            completed.error
        );
        let next = root.join(format!("{article_id} (2)"));
        assert_eq!(
            completed.output_folder.as_deref(),
            Some(next.as_path()),
            "{case}: unsafe old folder must be skipped"
        );
        wait_for_replacement_cleanup(&harness).await;
        assert_eq!(list_dir_sorted(&old_folder), old_listing, "{case}");
        assert_folder_contents(&next, &[VALID_PNG]);
        assert!(
            !has_replacement_backup(&root),
            "{case}: no backup is created for a skipped replacement"
        );
        let snapshot = harness.engine.snapshot();
        assert!(
            snapshot.jobs.iter().any(|job| job.id == old.id),
            "{case}: old completed job remains"
        );
        assert_eq!(
            snapshot
                .jobs
                .iter()
                .filter(|job| job.article_id == article_id)
                .count(),
            2,
            "{case}"
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn a_linked_old_folder_is_not_replaced_or_removed() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_601_301u64;
    let linked = root.join(article_id.to_string());
    let moved = root.join("moved-old-output");
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    assert_eq!(
        wait_for_terminal(&harness.engine, &old.id).await.status,
        JobStatus::Completed
    );
    std::fs::rename(&linked, &moved).expect("move old output");
    create_directory_junction(&linked, &moved);

    publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let completed = force_and_wait(&harness, article_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let next = root.join(format!("{article_id} (2)"));
    assert_eq!(completed.output_folder.as_deref(), Some(next.as_path()));
    wait_for_replacement_cleanup(&harness).await;
    assert!(
        std::fs::symlink_metadata(&linked)
            .expect("junction still exists")
            .file_type()
            .is_symlink(),
        "the old linked path must not be moved or deleted"
    );
    assert_folder_contents(&moved, &[VALID_WEBP]);
    assert_folder_contents(&next, &[VALID_PNG]);
    assert!(!has_replacement_backup(&root));
    // TempDir 정리가 junction 내용을 따라가지 않도록 junction 자체만 먼저 푼다.
    #[cfg(windows)]
    let _ = std::fs::remove_dir(&linked);
    #[cfg(not(windows))]
    let _ = std::fs::remove_file(&linked);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn other_articles_completed_history_blocks_replacing_a_shared_path() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_601_401u64;
    let other_id = 9_601_402u64;
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    complete_article(&harness, article_id, &[VALID_WEBP]).await;
    complete_article(&harness, other_id, &[VALID_WEBP]).await;
    {
        let connection = rusqlite::Connection::open(harness.database_path())
            .expect("open database for shared history setup");
        connection
            .execute(
                "UPDATE completed_history SET output_folder = ?1 WHERE article_id = ?2",
                rusqlite::params![
                    root.join(article_id.to_string()).to_string_lossy(),
                    other_id as i64,
                ],
            )
            .expect("make other Article history share the path");
    }
    let old_folder = root.join(article_id.to_string());
    let old_listing = list_dir_sorted(&old_folder);
    publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let forced = harness
        .engine()
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    assert_eq!(forced.added.len(), 1);
    let completed = wait_for_terminal(harness.engine(), &forced.added[0].job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let next = root.join(format!("{article_id} (2)"));
    assert_eq!(completed.output_folder.as_deref(), Some(next.as_path()));
    wait_for_condition("shared history replacement cleanup", || {
        !root.join(".hentaipaw-staging").exists() && !has_replacement_backup(&root)
    })
    .await;
    assert_eq!(list_dir_sorted(&old_folder), old_listing);
    assert_folder_contents(&next, &[VALID_PNG]);
    harness.close().await;
}

#[tokio::test]
async fn both_output_mode_falls_back_to_both_new_names_when_either_side_is_unsafe() {
    for (case, article_id) in [
        ("folder has extra file", 9_601_501u64),
        ("archive is a directory", 9_601_502u64),
    ] {
        let harness = EngineHarness::start().await;
        let root = harness.download_root();
        use_settings(&harness, "{id}", OutputMode::FolderAndCbz, true).await;
        let base = root.join(article_id.to_string());
        let archive = naming_archive_path(&base);
        publish_slides(&harness.site, article_id, &[VALID_WEBP]);
        let old =
            submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
        assert_eq!(
            wait_for_terminal(&harness.engine, &old.id).await.status,
            JobStatus::Completed
        );
        if case == "folder has extra file" {
            std::fs::write(base.join("keep.txt"), b"user file").expect("write extra file");
        } else {
            std::fs::remove_file(&archive).expect("remove old archive");
            std::fs::create_dir(&archive).expect("replace archive with directory");
            std::fs::write(archive.join("keep.txt"), b"user directory").expect("write sentinel");
        }
        let old_listing = list_dir_sorted(&base);
        let old_archive_was_file = archive.is_file();
        let old_archive_bytes =
            old_archive_was_file.then(|| std::fs::read(&archive).expect("read old archive"));

        publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
        let completed = force_and_wait(&harness, article_id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{case}: {:?}",
            completed.error
        );
        let next = root.join(format!("{article_id} (2)"));
        let next_archive = naming_archive_path(&next);
        assert_eq!(
            completed.output_folder.as_deref(),
            Some(next.as_path()),
            "{case}"
        );
        assert_eq!(
            completed.output_archive.as_deref(),
            Some(next_archive.as_path()),
            "{case}"
        );
        wait_for_replacement_cleanup(&harness).await;
        assert_eq!(list_dir_sorted(&base), old_listing, "{case}");
        if let Some(bytes) = old_archive_bytes {
            assert_eq!(std::fs::read(&archive).expect("read old archive"), bytes);
        } else {
            assert_eq!(
                std::fs::read(archive.join("keep.txt")).expect("read archive directory sentinel"),
                b"user directory"
            );
        }
        assert_folder_contents(&next, &[VALID_PNG, VALID_JPEG]);
        assert_archive_contents(&next_archive, &[VALID_PNG, VALID_JPEG]);
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn a_paused_replacement_keeps_old_outputs_and_stays_a_replacement_after_restart() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_602_001u64;
    let old_folder = root.join(article_id.to_string());
    complete_article(&harness, article_id, &[VALID_WEBP]).await;
    let old_listing = list_dir_sorted(&old_folder);
    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let forced = harness
        .engine()
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    let job_id = forced.added[0].job_id.clone();
    wait_for_job(harness.engine(), &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    assert_eq!(list_dir_sorted(&old_folder), old_listing);
    assert!(!has_replacement_backup(&root));
    let paused = harness
        .engine()
        .pause_job(&job_id)
        .await
        .expect("pause replacement before publishing");
    let paused_job = paused
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .expect("paused job");
    assert_eq!(paused_job.status, JobStatus::Paused);
    assert!(paused_job.is_replacement);
    gate.release();
    assert_eq!(list_dir_sorted(&old_folder), old_listing);
    assert!(!has_replacement_backup(&root));
    harness.close().await;
    harness.open().await;
    let restored = harness
        .engine()
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == job_id)
        .expect("paused job after restart");
    assert_eq!(restored.status, JobStatus::Paused);
    assert!(restored.is_replacement);
    assert_eq!(list_dir_sorted(&old_folder), old_listing);
    assert!(!has_replacement_backup(&root));
    harness
        .engine()
        .resume_job(&job_id)
        .await
        .expect("resume replacement");
    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert!(completed.is_replacement);
    wait_for_condition("paused replacement cleanup", || {
        !has_replacement_backup(&root) && !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("history")
            .len(),
        1
    );
    harness.close().await;
}

#[tokio::test]
async fn cancelling_a_replacement_before_publishing_keeps_old_outputs_and_cleans_staging() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_602_101u64;
    let old_folder = root.join(article_id.to_string());
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    assert_eq!(
        wait_for_terminal(&harness.engine, &old.id).await.status,
        JobStatus::Completed
    );
    let old_listing = list_dir_sorted(&old_folder);
    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let forced = harness
        .engine
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    let job_id = forced.added[0].job_id.clone();
    wait_for_job(&harness.engine, &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    assert!(staging.join("001.webp").is_file());
    let cancelled = harness
        .engine
        .cancel_job(&job_id)
        .await
        .expect("cancel replacement before publishing");
    let cancelled_job = cancelled
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .expect("cancelled job");
    assert_eq!(cancelled_job.status, JobStatus::Cancelled);
    assert!(cancelled_job.is_replacement);
    gate.release();
    wait_for_condition("cancelled replacement staging cleanup", || {
        !staging.exists() && !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(list_dir_sorted(&old_folder), old_listing);
    assert!(!has_replacement_backup(&root));
    let history = harness.engine.completed_history().await.expect("history");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].output_folder.as_deref(),
        Some(old_folder.as_path())
    );
    let snapshot = harness.engine.snapshot();
    assert_eq!(snapshot.jobs.len(), 2);
    assert!(snapshot.jobs.iter().any(|job| job.id == old.id));
    harness.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_and_cancel_after_replacement_starts_finish_instead_of_stopping() {
    for (command, offset) in [("pause", 0u64), ("cancel", 1u64)] {
        let harness = EngineHarness::start().await;
        let root = harness.download_root();
        use_settings(&harness, "{id}", OutputMode::Folder, true).await;
        let article_id = 9_602_151u64 + offset;
        let old_folder = root.join(article_id.to_string());
        publish_slides(&harness.site, article_id, &[VALID_WEBP]);
        let old =
            submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
        assert_eq!(
            wait_for_terminal(&harness.engine, &old.id).await.status,
            JobStatus::Completed
        );
        let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
        let gate = harness.site.hold_response(&new_paths[1]);
        let forced = harness
            .engine
            .force_redownload(&[article_id])
            .await
            .expect("force redownload");
        let job_id = forced.added[0].job_id.clone();
        wait_for_job(&harness.engine, &job_id, |job| {
            job.status == JobStatus::Downloading && job.progress.completed == 1
        })
        .await;
        let staging = staging_folder(&harness.database_path(), &job_id);
        let handle = open_handle_blocking_rename(&staging.join("001.webp"));
        gate.release();
        let backup = backup_folder(&root, &job_id);
        wait_for_condition("replacement started and old folder backed up", || {
            backup.join("001.webp").is_file() && !old_folder.exists()
        })
        .await;

        let engine = harness.engine.clone();
        let control_job_id = job_id.clone();
        let (signal_tx, signal_rx) = tokio::sync::oneshot::channel();
        let control = tokio::spawn(async move {
            let _ = signal_tx.send(());
            match command {
                "pause" => engine.pause_job(&control_job_id).await,
                _ => engine.cancel_job(&control_job_id).await,
            }
        });
        signal_rx.await.expect("control task started");
        tokio::task::yield_now().await;
        drop(handle);
        let snapshot = control
            .await
            .expect("control task joins")
            .expect("control command succeeds");
        let job = snapshot
            .jobs
            .iter()
            .find(|job| job.id == job_id)
            .expect("replacement job in control snapshot");
        assert_eq!(
            job.status,
            JobStatus::Completed,
            "{command}: a replacement that has started must complete, not stop"
        );
        assert!(job.is_replacement);
        wait_for_replacement_cleanup(&harness).await;
        assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
        assert_eq!(harness.engine.snapshot().jobs.len(), 1);
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn replacement_flag_survives_retry_restart_and_start_over() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_602_201u64;
    let old_folder = root.join(article_id.to_string());
    complete_article(&harness, article_id, &[VALID_WEBP]).await;
    let old_listing = list_dir_sorted(&old_folder);
    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    harness
        .site
        .serve(&new_paths[1], crate::support::TestResponse::status(500));
    let forced = harness
        .engine()
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    let job_id = forced.added[0].job_id.clone();
    let failed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert!(failed.is_replacement);
    assert_eq!(list_dir_sorted(&old_folder), old_listing);
    assert!(!has_replacement_backup(&root));
    harness.close().await;
    harness.open().await;
    let restored = harness
        .engine()
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == job_id)
        .expect("failed replacement after restart");
    assert_eq!(restored.status, JobStatus::Failed);
    assert!(restored.is_replacement);
    assert_eq!(list_dir_sorted(&old_folder), old_listing);
    harness.site.serve(
        &new_paths[1],
        crate::support::TestResponse::bytes(VALID_JPEG.to_vec()),
    );
    harness
        .engine()
        .retry_job(&job_id)
        .await
        .expect("retry replacement");
    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert!(completed.is_replacement);
    wait_for_condition("retried replacement cleanup", || {
        !has_replacement_backup(&root) && !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    harness.close().await;

    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_602_202u64;
    let old_folder = root.join(article_id.to_string());
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    assert_eq!(
        wait_for_terminal(&harness.engine, &old.id).await.status,
        JobStatus::Completed
    );
    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    harness
        .site
        .serve(&new_paths[1], crate::support::TestResponse::status(500));
    let forced = harness
        .engine
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    let job_id = forced.added[0].job_id.clone();
    let failed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert!(failed.is_replacement);
    harness.site.serve(
        &new_paths[1],
        crate::support::TestResponse::bytes(VALID_JPEG.to_vec()),
    );
    harness
        .engine
        .start_over_job(&job_id)
        .await
        .expect("start over replacement");
    let completed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert!(completed.is_replacement);
    wait_for_replacement_cleanup(&harness).await;
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    assert_eq!(
        request_count(&harness.site, &new_paths[0]),
        3,
        "the initial download, failed replacement, and start-over each fetched Slide 1"
    );
    assert_eq!(harness.engine.snapshot().jobs.len(), 1);
    harness.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_old_output_move_keeps_the_old_folder_and_reports_replacement_failed() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_602_301u64;
    let old_folder = root.join(article_id.to_string());
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    assert_eq!(
        wait_for_terminal(&harness.engine, &old.id).await.status,
        JobStatus::Completed
    );
    let old_listing = list_dir_sorted(&old_folder);
    publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let handle = open_handle_blocking_rename(&old_folder.join("001.webp"));
    let forced = harness
        .engine
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    let job_id = forced.added[0].job_id.clone();
    let failed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("replacement failure detail");
    assert_eq!(error.code, ErrorCode::ReplacementFailed, "{error:?}");
    assert!(error.path.is_some(), "{error:?}");
    assert_eq!(list_dir_sorted(&old_folder), old_listing);
    assert!(!has_replacement_backup(&root));
    assert_eq!(harness.engine.snapshot().jobs.len(), 2);
    assert_eq!(
        harness.engine.completed_history().await.expect("history")[0]
            .output_folder
            .as_deref(),
        Some(old_folder.as_path())
    );
    drop(handle);
    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine
        .retry_job(&job_id)
        .await
        .expect("retry after old output move failure");
    let completed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "the retry reuses the verified staging without downloading again"
    );
    wait_for_replacement_cleanup(&harness).await;
    assert_folder_contents(&old_folder, &[VALID_PNG]);
    assert_eq!(harness.engine.snapshot().jobs.len(), 1);
    harness.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_new_folder_publish_restores_old_outputs_and_retry_reuses_staging() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_602_401u64;
    let old_folder = root.join(article_id.to_string());
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    assert_eq!(
        wait_for_terminal(&harness.engine, &old.id).await.status,
        JobStatus::Completed
    );
    let old_listing = list_dir_sorted(&old_folder);
    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let forced = harness
        .engine
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    let job_id = forced.added[0].job_id.clone();
    wait_for_job(&harness.engine, &job_id, |job| {
        job.status == JobStatus::Downloading && job.progress.completed == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &job_id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let failed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("replacement failure detail");
    assert_eq!(error.code, ErrorCode::ReplacementFailed, "{error:?}");
    assert_eq!(
        list_dir_sorted(&old_folder),
        old_listing,
        "the old folder is restored after the new folder could not be placed"
    );
    assert!(!has_replacement_backup(&root));
    assert!(staging.join("001.webp").is_file());
    assert!(staging.join("002.webp").is_file());
    assert_eq!(harness.engine.snapshot().jobs.len(), 2);
    drop(handle);
    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine
        .retry_job(&job_id)
        .await
        .expect("retry after new folder publish failure");
    let completed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "the retry reuses the verified staging without downloading again"
    );
    wait_for_replacement_cleanup(&harness).await;
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    assert_eq!(harness.engine.snapshot().jobs.len(), 1);
    harness.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_locked_backup_reports_its_location_and_is_restored_on_next_start() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_602_501u64;
    let old_folder = root.join(article_id.to_string());
    complete_article(&harness, article_id, &[VALID_WEBP]).await;
    let old_listing = list_dir_sorted(&old_folder);
    let new_paths = publish_slides(&harness.site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = harness.site.hold_response(&new_paths[1]);
    let forced = harness
        .engine()
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    let job_id = forced.added[0].job_id.clone();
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
    let error = failed.error.expect("replacement failure detail");
    assert_eq!(
        error.code,
        ErrorCode::ReplacementBackupRemaining,
        "{error:?}"
    );
    assert_eq!(
        error.path.as_deref(),
        Some(backup.to_string_lossy().as_ref()),
        "the failure names the remaining backup"
    );
    assert!(backup.join("001.webp").is_file());
    assert_eq!(
        list_dir_sorted(&backup),
        vec!["001.webp", "ComicInfo.xml", "info.json"],
        "the backup is intact"
    );
    assert!(staging.join("001.webp").is_file());
    let retry_error = harness
        .engine()
        .retry_job(&job_id)
        .await
        .expect_err("retry cannot start while the backup is locked");
    assert_eq!(retry_error.code, ErrorCode::ReplacementBackupRemaining);
    drop(staging_handle);
    drop(backup_handle);
    harness.close().await;
    harness.open().await;
    assert!(
        !backup.exists(),
        "next start restores the old folder from the backup"
    );
    assert_eq!(list_dir_sorted(&old_folder), old_listing);
    let restored = harness
        .engine()
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == job_id)
        .expect("failed replacement after next start");
    assert_eq!(restored.status, JobStatus::Failed);
    assert!(restored.is_replacement);
    let restored_error = restored.error.expect("restored failure detail");
    assert_eq!(
        restored_error.code,
        ErrorCode::ReplacementFailed,
        "{restored_error:?}"
    );

    let requests_before_retry = harness.site.request_paths().len();
    harness
        .engine()
        .retry_job(&job_id)
        .await
        .expect("retry after startup restored the old folder");
    let completed = wait_for_terminal(harness.engine(), &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_retry,
        "the retry reuses the new verified staging without downloading again"
    );
    wait_for_condition("locked backup replacement cleanup", || {
        !has_replacement_backup(&root) && !root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    assert_eq!(harness.engine().snapshot().jobs.len(), 1);
    harness.close().await;
}

#[tokio::test]
async fn a_history_commit_failure_rolls_back_the_replacement_before_reporting_failed() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_602_601u64;
    let old_folder = root.join(article_id.to_string());
    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let old = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    assert_eq!(
        wait_for_terminal(&harness.engine, &old.id).await.status,
        JobStatus::Completed
    );
    let old_listing = list_dir_sorted(&old_folder);
    {
        let connection = rusqlite::Connection::open(harness.database_path())
            .expect("open database for failing history trigger");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_history_insert BEFORE INSERT ON completed_history
                 BEGIN SELECT RAISE(ABORT, 'history insert blocked'); END;",
            )
            .expect("install failing history trigger");
    }
    publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let forced = harness
        .engine
        .force_redownload(&[article_id])
        .await
        .expect("force redownload");
    let job_id = forced.added[0].job_id.clone();
    let failed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("replacement failure detail");
    assert_eq!(error.code, ErrorCode::ReplacementFailed, "{error:?}");
    assert_eq!(
        list_dir_sorted(&old_folder),
        old_listing,
        "the failed completion record must not leave the new output in place"
    );
    assert!(!has_replacement_backup(&root));
    assert!(!root.join(".hentaipaw-staging").exists());
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read history");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].output_folder.as_deref(),
        Some(old_folder.as_path()),
        "the old Completed History record remains until replacement commits"
    );
    let snapshot = harness.engine.snapshot();
    assert_eq!(snapshot.jobs.len(), 2);
    assert!(snapshot.jobs.iter().any(|job| job.id == old.id));
    assert!(snapshot
        .jobs
        .iter()
        .any(|job| job.id == job_id && job.is_replacement));

    {
        let connection = rusqlite::Connection::open(harness.database_path())
            .expect("open database to remove trigger");
        connection
            .execute_batch("DROP TRIGGER refuse_history_insert;")
            .expect("drop failing history trigger");
    }
    harness
        .engine
        .retry_job(&job_id)
        .await
        .expect("retry replacement after history commit succeeds again");
    let completed = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert!(completed.is_replacement);
    wait_for_replacement_cleanup(&harness).await;
    assert_folder_contents(&old_folder, &[VALID_PNG]);
    assert_eq!(harness.engine.snapshot().jobs.len(), 1);
    harness.engine.shutdown().await;
}

/// 이전 버전(`fb6e975`)의 예산으로 받아 둔 긴 제목 결과물은 새 이름 계산과
/// 똑같은 이름이어야 교체된다. 백업 이름 예산 때문에 이름이 줄어들면 이전
/// 결과물을 찾지 못하고 새 이름 옆에 사본이 쌓인다.
#[tokio::test]
async fn a_legacy_long_title_output_is_replaced_at_the_name_the_previous_version_recorded() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{title}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_603_101u64;
    let title = "가".repeat(300);
    let old = complete_titled_article(&harness, article_id, &title, &[VALID_WEBP]).await;
    let old_folder = old.output_folder.clone().expect("old output folder");
    // fb6e975 예산: 루트 + 구분자 + 이름 + 구분자 + 가장 긴 파일 이름(21) <= 240.
    let root_units = root.to_string_lossy().encode_utf16().count();
    let legacy_leaf_units = 240 - root_units - 2 - "0000000000.xxxxxxxxxx".len();
    assert!(legacy_leaf_units < 255, "{legacy_leaf_units}");
    let legacy_folder = root.join("가".repeat(legacy_leaf_units));
    if old_folder != legacy_folder {
        std::fs::rename(&old_folder, &legacy_folder).expect("move old output to the legacy name");
    }
    {
        let connection =
            rusqlite::Connection::open(harness.database_path()).expect("open database");
        connection
            .execute(
                "UPDATE completed_history SET output_folder = ?1 WHERE article_id = ?2",
                rusqlite::params![legacy_folder.to_string_lossy(), article_id as i64],
            )
            .expect("record the legacy Completed History path");
        connection
            .execute(
                "UPDATE jobs SET output_folder = ?1 WHERE id = ?2",
                rusqlite::params![legacy_folder.to_string_lossy(), old.id],
            )
            .expect("record the legacy completed job path");
    }
    harness.close().await;
    harness.open().await;
    assert_eq!(
        harness
            .engine()
            .snapshot()
            .jobs
            .into_iter()
            .find(|job| job.id == old.id)
            .expect("legacy job after restart")
            .output_folder
            .as_deref(),
        Some(legacy_folder.as_path())
    );

    publish_titled_slides(&harness.site, article_id, &title, &[VALID_PNG, VALID_JPEG]);
    let forced = harness
        .engine()
        .force_redownload(&[article_id])
        .await
        .expect("force redownload the legacy long-title output");
    let completed = wait_for_terminal(harness.engine(), &forced.added[0].job_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(legacy_folder.as_path()),
        "a legacy long-title output must be replaced at the fb6e975 name, not copied beside it"
    );
    if old_folder != legacy_folder {
        assert!(!old_folder.exists(), "no shortened copy must remain");
    }
    let legacy_name = legacy_folder
        .file_name()
        .expect("legacy folder name")
        .to_string_lossy()
        .into_owned();
    wait_for_condition("legacy replacement cleanup", || {
        let row = replacement_job_row(&harness.database_path(), &forced.added[0].job_id);
        row.4.is_none()
            && row.5.is_none()
            && !root.join(".hentaipaw-staging").exists()
            && list_dir_sorted(&root) == vec![legacy_name.clone()]
    })
    .await;
    assert_folder_contents(&legacy_folder, &[VALID_PNG, VALID_JPEG]);
    let snapshot = harness.engine().snapshot();
    assert_eq!(snapshot.jobs.len(), 1, "the superseded job is removed");
    assert_eq!(snapshot.jobs[0].id, forced.added[0].job_id);
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].output_folder.as_deref(),
        Some(legacy_folder.as_path())
    );
    harness.close().await;
}

/// 번호가 붙은 이름으로 기록된 이전 결과물도 새 설정의 기본 이름과 번호만
/// 다르면 그 자리에서 교체한다. 기본 이름에 있는 다른 결과물은 그대로 둔다.
#[tokio::test]
async fn a_numbered_recorded_output_is_replaced_in_place_without_creating_another_copy() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    use_settings(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_603_201u64;
    let base = root.join(article_id.to_string());
    let numbered = root.join(format!("{article_id} (2)"));

    publish_slides(&harness.site, article_id, &[VALID_WEBP]);
    let first = submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let first = wait_for_terminal(&harness.engine, &first.id).await;
    assert_eq!(first.status, JobStatus::Completed, "{:?}", first.error);
    assert_eq!(first.output_folder.as_deref(), Some(base.as_path()));

    // 기본 이름 폴더에 사용자 파일을 넣어 교체 불가로 만들면 첫 다시 받기는
    // `이름 (2)`에 저장되고 완료 기록도 그 이름을 가리킨다.
    std::fs::write(base.join("keep.txt"), b"user file").expect("make the base output unsafe");
    publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let second = force_and_wait(&harness, article_id).await;
    assert_eq!(second.status, JobStatus::Completed, "{:?}", second.error);
    assert_eq!(
        second.output_folder.as_deref(),
        Some(numbered.as_path()),
        "the unsafe base name is skipped for the first replacement"
    );
    assert!(base.join("keep.txt").is_file());

    // 이제 기본 이름에는 이전 완료 결과물이, 완료 기록에는 `이름 (2)`가 있다.
    std::fs::remove_file(base.join("keep.txt")).expect("restore the base output");
    let base_listing = list_dir_sorted(&base);
    let new_slides: [&[u8]; 2] = [VALID_JPEG, VALID_PNG];
    publish_slides(&harness.site, article_id, &new_slides);
    let third = force_and_wait(&harness, article_id).await;
    assert_eq!(third.status, JobStatus::Completed, "{:?}", third.error);
    assert_eq!(
        third.output_folder.as_deref(),
        Some(numbered.as_path()),
        "the numbered name recorded for this Article must be replaced in place"
    );
    let mut expected_root = vec![
        base.file_name().unwrap().to_string_lossy().into_owned(),
        numbered.file_name().unwrap().to_string_lossy().into_owned(),
    ];
    expected_root.sort();
    wait_for_condition("numbered replacement cleanup", || {
        let row = replacement_job_row(&harness.database_path(), &third.id);
        row.4.is_none()
            && row.5.is_none()
            && !root.join(".hentaipaw-staging").exists()
            && list_dir_sorted(&root) == expected_root
    })
    .await;
    assert_eq!(
        list_dir_sorted(&root),
        expected_root,
        "no ` (3)` copy may be created"
    );
    assert_eq!(
        list_dir_sorted(&base),
        base_listing,
        "the other result at the base name must stay untouched"
    );
    assert_folder_contents(&numbered, &new_slides);

    let snapshot = harness.engine.snapshot();
    assert_eq!(snapshot.jobs.len(), 2);
    assert!(snapshot.jobs.iter().any(|job| job.id == first.id));
    assert!(snapshot.jobs.iter().any(|job| job.id == third.id));
    assert!(!snapshot.jobs.iter().any(|job| job.id == second.id));
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].output_folder.as_deref(),
        Some(numbered.as_path())
    );
    assert_eq!(history[0].slide_count, 2);
    harness.engine.shutdown().await;
}

/// 스키마 6에서 올라오면 설정·작업·진행률·완료 기록을 잃지 않고, 새 교체
/// 필드는 일반 작업에 기본값(false, null)으로 붙는다.
#[tokio::test]
async fn opening_a_schema_six_database_adds_replacement_fields_without_losing_data() {
    const SCHEMA_V6: &str = r#"
CREATE TABLE jobs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    article_id INTEGER NOT NULL,
    source_url TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'resolving', 'downloading', 'paused', 'completed', 'failed', 'cancelled')),
    progress_completed INTEGER NOT NULL DEFAULT 0 CHECK (progress_completed >= 0),
    progress_total INTEGER CHECK (progress_total IS NULL OR progress_total >= 0),
    metadata_json TEXT,
    output_folder TEXT,
    error_json TEXT,
    download_root TEXT NOT NULL,
    staging_folder TEXT,
    final_folder TEXT,
    metadata_sidecars INTEGER NOT NULL DEFAULT 1 CHECK (metadata_sidecars IN (0, 1)),
    output_template TEXT NOT NULL DEFAULT '{id}',
    output_mode TEXT NOT NULL DEFAULT 'folder'
        CHECK (output_mode IN ('folder', 'cbz', 'folderAndCbz')),
    output_archive TEXT
);
CREATE INDEX jobs_article_id ON jobs (article_id);
CREATE TABLE job_slides (
    job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    slide_index INTEGER NOT NULL CHECK (slide_index >= 1),
    url TEXT NOT NULL,
    filename TEXT NOT NULL,
    byte_count INTEGER CHECK (byte_count IS NULL OR byte_count >= 0),
    crc32 INTEGER CHECK (crc32 IS NULL OR (crc32 >= 0 AND crc32 <= 4294967295)),
    PRIMARY KEY (job_id, slide_index)
);
CREATE TABLE settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    download_root TEXT NOT NULL,
    metadata_sidecars INTEGER NOT NULL DEFAULT 1 CHECK (metadata_sidecars IN (0, 1)),
    output_template TEXT NOT NULL DEFAULT '[{artist}] {title} ({id})',
    output_mode TEXT NOT NULL DEFAULT 'folder'
        CHECK (output_mode IN ('folder', 'cbz', 'folderAndCbz'))
);
CREATE TABLE completed_history (
    article_id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    source_url TEXT NOT NULL,
    output_folder TEXT,
    output_archive TEXT,
    slide_count INTEGER NOT NULL CHECK (slide_count >= 0),
    completed_at TEXT NOT NULL
);
PRAGMA user_version = 6;
"#;
    let mut harness = DurableHarness::start_pristine().await;
    let root = harness.default_download_root.clone();
    let old_archive = root.join("12345.cbz");
    std::fs::create_dir_all(&root).expect("create download root");
    std::fs::write(&old_archive, b"old archive bytes").expect("write old archive");
    {
        std::fs::create_dir_all(&harness.data_root).expect("create data root");
        let connection =
            rusqlite::Connection::open(harness.database_path()).expect("create schema 6 database");
        connection
            .execute_batch(SCHEMA_V6)
            .expect("apply schema 6 SQL");
        connection
            .execute(
                "INSERT INTO settings
                     (id, download_root, metadata_sidecars, output_template, output_mode)
                 VALUES (1, ?1, 0, '{id}', 'cbz')",
                [root.to_string_lossy().into_owned()],
            )
            .expect("insert schema 6 settings");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, error_json,
                                    download_root, staging_folder, final_folder, metadata_sidecars,
                                    output_template, output_mode, output_archive)
                 VALUES ('job-1', 12345, 'https://hentaipaw.com/articles/12345', 'completed',
                         2, 2, NULL, NULL, NULL, ?1, NULL, NULL, 0, '{id}', 'cbz', ?2)",
                rusqlite::params![
                    root.to_string_lossy().into_owned(),
                    old_archive.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert completed schema 6 job");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, error_json,
                                    download_root, staging_folder, final_folder, metadata_sidecars,
                                    output_template, output_mode, output_archive)
                 VALUES ('job-2', 12346, 'https://hentaipaw.com/articles/12346', 'failed',
                         1, 2, NULL, NULL, '{\"code\":\"network_error\",\"message\":\"old failure\"}',
                         ?1, NULL, NULL, 0, '{id}', 'cbz', NULL)",
                [root.to_string_lossy().into_owned()],
            )
            .expect("insert failed schema 6 job");
        connection
            .execute(
                "INSERT INTO completed_history
                     (article_id, title, source_url, output_folder, output_archive,
                      slide_count, completed_at)
                 VALUES (12345, 'Old Archive', 'https://hentaipaw.com/articles/12345',
                         NULL, ?1, 2, '2026-01-02T03:04:05Z')",
                [old_archive.to_string_lossy().into_owned()],
            )
            .expect("insert schema 6 history");
    }

    harness.open().await;
    let settings = harness.engine().settings();
    assert_eq!(settings.download_root, root);
    assert!(!settings.metadata_sidecars);
    assert_eq!(settings.output_template, "{id}");
    assert_eq!(settings.output_mode, OutputMode::Cbz);
    let snapshot = harness.engine().snapshot();
    assert_eq!(snapshot.jobs.len(), 2);
    let completed = &snapshot.jobs[0];
    assert_eq!(completed.id, "job-1");
    assert_eq!(completed.status, JobStatus::Completed);
    assert_eq!(completed.progress.completed, 2);
    assert_eq!(completed.progress.total, Some(2));
    assert_eq!(
        completed.output_archive.as_deref(),
        Some(old_archive.as_path())
    );
    assert_eq!(completed.output_folder, None);
    assert!(!completed.is_replacement);
    let failed = &snapshot.jobs[1];
    assert_eq!(failed.id, "job-2");
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(failed.progress.completed, 1);
    assert_eq!(failed.progress.total, Some(2));
    assert!(!failed.is_replacement);
    assert_eq!(
        failed.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NetworkError)
    );
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read migrated history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].article_id, 12345);
    assert_eq!(history[0].title, "Old Archive");
    assert_eq!(history[0].output_folder, None);
    assert_eq!(
        history[0].output_archive.as_deref(),
        Some(old_archive.as_path())
    );
    assert_eq!(history[0].slide_count, 2);
    assert_eq!(
        std::fs::read(&old_archive).expect("read old archive"),
        b"old archive bytes"
    );
    harness.close().await;
    let connection =
        rusqlite::Connection::open(harness.database_path()).expect("open migrated database");
    let version: i64 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .expect("read schema version");
    assert_eq!(version, i64::from(hentaipaw_engine::CURRENT_SCHEMA_VERSION));
    let mut statement = connection
        .prepare("PRAGMA table_info(jobs)")
        .expect("read jobs columns");
    let columns = statement
        .query_map([], |row| row.get::<_, String>(1))
        .expect("map jobs columns")
        .map(|row| row.expect("jobs column"))
        .collect::<Vec<_>>();
    for expected in [
        "is_replacement",
        "replacement_backup_folder",
        "replacement_backup_archive",
    ] {
        assert!(
            columns.iter().any(|column| column == expected),
            "{columns:?}"
        );
    }
    for row in connection
        .prepare("SELECT is_replacement, replacement_backup_folder, replacement_backup_archive FROM jobs")
        .expect("query new columns")
        .query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .expect("map new columns")
    {
        assert_eq!(row.expect("new column row"), (0, None, None));
    }
}

#[tokio::test]
async fn startup_recovery_only_deletes_backup_paths_recorded_for_the_job() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let root = harness.default_download_root.clone();
    let article_id = 9_602_701u64;
    complete_article(&harness, article_id, &[VALID_WEBP]).await;
    wait_for_condition("initial completion staging cleanup", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    let lookalike_folder = backup_folder(&root, "unrecorded-job");
    let lookalike_archive = backup_archive(&root, "unrecorded-job");
    std::fs::create_dir_all(&lookalike_folder).expect("create unrecorded backup-like folder");
    std::fs::write(lookalike_folder.join("keep.txt"), b"not an app backup")
        .expect("write unrecorded folder file");
    std::fs::write(&lookalike_archive, b"not an app backup archive")
        .expect("write unrecorded archive file");
    harness.close().await;
    harness.open().await;
    assert_eq!(
        std::fs::read(lookalike_folder.join("keep.txt")).expect("read unrecorded folder file"),
        b"not an app backup"
    );
    assert_eq!(
        std::fs::read(&lookalike_archive).expect("read unrecorded archive file"),
        b"not an app backup archive"
    );
    assert_eq!(harness.engine().snapshot().jobs.len(), 1);
    harness.close().await;
}
