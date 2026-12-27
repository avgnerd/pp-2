use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::json;

use crate::support::{
    list_dir_sorted, slide_facts, staging_folder, stored_paths, submit_one_article,
    wait_for_terminal, DurableHarness, TestArticle, TestResponse, VALID_WEBP,
};
use hentaipaw_engine::{ClearanceOutcome, ErrorCode, JobStatus, Settings};

fn temp_root(harness: &DurableHarness) -> PathBuf {
    harness
        .data_root
        .parent()
        .expect("data root lives under the test temp directory")
        .to_path_buf()
}

fn settings_for(path: &Path) -> Settings {
    Settings {
        download_root: path.to_path_buf(),
        metadata_sidecars: true,
        output_template: "{id}".to_string(),
    }
}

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

fn unused_drive_path() -> PathBuf {
    let letter = (b'A'..=b'Z')
        .rev()
        .map(char::from)
        .find(|letter| !Path::new(&format!("{letter}:\\")).exists())
        .expect("a drive letter is unused on this machine");
    PathBuf::from(format!(
        "{letter}:\\hentaipaw-missing-root-{}\\downloads",
        std::process::id()
    ))
}

#[cfg(windows)]
struct DenyWriteAcl {
    path: PathBuf,
}

#[cfg(windows)]
impl DenyWriteAcl {
    fn apply(path: &Path) -> Self {
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg("*S-1-1-0:(OI)(CI)(W)")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run icacls to deny write access");
        assert!(status.success(), "icacls failed to deny write access");
        Self {
            path: path.to_path_buf(),
        }
    }
}

#[cfg(windows)]
impl Drop for DenyWriteAcl {
    fn drop(&mut self) {
        let _ = std::process::Command::new("icacls")
            .arg(&self.path)
            .arg("/remove:d")
            .arg("*S-1-1-0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// 파일은 만들 수 있지만 하위 폴더는 만들 수 없도록 ACL을 조정한 폴더.
///
/// 기존 파일 probe만 하던 검증이 실제 다운로드에 필요한 Article 하위 폴더
/// 생성을 확인하는지 시험한다. Drop에서 거부 ACE를 제거한다.
#[cfg(windows)]
struct DenyCreateSubdirectoryAcl {
    path: PathBuf,
}

#[cfg(windows)]
impl DenyCreateSubdirectoryAcl {
    fn apply(path: &Path) -> Self {
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg("*S-1-1-0:(AD)")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run icacls to deny subdirectory creation");
        assert!(
            status.success(),
            "icacls failed to deny subdirectory creation"
        );
        Self {
            path: path.to_path_buf(),
        }
    }
}

#[cfg(windows)]
impl Drop for DenyCreateSubdirectoryAcl {
    fn drop(&mut self) {
        let _ = std::process::Command::new("icacls")
            .arg(&self.path)
            .arg("/remove:d")
            .arg("*S-1-1-0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// 하위 폴더는 만들 수 있지만 그 안에 파일은 만들 수 없도록 ACL을 조정한 폴더.
///
/// probe가 하위 폴더를 만든 뒤 파일 생성에 실패했을 때 빈 하위 폴더까지
/// 지우는지 시험한다. Drop에서 거부 ACE를 제거한다.
#[cfg(windows)]
struct DenyInheritedFileCreationAcl {
    path: PathBuf,
}

#[cfg(windows)]
impl DenyInheritedFileCreationAcl {
    fn apply(path: &Path) -> Self {
        let status = std::process::Command::new("icacls")
            .arg(path)
            .arg("/deny")
            .arg("*S-1-1-0:(OI)(CI)(WD)")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run icacls to deny inherited file creation");
        assert!(
            status.success(),
            "icacls failed to deny inherited file creation"
        );
        Self {
            path: path.to_path_buf(),
        }
    }
}

#[cfg(windows)]
impl Drop for DenyInheritedFileCreationAcl {
    fn drop(&mut self) {
        let _ = std::process::Command::new("icacls")
            .arg(&self.path)
            .arg("/remove:d")
            .arg("*S-1-1-0")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

async fn wait_for_site_request(harness: &DurableHarness, path: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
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

async fn wait_for_downloading_progress(
    engine: &hentaipaw_engine::DownloaderEngine,
    job_id: &str,
    completed: u32,
    total: u32,
) -> hentaipaw_engine::DownloadJob {
    let mut receiver = engine.subscribe();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let snapshot = receiver.borrow_and_update().clone();
        if let Some(job) = snapshot.jobs.iter().find(|job| job.id == job_id) {
            if job.status == JobStatus::Downloading
                && job.progress
                    == (hentaipaw_engine::JobProgress {
                        completed,
                        total: Some(total),
                    })
            {
                return job.clone();
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for Download Job {job_id} to reach progress {completed}/{total}"
        );
        tokio::time::timeout(remaining, receiver.changed())
            .await
            .expect("timed out waiting for a snapshot")
            .expect("snapshot channel closed");
    }
}

#[tokio::test]
async fn settings_default_to_the_configured_download_root() {
    let mut harness = DurableHarness::start_pristine(ClearanceOutcome::Unavailable).await;
    harness.open().await;

    let settings = harness.engine().settings();
    assert_eq!(settings.download_root, harness.default_download_root);
    assert_eq!(
        serde_json::to_value(&settings).expect("serialize Settings"),
        json!({
            "downloadRoot": harness.default_download_root.to_string_lossy(),
            "metadataSidecars": true,
            "outputTemplate": "[{artist}] {title} ({id})",
        }),
        "Settings must be camelCase JSON with downloadRoot, metadataSidecars and outputTemplate"
    );
    let parsed: Settings = serde_json::from_value(json!({
        "downloadRoot": r"C:\chosen\folder",
        "metadataSidecars": false,
        "outputTemplate": "{title}",
    }))
    .expect("parse Settings");
    assert_eq!(parsed.download_root, PathBuf::from(r"C:\chosen\folder"));
    assert!(!parsed.metadata_sidecars);
    assert_eq!(parsed.output_template, "{title}");
    assert!(
        !harness.default_download_root.exists(),
        "opening an engine must not create the default download root"
    );
    harness.close().await;
}

#[tokio::test]
async fn a_saved_download_root_survives_restart_and_wins_over_the_default() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let chosen = temp_root(&harness).join("chosen-downloads");
    assert!(!chosen.exists());

    let saved = harness
        .engine()
        .update_settings(settings_for(&chosen))
        .await
        .expect("save a valid new download root");
    assert_eq!(saved.download_root, chosen);
    assert!(
        chosen.is_dir(),
        "validation creates a missing download root"
    );
    assert!(
        list_dir_sorted(&chosen).is_empty(),
        "validation removes its probe file"
    );
    assert_eq!(harness.engine().settings().download_root, chosen);

    let different_default = temp_root(&harness).join("different-default");
    harness.close().await;
    harness
        .open_with_default_download_root(different_default.clone())
        .await;
    assert_eq!(
        harness.engine().settings().download_root,
        chosen,
        "a saved setting wins over the default the configuration resolves"
    );

    let article_id = 9_400_001;
    publish_one_slide(&harness, article_id, "Uses Saved Root");
    let job = submit_and_wait(&harness, article_id).await;
    assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    let expected = chosen.join(article_id.to_string());
    assert_eq!(job.output_folder.as_deref(), Some(expected.as_path()));
    assert_eq!(
        std::fs::read(expected.join("001.webp")).expect("read saved Slide"),
        VALID_WEBP
    );
    assert!(
        !different_default.exists(),
        "the superseded default must not be used for new jobs"
    );
    harness.close().await;
}

#[tokio::test]
async fn saving_an_existing_folder_probes_without_disturbing_its_files() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let root = temp_root(&harness).join("existing-downloads");
    std::fs::create_dir_all(&root).expect("create existing folder");
    std::fs::write(root.join("keep.txt"), b"keep me").expect("write existing file");

    let saved = harness
        .engine()
        .update_settings(settings_for(&root))
        .await
        .expect("save an existing writable folder");
    assert_eq!(saved.download_root, root);
    assert_eq!(list_dir_sorted(&root), vec!["keep.txt"]);
    assert_eq!(
        std::fs::read(root.join("keep.txt")).expect("read file"),
        b"keep me"
    );
    harness.close().await;
}

#[tokio::test]
async fn rejects_unusable_download_roots_and_keeps_the_previous_setting() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let previous = temp_root(&harness).join("previous-valid-root");
    harness
        .engine()
        .update_settings(settings_for(&previous))
        .await
        .expect("save the previous valid root");

    let file = temp_root(&harness).join("plain-file");
    std::fs::write(&file, b"not a directory").expect("create blocking file");
    let child_of_file = file.join("child");
    let missing_drive = unused_drive_path();
    let cases = vec![
        (
            PathBuf::from(r"relative\downloads"),
            ErrorCode::DownloadRootNotAbsolute,
            "absolute",
        ),
        (
            PathBuf::new(),
            ErrorCode::DownloadRootNotAbsolute,
            "absolute",
        ),
        (
            file.clone(),
            ErrorCode::DownloadRootNotAFolder,
            "not a folder",
        ),
        (
            child_of_file.clone(),
            ErrorCode::DownloadRootUnavailable,
            "unavailable",
        ),
        (
            missing_drive.clone(),
            ErrorCode::DownloadRootUnavailable,
            "unavailable",
        ),
    ];

    for (path, expected_code, expected_fragment) in cases {
        let error = harness
            .engine()
            .update_settings(settings_for(&path))
            .await
            .expect_err("an unusable download root must be rejected");
        assert_eq!(error.code, expected_code, "path {path:?}: {error:?}");
        assert_eq!(
            error.path.as_deref(),
            Some(path.to_string_lossy().as_ref()),
            "the rejected path must be carried by the error"
        );
        assert!(
            error.message.to_lowercase().contains(expected_fragment),
            "message for {path:?} should explain {expected_fragment:?}: {}",
            error.message
        );
        assert_eq!(
            harness.engine().settings().download_root,
            previous,
            "a rejected download root must leave the previous setting untouched ({path:?})"
        );
    }

    harness.reopen().await;
    assert_eq!(
        harness.engine().settings().download_root,
        previous,
        "the previous setting must still be persisted after rejected saves"
    );
    assert!(list_dir_sorted(&previous).is_empty());
    harness.close().await;
}

#[cfg(windows)]
#[tokio::test]
async fn rejects_an_existing_folder_that_cannot_be_written() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let previous = temp_root(&harness).join("writable-before");
    harness
        .engine()
        .update_settings(settings_for(&previous))
        .await
        .expect("save a valid root first");

    let locked = temp_root(&harness).join("deny-write");
    std::fs::create_dir_all(&locked).expect("create folder to lock");
    let acl = DenyWriteAcl::apply(&locked);

    let error = harness
        .engine()
        .update_settings(settings_for(&locked))
        .await
        .expect_err("a folder that cannot be written must be rejected");
    assert_eq!(error.code, ErrorCode::DownloadRootNotWritable, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(locked.to_string_lossy().as_ref())
    );
    assert!(
        error.message.to_lowercase().contains("not writable"),
        "{}",
        error.message
    );
    assert_eq!(harness.engine().settings().download_root, previous);

    drop(acl);
    assert!(
        list_dir_sorted(&locked).is_empty(),
        "the failed validation must not leave a probe file behind"
    );
    harness
        .engine()
        .update_settings(settings_for(&locked))
        .await
        .expect("the same folder is accepted once it is writable again");
    harness.close().await;
}

#[cfg(windows)]
#[tokio::test]
async fn rejects_an_existing_folder_that_cannot_create_subdirectories() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let previous = temp_root(&harness).join("writable-before-subdirectory-probe");
    harness
        .engine()
        .update_settings(settings_for(&previous))
        .await
        .expect("save a valid root first");

    let locked = temp_root(&harness).join("deny-subdirectories");
    std::fs::create_dir_all(&locked).expect("create folder to lock");
    let acl = DenyCreateSubdirectoryAcl::apply(&locked);

    let error = harness
        .engine()
        .update_settings(settings_for(&locked))
        .await
        .expect_err("a folder that cannot create the Article subdirectory must be rejected");
    assert_eq!(error.code, ErrorCode::DownloadRootNotWritable, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(locked.to_string_lossy().as_ref())
    );
    assert!(
        error.message.to_lowercase().contains("not writable"),
        "{}",
        error.message
    );
    assert_eq!(harness.engine().settings().download_root, previous);
    assert!(
        list_dir_sorted(&locked).is_empty(),
        "a failed subdirectory probe must not leave anything behind"
    );

    drop(acl);
    harness
        .engine()
        .update_settings(settings_for(&locked))
        .await
        .expect("the same folder is accepted once subdirectories can be created again");
    assert!(list_dir_sorted(&locked).is_empty());
    harness.close().await;
}

#[cfg(windows)]
#[tokio::test]
async fn a_probe_that_cannot_create_its_file_removes_the_subdirectory() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let previous = temp_root(&harness).join("writable-before-file-probe");
    harness
        .engine()
        .update_settings(settings_for(&previous))
        .await
        .expect("save a valid root first");

    let locked = temp_root(&harness).join("deny-files-inside-subdirectories");
    std::fs::create_dir_all(&locked).expect("create folder to lock");
    let acl = DenyInheritedFileCreationAcl::apply(&locked);

    let error = harness
        .engine()
        .update_settings(settings_for(&locked))
        .await
        .expect_err("a folder that cannot create a file inside a subfolder must be rejected");
    assert_eq!(error.code, ErrorCode::DownloadRootNotWritable, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(locked.to_string_lossy().as_ref())
    );
    assert_eq!(harness.engine().settings().download_root, previous);
    assert!(
        list_dir_sorted(&locked).is_empty(),
        "the probe subdirectory must be removed when creating the probe file inside it fails"
    );

    drop(acl);
    harness
        .engine()
        .update_settings(settings_for(&locked))
        .await
        .expect("the same folder is accepted once files can be created again");
    assert!(list_dir_sorted(&locked).is_empty());
    harness.close().await;
}

#[tokio::test]
async fn an_unavailable_saved_download_root_does_not_stop_startup() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let parent = temp_root(&harness).join("saved-parent");
    let saved_root = parent.join("downloads");
    harness
        .engine()
        .update_settings(settings_for(&saved_root))
        .await
        .expect("save a valid root while its drive is available");
    harness.close().await;

    std::fs::remove_dir_all(&parent).expect("remove the previously available parent");
    std::fs::write(&parent, b"the drive or parent is no longer usable").expect("replace parent");

    let other_default = temp_root(&harness).join("other-default");
    harness.open_with_default_download_root(other_default).await;
    assert_eq!(
        harness.engine().settings().download_root,
        saved_root,
        "startup succeeds and reports the saved root even when it is unavailable"
    );
    assert!(harness.engine().snapshot().jobs.is_empty());

    let article_id = 9_400_002;
    publish_one_slide(&harness, article_id, "Saved Root Unavailable");
    let job = submit_and_wait(&harness, article_id).await;
    assert_eq!(job.status, JobStatus::Failed);
    let error = job
        .error
        .expect("job failure explains the unusable output folder");
    assert_eq!(error.code, ErrorCode::IoError);
    assert!(
        job.output_folder.is_none(),
        "실패한 Download Job의 outputFolder는 null이어야 한다"
    );
    assert_eq!(
        error.path.as_deref(),
        Some(saved_root.to_string_lossy().as_ref()),
        "staging 경로를 기록하기 전에 download root를 만들지 못한 경로를 실어야 한다"
    );
    assert!(error.message.contains("download root"), "{}", error.message);
    assert!(
        slide_facts(&harness.database_path(), &job.id).is_empty(),
        "download root를 만들지 못하면 Slide Sequence를 기록하지 않는다"
    );
    assert_eq!(
        stored_paths(&harness.database_path(), &job.id),
        (None, None),
        "staging 경로도 기록하지 않는다"
    );
    assert_eq!(
        std::fs::read(&parent).expect("read blocking parent file"),
        b"the drive or parent is no longer usable",
        "download root를 막는 관계없는 파일은 건드리면 안 된다"
    );

    let repair = temp_root(&harness).join("repaired-root");
    let saved = harness
        .engine()
        .update_settings(settings_for(&repair))
        .await
        .expect("saving a usable root recovers the engine");
    assert_eq!(saved.download_root, repair);
    harness.close().await;
}

#[tokio::test]
async fn settings_are_not_published_when_the_database_write_fails() {
    let mut harness = DurableHarness::start_pristine(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    assert_eq!(
        harness.engine().settings().download_root,
        harness.default_download_root
    );

    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_settings_insert BEFORE INSERT ON settings
                 BEGIN SELECT RAISE(ABORT, 'settings insert blocked'); END;",
            )
            .expect("install failing insert trigger");
    }
    let first_new = temp_root(&harness).join("first-new-root");
    let error = harness
        .engine()
        .update_settings(settings_for(&first_new))
        .await
        .expect_err("a failed insert must reject the save");
    assert_eq!(error.code, ErrorCode::StorageError);
    assert_eq!(
        error.path.as_deref(),
        Some(harness.database_path().to_string_lossy().as_ref())
    );
    assert!(
        error.message.contains("settings insert blocked"),
        "{}",
        error.message
    );
    assert_eq!(
        harness.engine().settings().download_root,
        harness.default_download_root,
        "the default must remain active when its first save fails"
    );

    harness.close().await;
    harness.open().await;
    assert_eq!(
        harness.engine().settings().download_root,
        harness.default_download_root,
        "nothing was persisted by the failed insert"
    );
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch("DROP TRIGGER refuse_settings_insert;")
            .expect("drop failing insert trigger");
    }

    let saved_root = temp_root(&harness).join("saved-root");
    harness
        .engine()
        .update_settings(settings_for(&saved_root))
        .await
        .expect("the first save works after the trigger is gone");

    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_settings_update BEFORE UPDATE ON settings
                 BEGIN SELECT RAISE(ABORT, 'settings update blocked'); END;",
            )
            .expect("install failing update trigger");
    }
    let second_new = temp_root(&harness).join("second-new-root");
    let error = harness
        .engine()
        .update_settings(settings_for(&second_new))
        .await
        .expect_err("a failed update must reject the save");
    assert_eq!(error.code, ErrorCode::StorageError);
    assert!(
        error.message.contains("settings update blocked"),
        "{}",
        error.message
    );
    assert_eq!(
        harness.engine().settings().download_root,
        saved_root,
        "the previous setting must remain active when the update fails"
    );

    harness.reopen().await;
    assert_eq!(harness.engine().settings().download_root, saved_root);
    harness.close().await;
}

#[tokio::test]
async fn a_busy_database_times_out_after_five_seconds_without_blocking_the_runtime() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let previous = harness.engine().settings().download_root.clone();
    let new_root = temp_root(&harness).join("busy-new-root");

    let connection = Connection::open(harness.database_path()).expect("open separate connection");
    connection
        .execute_batch("BEGIN IMMEDIATE")
        .expect("hold the single writer lock");
    let engine = harness.engine().clone();
    let started = Instant::now();
    let update = tokio::spawn(async move { engine.update_settings(settings_for(&new_root)).await });

    let sleep_started = Instant::now();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let sleep_elapsed = sleep_started.elapsed();
    assert!(
        sleep_elapsed < Duration::from_secs(3),
        "a Tokio timer must keep running while the database waits: {sleep_elapsed:?}"
    );
    assert!(
        !update.is_finished(),
        "the save must still be waiting for the database lock"
    );

    let error = update
        .await
        .expect("join the update task")
        .expect_err("the busy timeout must reject the save");
    let waited = started.elapsed();
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert!(
        waited >= Duration::from_secs(4),
        "the save must wait for the 5 second busy timeout, waited {waited:?}"
    );
    assert!(
        waited < Duration::from_secs(20),
        "the save must not wait far beyond the 5 second busy timeout, waited {waited:?}"
    );
    assert_eq!(
        harness.engine().settings().download_root,
        previous,
        "a timed-out save must not change the active setting"
    );

    connection
        .execute_batch("ROLLBACK")
        .expect("release the lock");
    let saved = harness
        .engine()
        .update_settings(settings_for(&temp_root(&harness).join("busy-new-root")))
        .await
        .expect("the engine still saves once the lock is released");
    assert_eq!(
        saved.download_root,
        temp_root(&harness).join("busy-new-root")
    );
    harness.close().await;
}

#[tokio::test]
async fn changing_the_download_root_only_affects_new_jobs() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let old_root = harness.default_download_root.clone();
    let new_root = temp_root(&harness).join("changed-root");

    let first_id = 9_400_010;
    publish_one_slide(&harness, first_id, "Started On Old Root");
    let first_path = format!("/articles/{first_id}");
    let gate = harness.site.hold_response(&first_path);
    let first = submit_one_article(harness.engine(), &harness.site.url(&first_path)).await;
    wait_for_site_request(&harness, &first_path).await;

    let saved = harness
        .engine()
        .update_settings(settings_for(&new_root))
        .await
        .expect("save the new download root while the first job is active");
    assert_eq!(saved.download_root, new_root);

    let second_id = 9_400_011;
    publish_one_slide(&harness, second_id, "Started On New Root");
    let second = submit_and_wait(&harness, second_id).await;
    assert_eq!(second.status, JobStatus::Completed, "{:?}", second.error);
    assert_eq!(
        second.output_folder.as_deref(),
        Some(new_root.join(second_id.to_string()).as_path()),
        "a job created after the change must use the new root"
    );

    gate.release();
    let first_done = wait_for_terminal(harness.engine(), &first.id).await;
    assert_eq!(
        first_done.status,
        JobStatus::Completed,
        "{:?}",
        first_done.error
    );
    assert_eq!(
        first_done.output_folder.as_deref(),
        Some(old_root.join(first_id.to_string()).as_path()),
        "an already-created job must keep the root captured at creation"
    );
    assert_eq!(
        std::fs::read(old_root.join(first_id.to_string()).join("001.webp"))
            .expect("read first job's Slide"),
        VALID_WEBP
    );
    assert_eq!(
        std::fs::read(new_root.join(second_id.to_string()).join("001.webp"))
            .expect("read second job's Slide"),
        VALID_WEBP
    );
    assert!(!new_root.join(first_id.to_string()).exists());
    assert!(!old_root.join(second_id.to_string()).exists());
    harness.close().await;
}

#[tokio::test]
async fn a_recovered_job_keeps_its_captured_download_root_after_restart() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let old_root = harness.default_download_root.clone();
    let new_root = temp_root(&harness).join("changed-before-restart");

    let old_job_id = 9_400_020;
    let slide_paths = (1..=3)
        .map(|number| format!("/cdn/{old_job_id}/{number}.webp"))
        .collect::<Vec<_>>();
    for path in &slide_paths {
        harness
            .site
            .serve(path, TestResponse::bytes(VALID_WEBP.to_vec()));
    }
    let mut article = TestArticle::new(old_job_id);
    article.title = "Captured Root Before Restart".to_string();
    article.slide_urls = slide_paths
        .iter()
        .map(|path| harness.site.url(path))
        .collect();
    harness.site.publish(&article);
    let gate = harness.site.hold_response(&slide_paths[1]);

    let old_job = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{old_job_id}")),
    )
    .await;
    let partial = wait_for_downloading_progress(harness.engine(), &old_job.id, 1, 3).await;
    assert!(
        partial.output_folder.is_none(),
        "내려받는 중인 Download Job의 outputFolder는 null이어야 한다"
    );
    let old_staging = staging_folder(&harness.database_path(), &old_job.id);
    assert!(old_staging.join("001.webp").is_file());
    assert!(
        old_staging.starts_with(&old_root),
        "staging 폴더는 작업이 캡처한 old_root 아래에 있어야 한다"
    );
    assert!(
        !old_root.join(old_job_id.to_string()).exists(),
        "모든 Slide가 검증되기 전에는 최종 폴더가 없어야 한다"
    );

    harness
        .engine()
        .update_settings(settings_for(&new_root))
        .await
        .expect("change the setting before closing the app");
    // 진행률만 보고 닫지 않는다. 붙잡아 둔 다음 Slide 요청이 실제로 도착한
    // 뒤에 엔진을 닫는다.
    wait_for_site_request(&harness, &slide_paths[1]).await;
    harness.close().await;
    gate.release();

    // 재시작 뒤 검증되지 않은 Slide 2 요청을 붙잡아 복구된 진행률을 본다.
    let new_gate = harness.site.hold_response(&slide_paths[1]);
    harness.open().await;
    let resumed = wait_for_downloading_progress(harness.engine(), &old_job.id, 1, 3).await;
    assert_eq!(resumed.metadata, partial.metadata);
    assert!(
        resumed.output_folder.is_none(),
        "복구 중인 Download Job의 outputFolder는 null이어야 한다"
    );
    assert_eq!(
        staging_folder(&harness.database_path(), &old_job.id),
        old_staging,
        "검증된 Slide가 있는 old_root의 staging을 이어서 쓴다"
    );
    assert_eq!(harness.engine().settings().download_root, new_root);
    assert!(
        !old_root.join(old_job_id.to_string()).exists(),
        "복구 중에도 최종 폴더는 아직 없어야 한다"
    );
    assert_eq!(harness.engine().settings().download_root, new_root);

    new_gate.release();
    let completed = wait_for_terminal(harness.engine(), &old_job.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(old_root.join(old_job_id.to_string()).as_path()),
        "a recovered job must write to the root captured when it was created, not the current setting"
    );
    assert_eq!(
        harness
            .site
            .request_paths()
            .iter()
            .filter(|path| path.as_str() == format!("/articles/{old_job_id}"))
            .count(),
        1,
        "저장된 Slide Sequence가 있으면 Article을 다시 요청하지 않는다"
    );
    assert_eq!(
        harness
            .site
            .request_paths()
            .iter()
            .filter(|path| path.as_str() == format!("/viewer?articleId={old_job_id}&page=1"))
            .count(),
        2,
        "받을 Slide가 남아 있으면 viewer 문서를 다시 읽어 Slide Sequence를 비교한다"
    );
    assert_eq!(
        harness
            .site
            .request_paths()
            .iter()
            .filter(|path| path.as_str() == slide_paths[0])
            .count(),
        1,
        "검증된 Slide 1은 복구 뒤에도 다시 요청하지 않는다"
    );
    for name in ["001.webp", "002.webp", "003.webp"] {
        assert_eq!(
            std::fs::read(old_root.join(old_job_id.to_string()).join(name))
                .expect("read recovered job's Slide"),
            VALID_WEBP
        );
    }
    assert!(
        !new_root.join(old_job_id.to_string()).exists(),
        "the recovered job must not use the setting changed while it was active"
    );

    let new_job_article = 9_400_021;
    publish_one_slide(&harness, new_job_article, "New Root After Restart");
    let new_job = submit_and_wait(&harness, new_job_article).await;
    assert_eq!(new_job.status, JobStatus::Completed, "{:?}", new_job.error);
    assert_eq!(
        new_job.output_folder.as_deref(),
        Some(new_root.join(new_job_article.to_string()).as_path()),
        "a job created after the restart uses the saved current setting"
    );
    assert!(!old_root.join(new_job_article.to_string()).exists());

    harness.reopen().await;
    assert_eq!(
        harness.engine().settings().download_root,
        new_root,
        "the changed setting persists across another restart"
    );
    harness.close().await;
}
