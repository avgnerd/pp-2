use std::path::PathBuf;
use std::time::Duration;

use rusqlite::Connection;

use crate::support::{
    submit_one_article, wait_for_terminal, DurableHarness, TestArticle, TestResponse,
    STALL_TIMEOUT, VALID_WEBP,
};
use hentaipaw_engine::{EngineError, ErrorCode, JobStatus, Settings};

fn publish_one_slide(harness: &DurableHarness, article_id: u64) {
    let slide_path = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);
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

fn unused_drive_path() -> PathBuf {
    let letter = (b'A'..=b'Z')
        .rev()
        .map(char::from)
        .find(|letter| !std::path::Path::new(&format!("{letter}:\\")).exists())
        .expect("an unused drive letter");
    PathBuf::from(format!(
        "{letter}:\\hentaipaw-missing-persisted-root-{}\\downloads",
        std::process::id()
    ))
}

fn assert_storage_error(error: &EngineError, database_path: &std::path::Path) {
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(database_path.to_string_lossy().as_ref())
    );
    let lower = error.message.to_lowercase();
    assert!(
        lower.contains("download root") && (lower.contains("absolute") || lower.contains("empty")),
        "the error should explain the damaged download root: {}",
        error.message
    );
}

#[tokio::test]
async fn rejects_damaged_persisted_job_download_roots_at_open() {
    for (index, bad_root) in ["relative-corrupt", ""].into_iter().enumerate() {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        let article_id = 9_720_000 + index as u64;
        publish_one_slide(&harness, article_id);
        let article_path = format!("/articles/{article_id}");
        let gate = harness.site.hold_response(&article_path);
        let submitted = harness
            .engine()
            .submit_text(&harness.site.url(&article_path))
            .await
            .expect("submit one Article");
        assert_eq!(submitted.added.len(), 1);
        let job_id = submitted.added[0].job_id.clone();
        wait_for_site_request(&harness, &article_path).await;
        harness.close().await;
        gate.release();

        {
            let connection = Connection::open(harness.database_path()).expect("open database");
            connection
                .execute(
                    "UPDATE jobs SET download_root = ?1 WHERE id = ?2",
                    rusqlite::params![bad_root, job_id],
                )
                .expect("damage the stored job download root");
        }
        let requests_before = harness.site.request_paths().len();
        let error = match harness.try_open().await {
            Ok(engine) => {
                let _ = engine.settings();
                panic!("a persisted job root {bad_root:?} must be rejected at open");
            }
            Err(error) => error,
        };
        assert_storage_error(&error, &harness.database_path());
        assert_eq!(
            harness.site.request_paths().len(),
            requests_before,
            "a damaged persisted job root must be rejected before any work is scheduled"
        );

        // 손상된 job root를 SQL로 고친 뒤 다시 열어 스냅샷으로 복구·완료를 확인한다.
        {
            let connection = Connection::open(harness.database_path()).expect("open database");
            connection
                .execute(
                    "UPDATE jobs SET download_root = ?1 WHERE id = ?2",
                    rusqlite::params![
                        harness.default_download_root.to_string_lossy().into_owned(),
                        job_id
                    ],
                )
                .expect("repair the stored job download root");
        }
        harness.open().await;
        let recovered = wait_for_terminal(harness.engine(), &job_id).await;
        assert_eq!(
            recovered.status,
            JobStatus::Completed,
            "{:?}",
            recovered.error
        );
        let snapshot = harness.engine().snapshot();
        assert_eq!(snapshot.jobs.len(), 1);
        assert_eq!(snapshot.jobs[0].id, job_id);
        assert_eq!(snapshot.jobs[0].article_id, article_id);
        assert_eq!(snapshot.jobs[0].status, JobStatus::Completed);
        assert_eq!(
            snapshot.jobs[0].output_folder,
            Some(harness.default_download_root.join(article_id.to_string()))
        );
        harness.close().await;
    }
}

#[tokio::test]
async fn rejects_damaged_persisted_settings_download_roots_at_open() {
    for (index, bad_root) in ["relative-corrupt", ""].into_iter().enumerate() {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        let article_id = 9_720_010 + index as u64;
        publish_one_slide(&harness, article_id);
        let article_path = format!("/articles/{article_id}");
        let gate = harness.site.hold_response(&article_path);
        let submitted = harness
            .engine()
            .submit_text(&harness.site.url(&article_path))
            .await
            .expect("submit one Article");
        let job_id = submitted.added[0].job_id.clone();
        wait_for_site_request(&harness, &article_path).await;
        harness.close().await;
        gate.release();

        {
            let connection = Connection::open(harness.database_path()).expect("open database");
            connection
                .execute(
                    "INSERT INTO settings (id, download_root) VALUES (1, ?1)
                     ON CONFLICT(id) DO UPDATE SET download_root = excluded.download_root",
                    [bad_root],
                )
                .expect("damage the stored Settings download root");
        }
        let requests_before = harness.site.request_paths().len();
        let error = match harness.try_open().await {
            Ok(engine) => {
                let _ = engine.settings();
                panic!("a persisted Settings root {bad_root:?} must be rejected at open");
            }
            Err(error) => error,
        };
        assert_storage_error(&error, &harness.database_path());
        assert_eq!(
            harness.site.request_paths().len(),
            requests_before,
            "a damaged Settings root must be rejected before any work is scheduled"
        );

        // 손상된 Settings root를 SQL로 고친 뒤 다시 열어 스냅샷으로 복구·완료를 확인한다.
        {
            let connection = Connection::open(harness.database_path()).expect("open database");
            connection
                .execute(
                    "UPDATE settings SET download_root = ?1 WHERE id = 1",
                    [harness.default_download_root.to_string_lossy().into_owned()],
                )
                .expect("repair the stored Settings download root");
        }
        harness.open().await;
        let recovered = wait_for_terminal(harness.engine(), &job_id).await;
        assert_eq!(
            recovered.status,
            JobStatus::Completed,
            "{:?}",
            recovered.error
        );
        let snapshot = harness.engine().snapshot();
        assert_eq!(snapshot.jobs.len(), 1);
        assert_eq!(snapshot.jobs[0].id, job_id);
        assert_eq!(snapshot.jobs[0].article_id, article_id);
        assert_eq!(snapshot.jobs[0].status, JobStatus::Completed);
        harness.close().await;
    }
}

#[tokio::test]
async fn open_accepts_absolute_persisted_roots_on_a_disconnected_drive() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_720_020u64;
    publish_one_slide(&harness, article_id);
    let submitted = submit_one_article(
        harness.engine(),
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let terminal = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        terminal.status,
        JobStatus::Completed,
        "{:?}",
        terminal.error
    );
    let job_id = submitted.id;
    harness.close().await;
    let disconnected = unused_drive_path();
    assert!(!disconnected.exists());
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute(
                "UPDATE jobs SET download_root = ?1 WHERE id = ?2",
                rusqlite::params![disconnected.to_string_lossy().into_owned(), job_id],
            )
            .expect("store an absolute job root on a disconnected drive");
        connection
            .execute(
                "INSERT INTO settings (id, download_root) VALUES (1, ?1)
                 ON CONFLICT(id) DO UPDATE SET download_root = excluded.download_root",
                [disconnected.to_string_lossy().into_owned()],
            )
            .expect("store an absolute Settings root on a disconnected drive");
    }
    let engine = harness
        .try_open()
        .await
        .expect("valid absolute roots must open even when their drive is disconnected");
    assert_eq!(
        engine.settings(),
        Settings {
            download_root: disconnected.clone(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
            output_mode: Default::default(),
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        }
    );
    let snapshot = engine.snapshot();
    assert_eq!(snapshot.jobs.len(), 1);
    assert_eq!(snapshot.jobs[0].id, job_id);
    assert_eq!(snapshot.jobs[0].status, JobStatus::Completed);
    assert!(!disconnected.exists());
    engine.shutdown().await;
    drop(engine);
    harness.close().await;
}

#[tokio::test]
async fn opening_a_non_sqlite_database_file_is_refused_without_modifying_it() {
    let harness = DurableHarness::start().await;
    std::fs::create_dir_all(&harness.data_root).expect("create data root");
    let database_path = harness.database_path();
    std::fs::write(&database_path, b"this is not a sqlite database")
        .expect("write a junk database file");
    let before = std::fs::read(&database_path).expect("read junk database before open");
    let error = match harness.try_open().await {
        Ok(_) => panic!("a non-SQLite file must be refused by DownloaderEngine::open"),
        Err(error) => error,
    };
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert!(
        error.message.to_lowercase().contains("not a sqlite"),
        "{}",
        error.message
    );
    assert_eq!(
        std::fs::read(&database_path).expect("read junk database after refusal"),
        before,
        "refusing a non-SQLite file must not modify it"
    );
    assert!(harness.site.request_paths().is_empty());
}
