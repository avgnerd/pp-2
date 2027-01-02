use std::future::Future;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::json;

use crate::support::{
    list_dir_sorted, save_slide_limit, slide_facts, staging_folder, stored_paths,
    submit_one_article, track_snapshots, wait_for_condition, wait_for_job, wait_for_terminal,
    DurableHarness, ResponseGate, TestArticle, TestResponse, STALL_TIMEOUT, VALID_WEBP,
};
use hentaipaw_engine::{
    DownloaderEngine, EngineSnapshot, ErrorCode, JobStatus, OutputMode, ProxyMode, ProxySettings,
    Settings, SubmissionResult,
};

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
        output_mode: Default::default(),
        max_concurrent_jobs: 2,
        max_concurrent_slides_per_job: 4,
        max_concurrent_requests: 8,
        listing_batch_pages: 10,
        proxy: Default::default(),
    }
}

fn statuses(snapshot: &EngineSnapshot) -> Vec<JobStatus> {
    snapshot.jobs.iter().map(|job| job.status).collect()
}

fn job_status(snapshot: &EngineSnapshot, job_id: &str) -> JobStatus {
    snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .unwrap_or_else(|| panic!("job {job_id} missing from snapshot"))
        .status
}

fn request_count(harness: &DurableHarness, path: &str) -> usize {
    harness
        .site
        .request_paths()
        .iter()
        .filter(|requested| requested.as_str() == path)
        .count()
}

async fn save_job_limit(harness: &DurableHarness, limit: u32) -> Settings {
    let mut settings = harness.engine().settings();
    settings.max_concurrent_jobs = limit;
    harness
        .engine()
        .update_settings(settings)
        .await
        .expect("save the job limit")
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

async fn submit_gated_jobs(
    harness: &DurableHarness,
    article_ids: &[u64],
    title_prefix: &str,
    submit_expect: &str,
) -> (
    SubmissionResult,
    Vec<String>,
    Vec<Option<ResponseGate>>,
    Vec<String>,
) {
    for (index, article_id) in article_ids.iter().enumerate() {
        publish_one_slide(harness, *article_id, &format!("{title_prefix} {index}"));
    }
    let paths = article_ids
        .iter()
        .map(|article_id| format!("/articles/{article_id}"))
        .collect::<Vec<_>>();
    let gates = paths
        .iter()
        .map(|path| Some(harness.site.hold_response(path)))
        .collect::<Vec<Option<ResponseGate>>>();
    let input = article_ids
        .iter()
        .map(|article_id| harness.site.url(&format!("/articles/{article_id}")))
        .collect::<Vec<_>>()
        .join("\n");
    let submitted = harness
        .engine()
        .submit_text(&input)
        .await
        .expect(submit_expect);
    let job_ids = submitted
        .added
        .iter()
        .map(|added| added.job_id.clone())
        .collect();
    (submitted, paths, gates, job_ids)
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
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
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

#[tokio::test]
async fn settings_default_to_the_configured_download_root() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;

    let settings = harness.engine().settings();
    assert_eq!(settings.download_root, harness.default_download_root);
    assert_eq!(settings.max_concurrent_jobs, 2);
    assert_eq!(settings.max_concurrent_slides_per_job, 4);
    assert_eq!(settings.max_concurrent_requests, 8);
    assert_eq!(settings.listing_batch_pages, 10);
    assert_eq!(settings.proxy, ProxySettings::default());
    assert_eq!(
        serde_json::to_value(&settings).expect("serialize Settings"),
        json!({
            "downloadRoot": harness.default_download_root.to_string_lossy(),
            "metadataSidecars": true,
            "outputMode": "folder",
            "outputTemplate": "[{artist}] {title} ({id})",
            "maxConcurrentJobs": 2,
            "maxConcurrentSlidesPerJob": 4,
            "maxConcurrentRequests": 8,
            "listingBatchPages": 10,
            "proxy": {"mode": "system", "address": ""},
        }),
        "Settings must be camelCase JSON with downloadRoot, metadataSidecars, outputTemplate, outputMode, maxConcurrentJobs, maxConcurrentSlidesPerJob, maxConcurrentRequests, listingBatchPages and proxy"
    );
    let parsed: Settings = serde_json::from_value(json!({
        "downloadRoot": r"C:\chosen\folder",
        "metadataSidecars": false,
        "outputTemplate": "{title}",
        "outputMode": "folder",
        "maxConcurrentJobs": 3,
        "maxConcurrentSlidesPerJob": 6,
        "maxConcurrentRequests": 10,
        "listingBatchPages": 25,
        "proxy": {"mode": "http", "address": "proxy.example:80"},
    }))
    .expect("parse Settings");
    assert_eq!(parsed.download_root, PathBuf::from(r"C:\chosen\folder"));
    assert!(!parsed.metadata_sidecars);
    assert_eq!(parsed.output_template, "{title}");
    assert_eq!(parsed.output_mode, OutputMode::Folder);
    assert_eq!(parsed.max_concurrent_jobs, 3);
    assert_eq!(parsed.max_concurrent_slides_per_job, 6);
    assert_eq!(parsed.max_concurrent_requests, 10);
    assert_eq!(parsed.listing_batch_pages, 25);
    assert_eq!(parsed.proxy.mode, ProxyMode::Http);
    assert_eq!(parsed.proxy.address, "proxy.example:80");
    assert!(
        !harness.default_download_root.exists(),
        "opening an engine must not create the default download root"
    );
    harness.close().await;
}

#[tokio::test]
async fn concurrency_limits_reject_out_of_range_values_with_distinct_codes_and_keep_settings() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let root = temp_root(&harness).join("limits-root");

    let mut minimum = settings_for(&root);
    minimum.max_concurrent_jobs = 1;
    minimum.max_concurrent_slides_per_job = 1;
    minimum.max_concurrent_requests = 8;
    minimum.listing_batch_pages = 1;
    assert_eq!(
        harness
            .engine()
            .update_settings(minimum.clone())
            .await
            .expect("save the minimum allowed concurrency limits"),
        minimum
    );
    harness.reopen().await;
    assert_eq!(
        harness.engine().settings(),
        minimum,
        "the minimum Listing batch size must survive restart"
    );

    let mut previous = minimum;
    previous.max_concurrent_jobs = 5;
    previous.max_concurrent_slides_per_job = 10;
    previous.max_concurrent_requests = 12;
    previous.listing_batch_pages = 50;
    assert_eq!(
        harness
            .engine()
            .update_settings(previous.clone())
            .await
            .expect("save the maximum allowed concurrency limits"),
        previous
    );

    let mut cases = Vec::new();
    for (value, code, label) in [
        (
            0,
            ErrorCode::MaxConcurrentJobsOutOfRange,
            "max_concurrent_jobs below minimum",
        ),
        (
            6,
            ErrorCode::MaxConcurrentJobsOutOfRange,
            "max_concurrent_jobs above maximum",
        ),
    ] {
        let mut invalid = previous.clone();
        invalid.max_concurrent_jobs = value;
        cases.push((invalid, code, label));
    }
    for (value, label) in [
        (0, "listing_batch_pages below minimum"),
        (51, "listing_batch_pages above maximum"),
    ] {
        let mut invalid = previous.clone();
        invalid.listing_batch_pages = value;
        invalid.metadata_sidecars = !previous.metadata_sidecars;
        invalid.output_template = "{title}".to_string();
        cases.push((invalid, ErrorCode::ListingBatchPagesOutOfRange, label));
    }
    for (value, code, label) in [
        (
            0,
            ErrorCode::MaxConcurrentSlidesPerJobOutOfRange,
            "max_concurrent_slides_per_job below minimum",
        ),
        (
            11,
            ErrorCode::MaxConcurrentSlidesPerJobOutOfRange,
            "max_concurrent_slides_per_job above maximum",
        ),
    ] {
        let mut invalid = previous.clone();
        invalid.max_concurrent_slides_per_job = value;
        cases.push((invalid, code, label));
    }
    for (value, code, label) in [
        (
            7,
            ErrorCode::MaxConcurrentRequestsOutOfRange,
            "max_concurrent_requests below minimum",
        ),
        (
            13,
            ErrorCode::MaxConcurrentRequestsOutOfRange,
            "max_concurrent_requests above maximum",
        ),
    ] {
        let mut invalid = previous.clone();
        invalid.max_concurrent_requests = value;
        cases.push((invalid, code, label));
    }
    let rejected_root = temp_root(&harness).join("limits-must-not-create-root");
    for (invalid, _, _) in &mut cases {
        invalid.download_root = rejected_root.clone();
    }

    for (invalid, expected_code, label) in cases {
        let error = harness
            .engine()
            .update_settings(invalid)
            .await
            .expect_err("an out-of-range concurrency limit must be rejected");
        assert_eq!(error.code, expected_code, "{label}: {error:?}");
        assert!(
            !error.message.is_empty(),
            "{label}: rejection must explain the invalid limit"
        );
        assert_eq!(
            harness.engine().settings(),
            previous,
            "{label}: a rejected save must leave the active settings untouched"
        );
    }
    assert!(
        !rejected_root.exists(),
        "a save rejected for an out-of-range limit must not create its download folder"
    );

    harness.reopen().await;
    assert_eq!(
        harness.engine().settings(),
        previous,
        "rejected saves must leave the persisted settings untouched"
    );
    harness.close().await;
}

#[test]
fn preview_output_path_does_not_depend_on_concurrency_limits() {
    let root = std::env::temp_dir().join("hentaipaw-preview-concurrency-limits");
    let settings = settings_for(&root);
    let expected_preview =
        DownloaderEngine::preview_output_path(&settings).expect("preview resolves");

    for (jobs, slides, requests, pages) in [
        (1, 1, 8, 1),
        (5, 10, 12, 50),
        (0, 0, 0, 0),
        (99, 99, 99, 51),
    ] {
        let mut changed = settings.clone();
        changed.max_concurrent_jobs = jobs;
        changed.max_concurrent_slides_per_job = slides;
        changed.max_concurrent_requests = requests;
        changed.listing_batch_pages = pages;
        assert_eq!(
            DownloaderEngine::preview_output_path(&changed)
                .expect("preview ignores concurrency limits"),
            expected_preview,
            "limits ({jobs}, {slides}, {requests}, {pages}) must not change the preview result"
        );
    }

    let mut invalid_template = settings.clone();
    invalid_template.output_template = "{unknown}".to_string();
    let mut relative_root = settings.clone();
    relative_root.download_root = PathBuf::from(r"relative\downloads");
    for mut invalid in [invalid_template, relative_root] {
        let expected_error = DownloaderEngine::preview_output_path(&invalid)
            .expect_err("preview rejects invalid output settings");
        invalid.max_concurrent_jobs = 0;
        invalid.max_concurrent_slides_per_job = 0;
        invalid.max_concurrent_requests = 0;
        invalid.listing_batch_pages = 0;
        assert_eq!(
            DownloaderEngine::preview_output_path(&invalid)
                .expect_err("preview still rejects invalid output settings"),
            expected_error,
            "concurrency limits must not change preview errors"
        );
    }
}

#[tokio::test]
async fn opening_a_schema_seven_database_adds_default_limits_and_keeps_existing_data() {
    const SCHEMA_V7: &str = r#"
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
    output_archive TEXT,
    is_replacement INTEGER NOT NULL DEFAULT 0 CHECK (is_replacement IN (0, 1)),
    replacement_backup_folder TEXT,
    replacement_backup_archive TEXT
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
CREATE TABLE pending_cleanup (
    path TEXT PRIMARY KEY,
    job_id TEXT NOT NULL,
    download_root TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('backup_folder', 'backup_archive', 'staging_folder'))
);
PRAGMA user_version = 7;
"#;
    let mut harness = DurableHarness::start_pristine().await;
    let root = harness.default_download_root.clone();
    let old_archive = root.join("9410001.cbz");
    std::fs::create_dir_all(&root).expect("create download root");
    std::fs::write(&old_archive, b"old archive bytes").expect("write old archive");
    {
        std::fs::create_dir_all(&harness.data_root).expect("create data root");
        let connection =
            Connection::open(harness.database_path()).expect("create schema 7 database");
        connection
            .execute_batch(SCHEMA_V7)
            .expect("apply schema 7 SQL");
        connection
            .execute(
                "INSERT INTO settings
                     (id, download_root, metadata_sidecars, output_template, output_mode)
                 VALUES (1, ?1, 0, '{title}', 'cbz')",
                [root.to_string_lossy().into_owned()],
            )
            .expect("insert schema 7 settings");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, output_archive,
                                    error_json, download_root, staging_folder, final_folder,
                                    metadata_sidecars, output_template, output_mode)
                 VALUES ('job-1', 9410001, 'https://hentaipaw.com/articles/9410001', 'completed',
                         2, 2, NULL, NULL, ?2, NULL, ?1, NULL, NULL, 0, '{title}', 'cbz')",
                rusqlite::params![
                    root.to_string_lossy().into_owned(),
                    old_archive.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert completed schema 7 job");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, output_archive,
                                    error_json, download_root, staging_folder, final_folder,
                                    metadata_sidecars, output_template, output_mode)
                 VALUES ('job-2', 9410002, 'https://hentaipaw.com/articles/9410002', 'failed',
                         1, 3, NULL, NULL, NULL,
                         '{\"code\":\"network_error\",\"message\":\"old failure\"}',
                         ?1, NULL, NULL, 0, '{title}', 'cbz')",
                [root.to_string_lossy().into_owned()],
            )
            .expect("insert failed schema 7 job");
        connection
            .execute(
                "INSERT INTO completed_history
                     (article_id, title, source_url, output_folder, output_archive,
                      slide_count, completed_at)
                 VALUES (9410001, 'Old Archive', 'https://hentaipaw.com/articles/9410001',
                         NULL, ?1, 2, '2026-01-02T03:04:05Z')",
                [old_archive.to_string_lossy().into_owned()],
            )
            .expect("insert schema 7 history");
    }

    harness.open().await;
    let settings = harness.engine().settings();
    assert_eq!(settings.download_root, root);
    assert!(!settings.metadata_sidecars);
    assert_eq!(settings.output_template, "{title}");
    assert_eq!(settings.output_mode, OutputMode::Cbz);
    assert_eq!(settings.max_concurrent_jobs, 2);
    assert_eq!(settings.max_concurrent_slides_per_job, 4);
    assert_eq!(settings.max_concurrent_requests, 8);
    assert_eq!(settings.listing_batch_pages, 10);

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
    let failed = &snapshot.jobs[1];
    assert_eq!(failed.id, "job-2");
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(failed.progress.completed, 1);
    assert_eq!(failed.progress.total, Some(3));
    assert_eq!(
        failed.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NetworkError)
    );
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read migrated Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].article_id, 9_410_001);
    assert_eq!(history[0].title, "Old Archive");
    assert_eq!(history[0].slide_count, 2);
    assert_eq!(
        history[0].output_archive.as_deref(),
        Some(old_archive.as_path())
    );

    let mut updated = settings;
    updated.max_concurrent_jobs = 5;
    updated.max_concurrent_slides_per_job = 10;
    updated.max_concurrent_requests = 12;
    updated.listing_batch_pages = 20;
    assert_eq!(
        harness
            .engine()
            .update_settings(updated.clone())
            .await
            .expect("save new limits after migration"),
        updated
    );
    harness.reopen().await;
    assert_eq!(
        harness.engine().settings(),
        updated,
        "saved concurrency limits must survive restart"
    );
    let reopened = harness.engine().snapshot();
    assert_eq!(reopened.jobs.len(), 2);
    assert_eq!(reopened.jobs[0].progress.completed, 2);
    assert_eq!(reopened.jobs[1].progress.total, Some(3));
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read Completed History after saving limits"),
        history
    );
    harness.close().await;
}

#[tokio::test]
async fn opening_a_schema_eight_database_adds_default_listing_batch_pages_and_keeps_existing_data()
{
    const SCHEMA_V8: &str = r#"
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
    output_archive TEXT,
    is_replacement INTEGER NOT NULL DEFAULT 0 CHECK (is_replacement IN (0, 1)),
    replacement_backup_folder TEXT,
    replacement_backup_archive TEXT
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
        CHECK (output_mode IN ('folder', 'cbz', 'folderAndCbz')),
    max_concurrent_jobs INTEGER NOT NULL DEFAULT 2
        CHECK (max_concurrent_jobs BETWEEN 1 AND 5),
    max_concurrent_slides_per_job INTEGER NOT NULL DEFAULT 4
        CHECK (max_concurrent_slides_per_job BETWEEN 1 AND 10),
    max_concurrent_requests INTEGER NOT NULL DEFAULT 8
        CHECK (max_concurrent_requests BETWEEN 8 AND 12)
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
CREATE TABLE pending_cleanup (
    path TEXT PRIMARY KEY,
    job_id TEXT NOT NULL,
    download_root TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('backup_folder', 'backup_archive', 'staging_folder'))
);
PRAGMA user_version = 8;
"#;
    let mut harness = DurableHarness::start_pristine().await;
    let root = harness.default_download_root.clone();
    let article_id = 9_420_001u64;
    let completed_article_id = 9_420_002u64;
    let completed_folder = root.join("9420002");
    let staging = root.join(".hentaipaw-staging").join("job-1-schema8");
    std::fs::create_dir_all(&staging).expect("create schema 8 staging folder");
    std::fs::write(staging.join("001.webp"), VALID_WEBP).expect("write verified schema 8 Slide");
    let metadata_json = json!({
        "articleId": article_id,
        "title": "Schema 8 Paused",
        "artists": [{"id": 1, "name": "작가"}],
        "groups": [],
        "parodies": [],
        "characters": [],
        "tags": [],
        "language": {"kind": "missing"},
        "category": null,
        "coverUrl": harness.site.url(&format!("/covers/{article_id}.webp")),
    })
    .to_string();
    {
        std::fs::create_dir_all(&harness.data_root).expect("create data root for schema 8");
        let connection =
            Connection::open(harness.database_path()).expect("create schema 8 database");
        connection
            .execute_batch(SCHEMA_V8)
            .expect("apply schema 8 SQL");
        connection
            .execute(
                "INSERT INTO settings
                     (id, download_root, metadata_sidecars, output_template, output_mode,
                      max_concurrent_jobs, max_concurrent_slides_per_job, max_concurrent_requests)
                 VALUES (1, ?1, 0, '{title}', 'folderAndCbz', 4, 7, 11)",
                [root.to_string_lossy().into_owned()],
            )
            .expect("insert schema 8 settings");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, output_archive,
                                    error_json, download_root, staging_folder, final_folder,
                                    metadata_sidecars, output_template, output_mode, is_replacement,
                                    replacement_backup_folder, replacement_backup_archive)
                 VALUES ('job-1', ?1, 'https://hentaipaw.com/articles/9420001', 'paused', 1, 2,
                         ?2, NULL, NULL, NULL, ?3, ?4, NULL, 0, '{title}', 'folderAndCbz', 0,
                         NULL, NULL)",
                rusqlite::params![
                    article_id as i64,
                    metadata_json,
                    root.to_string_lossy().into_owned(),
                    staging.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert schema 8 paused job");
        connection
            .execute(
                "INSERT INTO job_slides (job_id, slide_index, url, filename, byte_count, crc32)
                 VALUES ('job-1', 1, 'https://cdn.example.invalid/9420001/1.webp', '001.webp', ?1, ?2),
                        ('job-1', 2, 'https://cdn.example.invalid/9420001/2.webp', '002.webp', NULL, NULL)",
                rusqlite::params![
                    VALID_WEBP.len() as i64,
                    i64::from(crc32fast::hash(VALID_WEBP)),
                ],
            )
            .expect("insert schema 8 Slide records");
        connection
            .execute(
                "INSERT INTO completed_history
                     (article_id, title, source_url, output_folder, output_archive,
                      slide_count, completed_at)
                 VALUES (?1, 'Schema 8 Completed', 'https://hentaipaw.com/articles/9420002',
                         ?2, NULL, 3, '2026-02-03T04:05:06Z')",
                rusqlite::params![
                    completed_article_id as i64,
                    completed_folder.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert schema 8 history");
    }

    harness.open().await;
    let settings = harness.engine().settings();
    assert_eq!(settings.download_root, root);
    assert!(!settings.metadata_sidecars);
    assert_eq!(settings.output_template, "{title}");
    assert_eq!(settings.output_mode, OutputMode::FolderAndCbz);
    assert_eq!(settings.max_concurrent_jobs, 4);
    assert_eq!(settings.max_concurrent_slides_per_job, 7);
    assert_eq!(settings.max_concurrent_requests, 11);
    assert_eq!(
        settings.listing_batch_pages, 10,
        "schema 8 settings use the default Listing batch size"
    );
    assert_eq!(
        settings.proxy,
        ProxySettings::default(),
        "schema 8 settings use the default system proxy"
    );

    let snapshot = harness.engine().snapshot();
    assert_eq!(snapshot.jobs.len(), 1);
    let job = &snapshot.jobs[0];
    assert_eq!(job.id, "job-1");
    assert_eq!(job.article_id, article_id);
    assert_eq!(job.status, JobStatus::Paused);
    assert_eq!(job.progress.completed, 1);
    assert_eq!(job.progress.total, Some(2));
    assert_eq!(
        job.metadata
            .as_ref()
            .map(|metadata| metadata.title.as_str()),
        Some("Schema 8 Paused")
    );

    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read schema 8 Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].article_id, completed_article_id);
    assert_eq!(history[0].title, "Schema 8 Completed");
    assert_eq!(
        history[0].output_folder.as_deref(),
        Some(completed_folder.as_path())
    );
    assert_eq!(history[0].slide_count, 3);

    {
        let connection = Connection::open(harness.database_path()).expect("open migrated database");
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("read migrated schema version");
        assert_eq!(version, 11, "schema 8 database migrates to schema 11");
    }
    harness.close().await;
}

#[tokio::test]
async fn proxy_settings_are_saved_with_explicit_ports_and_invalid_values_keep_the_previous_settings(
) {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let root = temp_root(&harness).join("proxy-settings-root");

    let mut previous = settings_for(&root);
    previous.proxy = ProxySettings {
        mode: ProxyMode::System,
        address: String::new(),
    };
    assert_eq!(
        harness
            .engine()
            .update_settings(previous.clone())
            .await
            .expect("save the initial system proxy settings"),
        previous
    );

    for proxy in [
        ProxySettings {
            mode: ProxyMode::Direct,
            address: String::new(),
        },
        ProxySettings {
            mode: ProxyMode::Http,
            address: "proxy.example:443".to_string(),
        },
        ProxySettings {
            mode: ProxyMode::Socks5,
            address: "[2001:db8::1]:1080".to_string(),
        },
        ProxySettings {
            mode: ProxyMode::Http,
            address: "proxy.example:80".to_string(),
        },
    ] {
        let mut next = previous.clone();
        next.proxy = proxy.clone();
        let saved = harness
            .engine()
            .update_settings(next)
            .await
            .expect("save valid proxy settings");
        assert_eq!(
            saved.proxy, proxy,
            "valid proxy settings must be kept verbatim"
        );
        previous = saved;
    }
    assert_eq!(
        previous.proxy.address, "proxy.example:80",
        "an explicit default HTTP port must stay in the stored address"
    );
    harness.reopen().await;
    assert_eq!(
        harness.engine().settings().proxy,
        previous.proxy,
        "the saved proxy settings must survive a restart"
    );

    let rejected_root = temp_root(&harness).join("proxy-must-not-create-root");
    let invalid_cases = [
        (
            ProxyMode::Http,
            " proxy.example:8080",
            ErrorCode::ProxyAddressInvalid,
        ),
        (
            ProxyMode::Http,
            "proxy.example:notaport",
            ErrorCode::ProxyPortInvalid,
        ),
        (
            ProxyMode::Http,
            "user:S3cretMarker19@proxy.example:8080",
            ErrorCode::ProxyCredentialsUnsupported,
        ),
    ];
    for (mode, address, expected_code) in invalid_cases {
        let mut invalid = previous.clone();
        invalid.proxy = ProxySettings {
            mode,
            address: address.to_string(),
        };
        invalid.metadata_sidecars = !previous.metadata_sidecars;
        invalid.download_root = rejected_root.clone();
        let error = harness
            .engine()
            .update_settings(invalid)
            .await
            .expect_err("an invalid proxy address must be rejected");
        assert_eq!(error.code, expected_code, "{mode:?} {address:?}: {error:?}");
        let rendered = format!("{error} {error:?}");
        assert!(
            !rendered.contains("S3cretMarker19")
                && (address.is_empty() || !rendered.contains(address))
                && !rendered.contains("user@"),
            "proxy rejection must not echo the address or credentials: {rendered}"
        );
        assert_eq!(
            harness.engine().settings(),
            previous,
            "a rejected proxy save must leave the active settings untouched"
        );
    }
    assert!(
        !rejected_root.exists(),
        "a save rejected for its proxy settings must not create its download folder"
    );
    harness.reopen().await;
    assert_eq!(
        harness.engine().settings(),
        previous,
        "rejected proxy saves must leave the persisted settings untouched"
    );
    harness.close().await;
}

#[tokio::test]
async fn rejects_damaged_persisted_proxy_settings_at_open_without_echoing_credentials() {
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let root = temp_root(&harness).join("proxy-corrupt-root");
    let settings = settings_for(&root);
    harness
        .engine()
        .update_settings(settings)
        .await
        .expect("save initial settings");
    harness.close().await;

    for (mode, address) in [
        ("http", "user:S3cretMarker19@proxy.example:8080"),
        ("http", "proxy.example:8080;--disable-web-security"),
        ("system", "proxy.example:8080"),
    ] {
        {
            let connection = Connection::open(harness.database_path()).expect("open database");
            connection
                .execute(
                    "UPDATE settings SET proxy_mode = ?1, proxy_address = ?2 WHERE id = 1",
                    rusqlite::params![mode, address],
                )
                .expect("damage the stored proxy settings");
        }
        let error = match harness.try_open().await {
            Ok(engine) => {
                let _ = engine.settings();
                panic!("a damaged persisted proxy setting must be rejected at open");
            }
            Err(error) => error,
        };
        assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
        assert_eq!(
            error.path.as_deref(),
            Some(harness.database_path().to_string_lossy().as_ref())
        );
        let lower = error.message.to_lowercase();
        assert!(lower.contains("proxy"), "{}", error.message);
        let rendered = format!("{error} {error:?}");
        assert!(
            !rendered.contains("S3cretMarker19")
                && !rendered.contains(address)
                && !rendered.contains("user@"),
            "stored proxy refusal must not echo the address or credentials: {rendered}"
        );
    }

    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute(
                "UPDATE settings SET proxy_mode = 'system', proxy_address = '' WHERE id = 1",
                [],
            )
            .expect("repair the stored proxy settings");
    }
    harness.open().await;
    assert_eq!(
        harness.engine().settings().proxy,
        ProxySettings::default(),
        "a repaired system proxy loads as the default"
    );
    harness.close().await;
}

#[tokio::test]
async fn opening_a_schema_nine_database_adds_default_proxy_and_keeps_existing_data() {
    const SCHEMA_V9: &str = r#"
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
    output_archive TEXT,
    is_replacement INTEGER NOT NULL DEFAULT 0 CHECK (is_replacement IN (0, 1)),
    replacement_backup_folder TEXT,
    replacement_backup_archive TEXT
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
        CHECK (output_mode IN ('folder', 'cbz', 'folderAndCbz')),
    max_concurrent_jobs INTEGER NOT NULL DEFAULT 2
        CHECK (max_concurrent_jobs BETWEEN 1 AND 5),
    max_concurrent_slides_per_job INTEGER NOT NULL DEFAULT 4
        CHECK (max_concurrent_slides_per_job BETWEEN 1 AND 10),
    max_concurrent_requests INTEGER NOT NULL DEFAULT 8
        CHECK (max_concurrent_requests BETWEEN 8 AND 12),
    listing_batch_pages INTEGER NOT NULL DEFAULT 10
        CHECK (listing_batch_pages BETWEEN 1 AND 50)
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
CREATE TABLE pending_cleanup (
    path TEXT PRIMARY KEY,
    job_id TEXT NOT NULL,
    download_root TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('backup_folder', 'backup_archive', 'staging_folder'))
);
PRAGMA user_version = 9;
"#;
    let mut harness = DurableHarness::start_pristine().await;
    let root = harness.default_download_root.clone();
    let old_archive = root.join("9430001.cbz");
    std::fs::create_dir_all(&root).expect("create download root");
    std::fs::write(&old_archive, b"schema nine archive bytes").expect("write old archive");
    {
        std::fs::create_dir_all(&harness.data_root).expect("create data root");
        let connection =
            Connection::open(harness.database_path()).expect("create schema 9 database");
        connection
            .execute_batch(SCHEMA_V9)
            .expect("apply schema 9 SQL");
        connection
            .execute(
                "INSERT INTO settings
                     (id, download_root, metadata_sidecars, output_template, output_mode,
                      max_concurrent_jobs, max_concurrent_slides_per_job, max_concurrent_requests,
                      listing_batch_pages)
                 VALUES (1, ?1, 0, '{title}', 'cbz', 3, 6, 10, 37)",
                [root.to_string_lossy().into_owned()],
            )
            .expect("insert schema 9 settings");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, output_archive,
                                    error_json, download_root, staging_folder, final_folder,
                                    metadata_sidecars, output_template, output_mode)
                 VALUES ('job-1', 9430001, 'https://hentaipaw.com/articles/9430001', 'completed',
                         2, 2, NULL, NULL, ?2, NULL, ?1, NULL, NULL, 0, '{title}', 'cbz')",
                rusqlite::params![
                    root.to_string_lossy().into_owned(),
                    old_archive.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert schema 9 completed job");
        connection
            .execute(
                "INSERT INTO completed_history
                     (article_id, title, source_url, output_folder, output_archive,
                      slide_count, completed_at)
                 VALUES (9430001, 'Schema 9 Kept', 'https://hentaipaw.com/articles/9430001',
                         NULL, ?1, 2, '2026-01-02T03:04:05Z')",
                [old_archive.to_string_lossy().into_owned()],
            )
            .expect("insert schema 9 history");
    }

    harness.open().await;
    let settings = harness.engine().settings();
    assert_eq!(settings.download_root, root);
    assert!(!settings.metadata_sidecars);
    assert_eq!(settings.output_template, "{title}");
    assert_eq!(settings.output_mode, OutputMode::Cbz);
    assert_eq!(settings.max_concurrent_jobs, 3);
    assert_eq!(settings.max_concurrent_slides_per_job, 6);
    assert_eq!(settings.max_concurrent_requests, 10);
    assert_eq!(settings.listing_batch_pages, 37);
    assert_eq!(settings.proxy, ProxySettings::default());

    let snapshot = harness.engine().snapshot();
    assert_eq!(snapshot.jobs.len(), 1);
    let job = &snapshot.jobs[0];
    assert_eq!(job.id, "job-1");
    assert_eq!(job.article_id, 9_430_001);
    assert_eq!(job.status, JobStatus::Completed);
    assert_eq!(job.progress.completed, 2);
    assert_eq!(job.progress.total, Some(2));
    assert_eq!(job.output_archive.as_deref(), Some(old_archive.as_path()));

    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read schema 9 Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].article_id, 9_430_001);
    assert_eq!(history[0].title, "Schema 9 Kept");
    assert_eq!(history[0].slide_count, 2);
    assert_eq!(
        history[0].output_archive.as_deref(),
        Some(old_archive.as_path())
    );

    {
        let connection = Connection::open(harness.database_path()).expect("open migrated database");
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("read migrated schema version");
        assert_eq!(version, 11, "schema 9 database migrates to schema 11");
    }
    harness.close().await;
}

#[tokio::test]
async fn opening_a_schema_ten_database_keeps_existing_data_and_treats_paused_jobs_as_individually_paused(
) {
    const SCHEMA_V10: &str = r#"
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
    output_archive TEXT,
    is_replacement INTEGER NOT NULL DEFAULT 0 CHECK (is_replacement IN (0, 1)),
    replacement_backup_folder TEXT,
    replacement_backup_archive TEXT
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
        CHECK (output_mode IN ('folder', 'cbz', 'folderAndCbz')),
    max_concurrent_jobs INTEGER NOT NULL DEFAULT 2
        CHECK (max_concurrent_jobs BETWEEN 1 AND 5),
    max_concurrent_slides_per_job INTEGER NOT NULL DEFAULT 4
        CHECK (max_concurrent_slides_per_job BETWEEN 1 AND 10),
    max_concurrent_requests INTEGER NOT NULL DEFAULT 8
        CHECK (max_concurrent_requests BETWEEN 8 AND 12),
    listing_batch_pages INTEGER NOT NULL DEFAULT 10
        CHECK (listing_batch_pages BETWEEN 1 AND 50),
    proxy_mode TEXT NOT NULL DEFAULT 'system'
        CHECK (proxy_mode IN ('system', 'direct', 'http', 'socks5')),
    proxy_address TEXT NOT NULL DEFAULT ''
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
CREATE TABLE pending_cleanup (
    path TEXT PRIMARY KEY,
    job_id TEXT NOT NULL,
    download_root TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('backup_folder', 'backup_archive', 'staging_folder'))
);
PRAGMA user_version = 10;
"#;
    let mut harness = DurableHarness::start_pristine().await;
    let root = harness.default_download_root.clone();
    let paused_article = 9_440_001u64;
    let completed_article = 9_440_002u64;
    let old_archive = root.join("9440002.cbz");
    let staging = root.join(".hentaipaw-staging").join("job-1-schema10");
    std::fs::create_dir_all(&staging).expect("create schema 10 staging folder");
    std::fs::write(staging.join("001.webp"), VALID_WEBP).expect("write verified schema 10 Slide");
    let metadata_json = json!({
        "articleId": paused_article,
        "title": "Schema 10 Paused",
        "artists": [{"id": 1, "name": "작가"}],
        "groups": [],
        "parodies": [],
        "characters": [],
        "tags": [],
        "language": {"kind": "missing"},
        "category": null,
        "coverUrl": harness.site.url(&format!("/covers/{paused_article}.webp")),
    })
    .to_string();
    {
        std::fs::create_dir_all(&harness.data_root).expect("create data root for schema 10");
        let connection =
            Connection::open(harness.database_path()).expect("create schema 10 database");
        connection
            .execute_batch(SCHEMA_V10)
            .expect("apply schema 10 SQL");
        connection
            .execute(
                "INSERT INTO settings
                     (id, download_root, metadata_sidecars, output_template, output_mode,
                      max_concurrent_jobs, max_concurrent_slides_per_job, max_concurrent_requests,
                      listing_batch_pages, proxy_mode, proxy_address)
                 VALUES (1, ?1, 0, '{title}', 'cbz', 3, 6, 10, 37, 'direct', '')",
                [root.to_string_lossy().into_owned()],
            )
            .expect("insert schema 10 settings");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, output_archive,
                                    error_json, download_root, staging_folder, final_folder,
                                    metadata_sidecars, output_template, output_mode, is_replacement,
                                    replacement_backup_folder, replacement_backup_archive)
                 VALUES ('job-1', ?1, 'https://hentaipaw.com/articles/9440001', 'paused', 1, 2,
                         ?2, NULL, NULL, NULL, ?3, ?4, NULL, 0, '{title}', 'folderAndCbz', 0,
                         NULL, NULL)",
                rusqlite::params![
                    paused_article as i64,
                    metadata_json,
                    root.to_string_lossy().into_owned(),
                    staging.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert schema 10 paused job");
        connection
            .execute(
                "INSERT INTO job_slides (job_id, slide_index, url, filename, byte_count, crc32)
                 VALUES ('job-1', 1, 'https://cdn.example.invalid/9440001/1.webp', '001.webp', ?1, ?2),
                        ('job-1', 2, 'https://cdn.example.invalid/9440001/2.webp', '002.webp', NULL, NULL)",
                rusqlite::params![
                    VALID_WEBP.len() as i64,
                    i64::from(crc32fast::hash(VALID_WEBP)),
                ],
            )
            .expect("insert schema 10 Slide records");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                    progress_total, metadata_json, output_folder, output_archive,
                                    error_json, download_root, staging_folder, final_folder,
                                    metadata_sidecars, output_template, output_mode, is_replacement)
                 VALUES ('job-2', ?1, 'https://hentaipaw.com/articles/9440002', 'completed', 2, 2,
                         NULL, NULL, ?2, NULL, ?3, NULL, NULL, 0, '{title}', 'cbz', 0)",
                rusqlite::params![
                    completed_article as i64,
                    old_archive.to_string_lossy().into_owned(),
                    root.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert schema 10 completed job");
        connection
            .execute(
                "INSERT INTO completed_history
                     (article_id, title, source_url, output_folder, output_archive,
                      slide_count, completed_at)
                 VALUES (?1, 'Schema 10 Completed', 'https://hentaipaw.com/articles/9440002',
                         NULL, ?2, 2, '2026-01-02T03:04:05Z')",
                rusqlite::params![
                    completed_article as i64,
                    old_archive.to_string_lossy().into_owned(),
                ],
            )
            .expect("insert schema 10 history");
    }

    harness.open().await;
    let settings = harness.engine().settings();
    assert_eq!(settings.download_root, root);
    assert!(!settings.metadata_sidecars);
    assert_eq!(settings.output_template, "{title}");
    assert_eq!(settings.output_mode, OutputMode::Cbz);
    assert_eq!(settings.max_concurrent_jobs, 3);
    assert_eq!(settings.max_concurrent_slides_per_job, 6);
    assert_eq!(settings.max_concurrent_requests, 10);
    assert_eq!(settings.listing_batch_pages, 37);
    assert_eq!(
        settings.proxy,
        ProxySettings {
            mode: ProxyMode::Direct,
            address: String::new(),
        }
    );

    let snapshot = harness.engine().snapshot();
    assert_eq!(snapshot.jobs.len(), 2);
    let paused = &snapshot.jobs[0];
    assert_eq!(paused.id, "job-1");
    assert_eq!(paused.article_id, paused_article);
    assert_eq!(paused.status, JobStatus::Paused);
    assert_eq!(paused.progress.completed, 1);
    assert_eq!(paused.progress.total, Some(2));
    assert_eq!(
        paused
            .metadata
            .as_ref()
            .map(|metadata| metadata.title.as_str()),
        Some("Schema 10 Paused")
    );
    let completed = &snapshot.jobs[1];
    assert_eq!(completed.id, "job-2");
    assert_eq!(completed.article_id, completed_article);
    assert_eq!(completed.status, JobStatus::Completed);
    assert_eq!(completed.progress.completed, 2);
    assert_eq!(completed.progress.total, Some(2));
    assert_eq!(
        completed.output_archive.as_deref(),
        Some(old_archive.as_path())
    );

    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read schema 10 Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].article_id, completed_article);
    assert_eq!(history[0].title, "Schema 10 Completed");
    assert_eq!(history[0].slide_count, 2);
    assert_eq!(
        history[0].output_archive.as_deref(),
        Some(old_archive.as_path())
    );

    assert!(!harness.engine().can_pause_all());
    assert!(!harness.engine().can_resume_all());
    let before_resume_all = harness.engine().snapshot();
    let after_resume_all = harness
        .engine()
        .resume_all_jobs()
        .await
        .expect("resume all is a quiet no-op for individually paused jobs");
    assert_eq!(after_resume_all, before_resume_all);
    assert_eq!(job_status(&after_resume_all, "job-1"), JobStatus::Paused);

    {
        let connection = Connection::open(harness.database_path()).expect("open migrated database");
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("read migrated schema version");
        assert_eq!(version, 11, "schema 10 database migrates to schema 11");
        let paused_by_all: bool = connection
            .query_row(
                "SELECT paused_by_all FROM jobs WHERE id = 'job-1'",
                [],
                |row| row.get(0),
            )
            .expect("read migrated pause origin");
        assert!(
            !paused_by_all,
            "a job paused before schema 11 must be treated as individually paused"
        );
    }
    harness.close().await;
}

#[tokio::test]
async fn raising_the_job_limit_starts_waiting_jobs_in_order_and_lowering_waits_for_active_jobs_to_drain(
) {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    save_job_limit(&harness, 1).await;

    let article_ids = [9_450_001u64, 9_450_002, 9_450_003, 9_450_004, 9_450_005];
    let (submitted, paths, mut gates, job_ids) = submit_gated_jobs(
        &harness,
        &article_ids,
        "Limited Job",
        "submit jobs under a limit of one",
    )
    .await;
    assert_eq!(submitted.added.len(), 5);
    assert_eq!(
        statuses(&submitted.snapshot),
        vec![
            JobStatus::Resolving,
            JobStatus::Queued,
            JobStatus::Queued,
            JobStatus::Queued,
            JobStatus::Queued,
        ]
    );
    wait_for_site_request(&harness, &paths[0]).await;

    let paused = harness
        .engine()
        .pause_job(&job_ids[1])
        .await
        .expect("pause a queued job");
    assert_eq!(job_status(&paused, &job_ids[1]), JobStatus::Paused);

    let raised = save_job_limit(&harness, 3).await;
    assert_eq!(raised.max_concurrent_jobs, 3);
    let after_raise = harness.engine().snapshot();
    assert_eq!(
        statuses(&after_raise),
        vec![
            JobStatus::Resolving,
            JobStatus::Paused,
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued,
        ],
        "raising the limit starts the next queued jobs in queue order and skips the paused job"
    );
    for path in &paths[2..4] {
        wait_for_site_request(&harness, path).await;
    }
    assert_eq!(
        request_count(&harness, &paths[1]),
        0,
        "raising the limit must not start a paused job"
    );
    assert_eq!(
        request_count(&harness, &paths[4]),
        0,
        "the fifth job must stay waiting while three jobs fill the raised limit"
    );

    let lowered = save_job_limit(&harness, 1).await;
    assert_eq!(lowered.max_concurrent_jobs, 1);
    assert_eq!(
        statuses(&harness.engine().snapshot()),
        vec![
            JobStatus::Resolving,
            JobStatus::Paused,
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued,
        ],
        "lowering the limit must not stop already active jobs"
    );

    gates[2].take().expect("C gate").release();
    let completed_c = wait_for_terminal(harness.engine(), &job_ids[2]).await;
    assert_eq!(
        completed_c.status,
        JobStatus::Completed,
        "{:?}",
        completed_c.error
    );
    let after_c = harness.engine().snapshot();
    assert_eq!(
        statuses(&after_c),
        vec![
            JobStatus::Resolving,
            JobStatus::Paused,
            JobStatus::Completed,
            JobStatus::Resolving,
            JobStatus::Queued,
        ],
        "two active jobs still exceed the lowered limit of one"
    );
    assert_eq!(request_count(&harness, &paths[4]), 0);

    gates[3].take().expect("D gate").release();
    let completed_d = wait_for_terminal(harness.engine(), &job_ids[3]).await;
    assert_eq!(
        completed_d.status,
        JobStatus::Completed,
        "{:?}",
        completed_d.error
    );
    let after_d = harness.engine().snapshot();
    assert_eq!(
        statuses(&after_d),
        vec![
            JobStatus::Resolving,
            JobStatus::Paused,
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Queued,
        ],
        "one active job still fills the lowered limit of one"
    );
    assert_eq!(request_count(&harness, &paths[4]), 0);

    gates[0].take().expect("A gate").release();
    let completed_a = wait_for_terminal(harness.engine(), &job_ids[0]).await;
    assert_eq!(
        completed_a.status,
        JobStatus::Completed,
        "{:?}",
        completed_a.error
    );
    let after_a = harness.engine().snapshot();
    assert_eq!(
        statuses(&after_a),
        vec![
            JobStatus::Completed,
            JobStatus::Paused,
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Resolving,
        ],
        "the next queued job starts once the active count falls below the lowered limit"
    );
    wait_for_site_request(&harness, &paths[4]).await;
    assert_eq!(request_count(&harness, &paths[1]), 0);

    gates[4].take().expect("E gate").release();
    let completed_e = wait_for_terminal(harness.engine(), &job_ids[4]).await;
    assert_eq!(
        completed_e.status,
        JobStatus::Completed,
        "{:?}",
        completed_e.error
    );

    let resumed = harness
        .engine()
        .resume_job(&job_ids[1])
        .await
        .expect("resume the paused job");
    assert_eq!(
        job_status(&resumed, &job_ids[1]),
        JobStatus::Resolving,
        "resuming claims the free slot directly"
    );
    wait_for_site_request(&harness, &paths[1]).await;
    gates[1].take().expect("B gate").release();
    let completed_b = wait_for_terminal(harness.engine(), &job_ids[1]).await;
    assert_eq!(
        completed_b.status,
        JobStatus::Completed,
        "{:?}",
        completed_b.error
    );
    assert_eq!(
        statuses(&harness.engine().snapshot()),
        vec![
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed,
        ]
    );
    harness.close().await;
}

#[tokio::test]
async fn restart_recovers_waiting_jobs_using_the_saved_job_limit() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    save_job_limit(&harness, 3).await;

    let article_ids = [9_450_011u64, 9_450_012, 9_450_013, 9_450_014, 9_450_015];
    let (submitted, paths, mut gates, job_ids) = submit_gated_jobs(
        &harness,
        &article_ids,
        "Recovered Job",
        "submit jobs under a limit of three",
    )
    .await;
    assert_eq!(submitted.added.len(), 5);
    assert_eq!(
        statuses(&submitted.snapshot),
        vec![
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued,
            JobStatus::Queued,
        ]
    );
    for path in &paths[..3] {
        wait_for_site_request(&harness, path).await;
    }

    harness.close().await;
    for gate in &mut gates {
        gate.take().expect("old gate").release();
    }
    for (index, path) in paths.iter().enumerate() {
        gates[index] = Some(harness.site.hold_response(path));
    }
    harness.open().await;
    assert_eq!(harness.engine().settings().max_concurrent_jobs, 3);

    let (mut tracker, mut updates) = track_snapshots(harness.engine());
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    let recovered = loop {
        let snapshot = tracker.snapshot.clone();
        if statuses(&snapshot)
            == vec![
                JobStatus::Resolving,
                JobStatus::Resolving,
                JobStatus::Resolving,
                JobStatus::Queued,
                JobStatus::Queued,
            ]
        {
            break snapshot;
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for recovery under the saved limit: {:?}",
            statuses(&tracker.snapshot)
        );
        let advanced =
            tokio::time::timeout(remaining, tracker.next(harness.engine(), &mut updates))
                .await
                .expect("timed out waiting for a recovery update");
        assert!(
            advanced,
            "engine update channel closed before recovery used the saved job limit"
        );
    };
    assert_eq!(recovered.jobs.len(), 5);
    for path in &paths[..3] {
        wait_for_condition("recovered job request under the saved limit", || {
            request_count(&harness, path) == 2
        })
        .await;
    }
    for path in &paths[3..] {
        assert_eq!(
            request_count(&harness, path),
            0,
            "recovery must leave jobs beyond the saved limit queued"
        );
    }

    for gate in &mut gates {
        gate.take().expect("recovery gate").release();
    }
    for job_id in &job_ids {
        let completed = wait_for_terminal(harness.engine(), job_id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{:?}",
            completed.error
        );
    }
    harness.close().await;
}

#[tokio::test]
async fn rejected_or_unpersisted_settings_do_not_schedule_and_a_claim_write_failure_falls_back_in_memory(
) {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    save_job_limit(&harness, 1).await;

    let article_ids = [9_450_021u64, 9_450_022, 9_450_023, 9_450_024];
    let (submitted, paths, mut gates, job_ids) =
        submit_gated_jobs(&harness, &article_ids, "Failure Job", "submit jobs").await;
    assert_eq!(submitted.added.len(), 4);
    wait_for_site_request(&harness, &paths[0]).await;
    let waiting_statuses = vec![
        JobStatus::Resolving,
        JobStatus::Queued,
        JobStatus::Queued,
        JobStatus::Queued,
    ];
    assert_eq!(statuses(&harness.engine().snapshot()), waiting_statuses);

    let mut invalid = harness.engine().settings();
    invalid.max_concurrent_jobs = 0;
    let error = harness
        .engine()
        .update_settings(invalid)
        .await
        .expect_err("an out-of-range job limit is rejected");
    assert_eq!(error.code, ErrorCode::MaxConcurrentJobsOutOfRange);
    assert_eq!(harness.engine().settings().max_concurrent_jobs, 1);
    assert_eq!(statuses(&harness.engine().snapshot()), waiting_statuses);
    for path in &paths[1..] {
        assert_eq!(request_count(&harness, path), 0);
    }

    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_settings_update BEFORE UPDATE ON settings
                 BEGIN SELECT RAISE(ABORT, 'settings update blocked'); END;",
            )
            .expect("install failing settings update trigger");
    }
    let mut unsaved = harness.engine().settings();
    unsaved.max_concurrent_jobs = 3;
    let error = harness
        .engine()
        .update_settings(unsaved)
        .await
        .expect_err("a failed settings write must return an error");
    assert_eq!(error.code, ErrorCode::StorageError);
    assert!(
        error.message.contains("settings update blocked"),
        "{}",
        error.message
    );
    assert_eq!(harness.engine().settings().max_concurrent_jobs, 1);
    assert_eq!(statuses(&harness.engine().snapshot()), waiting_statuses);
    for path in &paths[1..] {
        assert_eq!(request_count(&harness, path), 0);
    }
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute_batch("DROP TRIGGER refuse_settings_update;")
            .expect("drop failing settings update trigger");
        connection
            .execute_batch(
                "CREATE TRIGGER refuse_claim_job3 BEFORE UPDATE ON jobs
                 WHEN OLD.id = 'job-3' AND NEW.status = 'resolving'
                   AND NEW.metadata_json IS NULL
                 BEGIN SELECT RAISE(ABORT, 'claim write blocked'); END;",
            )
            .expect("install failing claim write trigger");
    }

    let saved = save_job_limit(&harness, 3).await;
    assert_eq!(saved.max_concurrent_jobs, 3);
    for path in &paths[1..3] {
        wait_for_site_request(&harness, path).await;
    }
    let after_fallback = harness.engine().snapshot();
    assert_eq!(
        statuses(&after_fallback),
        vec![
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued,
        ],
        "a failed claim write continues from memory and starts the claimed jobs"
    );
    assert_eq!(
        request_count(&harness, &paths[3]),
        0,
        "the job beyond the saved limit stays queued"
    );

    for gate in &mut gates {
        gate.take().expect("gate").release();
    }
    for job_id in &job_ids {
        let completed = wait_for_terminal(harness.engine(), job_id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{:?}",
            completed.error
        );
    }
    harness.close().await;
}

#[tokio::test]
async fn dropping_the_update_settings_future_still_starts_jobs_claimed_by_its_save() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    save_job_limit(&harness, 1).await;

    let article_ids = [9_450_031u64, 9_450_032];
    let (submitted, paths, mut gates, job_ids) =
        submit_gated_jobs(&harness, &article_ids, "Dropped Future Job", "submit jobs").await;
    assert_eq!(submitted.added.len(), 2);
    wait_for_site_request(&harness, &paths[0]).await;

    let blocker = Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold the SQLite writer lock");
    let engine = harness.engine().clone();
    let mut raised = harness.engine().settings();
    raised.max_concurrent_jobs = 2;
    let update = tokio::spawn(async move { engine.update_settings(raised).await });
    // blocking 저장이 DB 잠금을 기다리며 lifecycle guard를 쥔 뒤 future를 버린다.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !update.is_finished(),
        "the save must still be waiting for the database lock"
    );
    update.abort();
    let _ = update.await;
    blocker
        .execute_batch("ROLLBACK;")
        .expect("release the SQLite writer lock");
    drop(blocker);

    wait_for_condition("saved job limit after dropping caller", || {
        harness.engine().settings().max_concurrent_jobs == 2
    })
    .await;
    wait_for_condition("claimed job request after dropping caller", || {
        request_count(&harness, &paths[1]) == 1
    })
    .await;
    assert_eq!(
        statuses(&harness.engine().snapshot()),
        vec![JobStatus::Resolving, JobStatus::Resolving],
        "the claimed worker starts even though the update_settings future was dropped"
    );

    for gate in &mut gates {
        gate.take().expect("gate").release();
    }
    for job_id in &job_ids {
        let completed = wait_for_terminal(harness.engine(), job_id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{:?}",
            completed.error
        );
    }
    harness.close().await;
}

#[tokio::test]
async fn shutdown_during_a_settings_save_does_not_start_claimed_jobs() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    save_job_limit(&harness, 1).await;

    let article_ids = [9_450_041u64, 9_450_042];
    let (submitted, paths, mut gates, job_ids) =
        submit_gated_jobs(&harness, &article_ids, "Shutdown Save Job", "submit jobs").await;
    assert_eq!(submitted.added.len(), 2);
    wait_for_site_request(&harness, &paths[0]).await;

    let blocker = Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold the SQLite writer lock");
    let engine = harness.engine().clone();
    let mut raised = harness.engine().settings();
    raised.max_concurrent_jobs = 2;
    let update = tokio::spawn(async move { engine.update_settings(raised).await });
    // blocking 저장이 DB 잠금을 기다리며 lifecycle guard를 쥔 뒤 종료를 시작한다.
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(
        !update.is_finished(),
        "the save must still be waiting for the database lock"
    );

    let shutting_engine = harness.engine().clone();
    let (shutdown_started_tx, shutdown_started_rx) = tokio::sync::oneshot::channel::<()>();
    let shutdown_task = tokio::spawn(async move {
        let shutdown = shutting_engine.shutdown();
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
    blocker
        .execute_batch("ROLLBACK;")
        .expect("release the SQLite writer lock");
    drop(blocker);

    let updated = tokio::time::timeout(STALL_TIMEOUT, update)
        .await
        .expect("timed out waiting for the in-flight save")
        .expect("join update task")
        .expect("an in-flight settings save still returns its saved result");
    assert_eq!(updated.max_concurrent_jobs, 2);
    tokio::time::timeout(STALL_TIMEOUT, shutdown_task)
        .await
        .expect("shutdown timed out waiting for the settings save")
        .expect("join shutdown task");

    assert_eq!(harness.engine().settings().max_concurrent_jobs, 2);
    assert_eq!(
        job_status(&harness.engine().snapshot(), &job_ids[1]),
        JobStatus::Queued,
        "shutdown must prevent a settings save from claiming the waiting job"
    );
    assert_eq!(
        request_count(&harness, &paths[1]),
        0,
        "shutdown must not leave a claimed worker running"
    );
    for gate in &mut gates {
        gate.take().expect("gate").release();
    }
    harness.close().await;
}

#[tokio::test]
async fn a_saved_download_root_survives_restart_and_wins_over_the_default() {
    let mut harness = DurableHarness::start().await;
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
    let mut harness = DurableHarness::start().await;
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
    let mut harness = DurableHarness::start().await;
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
    let mut harness = DurableHarness::start().await;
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
    let mut harness = DurableHarness::start().await;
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
    let mut harness = DurableHarness::start().await;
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
    let mut harness = DurableHarness::start().await;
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
    let mut harness = DurableHarness::start_pristine().await;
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
    let mut harness = DurableHarness::start().await;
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
    let mut harness = DurableHarness::start().await;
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
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    // Slide 1만 검증된 채로 멈추는 시험이라 한 번에 한 Slide만 받는다.
    save_slide_limit(harness.engine(), 1).await;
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
    let partial = wait_for_job(harness.engine(), &old_job.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(3)
    })
    .await;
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
    let resumed = wait_for_job(harness.engine(), &old_job.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == 1
            && job.progress.total == Some(3)
    })
    .await;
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
