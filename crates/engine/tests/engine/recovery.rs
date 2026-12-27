//! 계약 4절의 시작 시 복구 표, 스키마 1 이전, 지우는 범위, 접근 불가 root 시험.

use std::time::Duration;

use rusqlite::Connection;

use crate::support::{
    create_directory_junction, list_dir_sorted, open_handle_blocking_rename,
    open_handle_denying_read, request_count, slide_facts, staging_folder, stored_paths,
    stored_progress, submit_one_article, wait_for_condition, wait_for_job, wait_for_terminal,
    DurableHarness, TestArticle, TestResponse, VALID_WEBP,
};
use hentaipaw_engine::{ClearanceOutcome, ErrorCode, JobProgress, JobStatus};

fn publish_article(harness: &DurableHarness, article_id: u64, slide_count: u32) -> Vec<String> {
    let mut article = TestArticle::new(article_id);
    let mut paths = Vec::new();
    for number in 1..=slide_count {
        let path = format!("/cdn/{article_id}/{number}.webp");
        harness
            .site
            .serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        article.slide_urls.push(harness.site.url(&path));
        paths.push(path);
    }
    harness.site.publish(&article);
    paths
}

fn article_url(harness: &DurableHarness, article_id: u64) -> String {
    harness.site.url(&format!("/articles/{article_id}"))
}

fn final_folder(harness: &DurableHarness, article_id: u64) -> std::path::PathBuf {
    harness.default_download_root.join(article_id.to_string())
}

/// `verified`번째 Slide까지 검증 기록을 남긴 채 작업을 중단하고 gate를 푼다.
async fn stop_with_verified_slides(
    harness: &mut DurableHarness,
    article_id: u64,
    slide_count: u32,
    verified: u32,
) -> (String, Vec<String>) {
    assert!(verified < slide_count);
    let paths = publish_article(harness, article_id, slide_count);
    let gate = harness.site.hold_response(&paths[verified as usize]);
    let submitted = submit_one_article(harness.engine(), &article_url(harness, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: verified,
                    total: Some(slide_count),
                }
    })
    .await;
    // 진행률만 보고 종료하지 않는다. 다음 Slide 요청이 실제로 응답을 기다리고
    // 있는 것을 본 뒤 엔진을 닫는다.
    wait_for_condition("다음 Slide 요청 도착", || {
        request_count(&harness.site, &paths[verified as usize]) >= 1
    })
    .await;
    harness.close().await;
    gate.release();
    (submitted.id, paths)
}

fn install_trigger(harness: &DurableHarness, sql: &str) {
    let connection = Connection::open(harness.database_path()).expect("open database");
    connection
        .execute_batch(sql)
        .expect("install SQLite trigger");
}

fn drop_trigger(harness: &DurableHarness, name: &str) {
    let connection = Connection::open(harness.database_path()).expect("open database");
    connection
        .execute_batch(&format!("DROP TRIGGER {name};"))
        .expect("drop SQLite trigger");
}

/// 최종 폴더 공개까지는 끝났지만 완료 기록 트랜잭션은 거부되어 DB 행이
/// 미완료로 남은 상태를 만든다. trigger를 정리한 뒤 호출자에게 돌려준다.
async fn publish_disk_but_block_completion_record(
    harness: &DurableHarness,
    article_id: u64,
    slide_count: u32,
) -> (String, Vec<String>) {
    install_trigger(
        harness,
        "CREATE TRIGGER refuse_job1_terminal BEFORE UPDATE ON jobs
         WHEN OLD.id = 'job-1' AND NEW.status IN ('completed', 'failed')
         BEGIN SELECT RAISE(ABORT, 'final state blocked'); END;",
    );
    let paths = publish_article(harness, article_id, slide_count);
    let submitted = submit_one_article(harness.engine(), &article_url(harness, article_id)).await;
    let failed = wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Failed
            && job.error.as_ref().map(|error| error.code) == Some(ErrorCode::StorageError)
    })
    .await;
    assert!(
        failed.output_folder.is_none(),
        "실패한 Download Job의 outputFolder는 null이어야 한다"
    );
    let folder = final_folder(harness, article_id);
    wait_for_condition("최종 폴더 공개", || {
        (1..=slide_count).all(|number| folder.join(format!("{number:03}.webp")).is_file())
    })
    .await;
    drop_trigger(harness, "refuse_job1_terminal");
    (submitted.id, paths)
}

const SCHEMA_V1: &str = r#"
CREATE TABLE jobs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    article_id INTEGER NOT NULL,
    source_url TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'resolving', 'downloading', 'completed', 'failed')),
    progress_completed INTEGER NOT NULL DEFAULT 0 CHECK (progress_completed >= 0),
    progress_total INTEGER CHECK (progress_total IS NULL OR progress_total >= 0),
    metadata_json TEXT,
    output_folder TEXT,
    error_json TEXT,
    download_root TEXT NOT NULL
);
CREATE INDEX jobs_article_id ON jobs (article_id);
CREATE TABLE settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    download_root TEXT NOT NULL
);
CREATE TABLE completed_history (
    article_id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    source_url TEXT NOT NULL,
    output_folder TEXT NOT NULL,
    slide_count INTEGER NOT NULL CHECK (slide_count >= 0),
    completed_at TEXT NOT NULL
);
PRAGMA user_version = 1;
"#;

#[tokio::test]
async fn an_unfinished_job_without_a_slide_sequence_resolves_from_scratch() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_001u64;
    let paths = publish_article(&harness, article_id, 2);
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let viewer_gate = harness.site.hold_response(&viewer_path);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    wait_for_condition("Article 처리 뒤 viewer 요청", || {
        request_count(&harness.site, &viewer_path) == 1
    })
    .await;
    assert_eq!(
        stored_paths(&harness.database_path(), &submitted.id).0,
        None,
        "Slide Sequence를 읽기 전에는 staging 경로가 없어야 한다"
    );
    assert!(
        !harness.default_download_root.exists(),
        "Slide Sequence를 읽기 전에는 download root도 만들지 않는다"
    );
    harness.close().await;
    viewer_gate.release();

    harness.open().await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}"),),
        2,
        "Slide Sequence가 없으면 Article을 처음부터 다시 요청한다"
    );
    assert_eq!(
        request_count(&harness.site, &viewer_path),
        2,
        "Slide Sequence가 없으면 viewer 문서도 처음부터 다시 요청한다"
    );
    for path in &paths {
        assert_eq!(request_count(&harness.site, path), 1);
    }
    let folder = completed.output_folder.expect("completed output folder");
    assert_eq!(folder, final_folder(&harness, article_id));
    assert_eq!(list_dir_sorted(&folder), vec!["001.webp", "002.webp"]);
    harness.close().await;
}

#[tokio::test]
async fn a_schema_one_unfinished_job_starts_from_scratch_and_clears_its_output_folder() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    let article_id = 9_610_002u64;
    let paths = publish_article(&harness, article_id, 2);
    let old_root = harness.default_download_root.clone();
    let old_folder = final_folder(&harness, article_id);
    std::fs::create_dir_all(&old_folder).expect("create legacy output folder");
    std::fs::write(old_folder.join("001.webp"), b"legacy partial slide")
        .expect("write legacy partial slide");
    std::fs::write(old_folder.join("keep.txt"), b"legacy unrelated file")
        .expect("write legacy unrelated file");

    std::fs::create_dir_all(&harness.data_root).expect("create legacy data root");
    {
        let connection = Connection::open(harness.database_path()).expect("open v1 database");
        connection
            .execute_batch(SCHEMA_V1)
            .expect("create schema version 1");
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                   progress_total, metadata_json, output_folder, error_json,
                                   download_root)
                 VALUES ('job-1', ?1, ?2, 'downloading', 1, 2, NULL, ?3, NULL, ?4)",
                rusqlite::params![
                    article_id as i64,
                    article_url(&harness, article_id),
                    old_folder.to_string_lossy().into_owned(),
                    old_root.to_string_lossy().into_owned()
                ],
            )
            .expect("insert legacy unfinished job");
    }

    let article_path = format!("/articles/{article_id}");
    let article_gate = harness.site.hold_response(&article_path);
    harness.open().await;
    let recovering = wait_for_job(harness.engine(), "job-1", |job| {
        job.status == JobStatus::Resolving
            && job.progress == JobProgress::default()
            && job.output_folder.is_none()
    })
    .await;
    assert!(
        recovering.output_folder.is_none(),
        "스키마 1 미완료 작업의 outputFolder는 복구 때 비워야 한다"
    );
    assert_eq!(recovering.progress, JobProgress::default());
    article_gate.release();
    let completed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let next = old_root.join(format!("{article_id} (2)"));
    assert_eq!(completed.output_folder.as_deref(), Some(next.as_path()));
    assert_eq!(
        list_dir_sorted(&old_folder),
        vec!["001.webp", "keep.txt"],
        "이전 버전이 남긴 최종 위치의 파일은 건드리지 않는다"
    );
    assert_eq!(
        std::fs::read(old_folder.join("001.webp")).expect("read legacy partial slide"),
        b"legacy partial slide"
    );
    assert_eq!(
        std::fs::read(old_folder.join("keep.txt")).expect("read legacy unrelated file"),
        b"legacy unrelated file"
    );
    assert_eq!(list_dir_sorted(&next), vec!["001.webp", "002.webp"]);
    assert_eq!(request_count(&harness.site, &article_path), 1);
    assert_eq!(
        request_count(
            &harness.site,
            &format!("/viewer?articleId={article_id}&page=1")
        ),
        1
    );
    for path in &paths {
        assert_eq!(request_count(&harness.site, path), 1);
    }
    harness.close().await;
}

#[tokio::test]
async fn resumes_from_the_recorded_sequence_and_keeps_verified_slides() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_101u64;
    let (_, paths) = stop_with_verified_slides(&mut harness, article_id, 3, 1).await;
    let old_staging = staging_folder(&harness.database_path(), "job-1");
    assert!(old_staging.join("001.webp").is_file());
    let gate = harness.site.hold_response(&paths[1]);
    harness.open().await;
    let resumed = wait_for_job(harness.engine(), "job-1", |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(3),
                }
            && job.output_folder.is_none()
    })
    .await;
    assert_eq!(resumed.progress.completed, 1);
    assert_eq!(
        staging_folder(&harness.database_path(), "job-1"),
        old_staging,
        "검증된 Slide가 있으면 기록된 staging을 이어서 쓴다"
    );
    wait_for_condition("검증되지 않은 Slide 2 요청", || {
        request_count(&harness.site, &paths[1]) >= 2
    })
    .await;
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1,
        "저장된 Slide Sequence가 있으면 Article을 다시 요청하지 않는다"
    );
    assert_eq!(
        request_count(
            &harness.site,
            &format!("/viewer?articleId={article_id}&page=1")
        ),
        1,
        "저장된 Slide Sequence가 있으면 viewer 문서를 다시 요청하지 않는다"
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[2]), 0);
    assert!(!final_folder(&harness, article_id).exists());
    gate.release();
    let completed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[1]), 2);
    assert_eq!(request_count(&harness.site, &paths[2]), 1);
    let folder = completed.output_folder.expect("output folder");
    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.webp", "003.webp"]
    );
    for name in ["001.webp", "002.webp", "003.webp"] {
        assert_eq!(
            std::fs::read(folder.join(name)).expect("read published Slide"),
            VALID_WEBP
        );
    }
    harness.close().await;
}

#[tokio::test]
async fn recovery_rechecks_crc32_size_and_deletes_only_owned_files() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_102u64;
    let (_, paths) = stop_with_verified_slides(&mut harness, article_id, 3, 1).await;
    let staging = staging_folder(&harness.database_path(), "job-1");

    // 검증된 Slide 1을 같은 크기로 훼손해 CRC-32 재확인이 필요하게 한다.
    let mut corrupted = std::fs::read(staging.join("001.webp")).expect("read verified Slide");
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xff;
    std::fs::write(staging.join("001.webp"), &corrupted).expect("corrupt verified Slide");
    // 모르는 파일은 지우면 안 되고, .part와 검증 기록 없는 파일은 정리 대상이다.
    std::fs::write(staging.join("notes.txt"), b"unknown file stays").expect("write unknown file");
    std::fs::write(staging.join("002.webp.part"), b"stale part").expect("write stale part");
    std::fs::write(staging.join("003.webp"), b"unverified junk").expect("write unverified slide");

    harness.open().await;
    let completed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        request_count(&harness.site, &paths[0]),
        2,
        "CRC-32가 다른 Slide 1은 다시 내려받아야 한다"
    );
    assert_eq!(request_count(&harness.site, &paths[1]), 2);
    assert_eq!(request_count(&harness.site, &paths[2]), 1);
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1
    );
    let folder = completed.output_folder.expect("output folder");
    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.webp", "003.webp", "notes.txt"]
    );
    for name in ["001.webp", "002.webp", "003.webp"] {
        assert_eq!(
            std::fs::read(folder.join(name)).expect("read published Slide"),
            VALID_WEBP,
            "{name} must match the original Slide bytes"
        );
    }
    assert_eq!(
        std::fs::read(folder.join("notes.txt")).expect("read unknown file"),
        b"unknown file stays",
        "staging 안의 모르는 파일은 지우지 않는다"
    );
    assert!(
        !folder.join("002.webp.part").exists(),
        "이 작업의 .part 파일은 정리한다"
    );
    let facts = slide_facts(&harness.database_path(), "job-1");
    for fact in &facts {
        assert_eq!(fact.byte_count, Some(VALID_WEBP.len() as u64));
        assert_eq!(fact.crc32, Some(0xe2b4_8d03));
    }
    assert!(!staging.exists());
    harness.close().await;
}

#[tokio::test]
async fn a_recorded_final_path_with_staging_republishes_after_rechoosing_a_name() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_103u64;
    let (_, paths) = stop_with_verified_slides(&mut harness, article_id, 2, 1).await;
    let recorded_final = final_folder(&harness, article_id);
    std::fs::write(&recorded_final, b"appeared after recording").expect("create competing target");
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        connection
            .execute(
                "UPDATE jobs SET final_folder = ?1 WHERE id = 'job-1'",
                [recorded_final.to_string_lossy().into_owned()],
            )
            .expect("record final path");
    }
    let staging = staging_folder(&harness.database_path(), "job-1");

    harness.open().await;
    let completed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let next = harness
        .default_download_root
        .join(format!("{article_id} (2)"));
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(next.as_path()),
        "기록된 최종 경로가 있어도 이름을 다시 고른다"
    );
    assert_eq!(
        stored_paths(&harness.database_path(), "job-1").1.as_deref(),
        Some(next.as_path())
    );
    assert_eq!(
        std::fs::read(&recorded_final).expect("read competing target"),
        b"appeared after recording"
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[1]), 2);
    assert_eq!(list_dir_sorted(&next), vec!["001.webp", "002.webp"]);
    assert!(!staging.exists());
    harness.close().await;
}

#[tokio::test]
async fn a_matching_final_folder_without_staging_completes_without_network_requests() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_104u64;
    let (_, paths) = publish_disk_but_block_completion_record(&harness, article_id, 2).await;
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    assert_eq!(request_count(&harness.site, &article_path), 1);
    assert_eq!(request_count(&harness.site, &viewer_path), 1);
    for path in &paths {
        assert_eq!(request_count(&harness.site, path), 1);
    }
    let requests_before = harness.site.request_paths().len();
    let folder = final_folder(&harness, article_id);
    assert_eq!(list_dir_sorted(&folder), vec!["001.webp", "002.webp"]);
    let recorded_staging = staging_folder(&harness.database_path(), "job-1");
    assert!(recorded_staging.starts_with(harness.default_download_root.join(".hentaipaw-staging")));
    assert!(
        !recorded_staging.exists(),
        "기록된 staging 경로는 남아 있지만 실제 폴더는 이미 최종 위치로 옮겨졌다"
    );
    harness.close().await;

    harness.open().await;
    let completed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before,
        "최종 폴더가 크기와 CRC-32까지 맞으면 네트워크 요청 없이 완료 기록만 한다"
    );
    assert_eq!(completed.output_folder.as_deref(), Some(folder.as_path()));
    assert_eq!(
        completed.progress,
        JobProgress {
            completed: 2,
            total: Some(2),
        }
    );
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].output_folder, folder);
    assert_eq!(history[0].slide_count, 2);
    let staging_parent = harness.default_download_root.join(".hentaipaw-staging");
    wait_for_condition("완료 기록 뒤 빈 staging 부모 정리", || {
        !staging_parent.exists()
    })
    .await;
    harness.close().await;
}

#[tokio::test]
async fn a_temporarily_unreadable_final_slide_fails_with_io_error_and_keeps_records() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_108u64;
    let (_, _) = publish_disk_but_block_completion_record(&harness, article_id, 2).await;
    let requests_before = harness.site.request_paths().len();
    let folder = final_folder(&harness, article_id);
    let recorded_staging = staging_folder(&harness.database_path(), "job-1");
    assert!(!recorded_staging.exists());
    let facts_before = slide_facts(&harness.database_path(), "job-1");
    harness.close().await;

    // 공개된 최종 폴더의 Slide 2를 공유 없이 열어 둔다. 파일 속성 조회는 되지만
    // 내용을 읽는 열기는 Windows 공유 위반으로 실패한다.
    let locked_slide = folder.join("002.webp");
    let handle = open_handle_denying_read(&locked_slide);
    harness.open().await;
    let failed = wait_for_terminal(harness.engine(), "job-1").await;

    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(locked_slide.to_string_lossy().as_ref()),
        "읽지 못한 최종 폴더 Slide 경로를 실어야 한다"
    );
    assert_eq!(error.slide_index, Some(2));
    assert!(
        failed.output_folder.is_none(),
        "실패한 Download Job의 outputFolder는 null이어야 한다"
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before,
        "일시적인 읽기 오류를 불일치로 보고 다시 받으면 안 된다"
    );
    let next = harness
        .default_download_root
        .join(format!("{article_id} (2)"));
    assert!(
        !next.exists(),
        "읽기 오류로 다음 이름의 최종 폴더를 만들면 안 된다"
    );
    assert_eq!(
        list_dir_sorted(&harness.default_download_root),
        vec![".hentaipaw-staging".to_string(), article_id.to_string()],
        "최종 폴더와 완료 기록 전이라 남아 있는 빈 staging 부모만 있어야 한다"
    );
    let facts_after = slide_facts(&harness.database_path(), "job-1");
    assert_eq!(facts_after, facts_before, "검증 기록을 그대로 남겨야 한다");
    let (staging_after, final_after) = stored_paths(&harness.database_path(), "job-1");
    assert_eq!(
        staging_after,
        Some(recorded_staging),
        "기록된 staging 경로를 바꾸면 안 된다"
    );
    assert_eq!(
        final_after.as_deref(),
        Some(folder.as_path()),
        "기록된 최종 경로를 지우면 안 된다"
    );
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 2,
            total: Some(2),
        }
    );
    assert_eq!(list_dir_sorted(&folder), vec!["001.webp", "002.webp"]);
    assert_eq!(
        std::fs::read(folder.join("001.webp")).expect("read final Slide 1"),
        VALID_WEBP
    );
    drop(handle);
    harness.close().await;
}

#[tokio::test]
async fn missing_staging_clears_verification_and_redownloads_into_a_new_staging() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_105u64;
    let (_, paths) = stop_with_verified_slides(&mut harness, article_id, 3, 1).await;
    let old_staging = staging_folder(&harness.database_path(), "job-1");
    std::fs::remove_dir_all(&old_staging).expect("delete recorded staging folder");
    std::fs::write(
        harness.default_download_root.join("keep.txt"),
        b"unrelated root file",
    )
    .expect("write unrelated root file");

    let gate = harness.site.hold_response(&paths[0]);
    harness.open().await;
    let restarted = wait_for_job(harness.engine(), "job-1", |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 0,
                    total: Some(3),
                }
            && job.output_folder.is_none()
    })
    .await;
    wait_for_condition("새 staging에서 첫 Slide 요청 도착", || {
        request_count(&harness.site, &paths[0]) >= 2
    })
    .await;
    assert_eq!(
        restarted.progress.completed, 0,
        "staging이 없으면 검증 기록을 지우고 처음부터 다시 받는다"
    );
    let new_staging = staging_folder(&harness.database_path(), "job-1");
    assert_ne!(new_staging, old_staging, "새 staging 경로를 골라야 한다");
    assert!(new_staging.starts_with(harness.default_download_root.join(".hentaipaw-staging")));
    assert!(!old_staging.exists());
    let facts = slide_facts(&harness.database_path(), "job-1");
    assert!(facts
        .iter()
        .all(|fact| fact.byte_count.is_none() && fact.crc32.is_none()));
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1
    );
    assert_eq!(
        request_count(
            &harness.site,
            &format!("/viewer?articleId={article_id}&page=1")
        ),
        1,
        "저장된 Slide Sequence로 다시 받으므로 문서를 다시 요청하지 않는다"
    );
    gate.release();
    let completed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 2);
    assert_eq!(request_count(&harness.site, &paths[1]), 2);
    assert_eq!(request_count(&harness.site, &paths[2]), 1);
    let folder = completed.output_folder.expect("output folder");
    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.webp", "003.webp"]
    );
    assert_eq!(
        std::fs::read(harness.default_download_root.join("keep.txt"))
            .expect("read unrelated root file"),
        b"unrelated root file"
    );
    assert!(!new_staging.exists());
    wait_for_condition("완료 기록 뒤 빈 staging 부모 정리", || {
        !harness
            .default_download_root
            .join(".hentaipaw-staging")
            .exists()
    })
    .await;
    harness.close().await;
}

#[tokio::test]
async fn a_same_size_corrupted_final_slide_is_left_untouched_and_republished_under_the_next_name() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_106u64;
    let (_, paths) = publish_disk_but_block_completion_record(&harness, article_id, 2).await;
    let old_folder = final_folder(&harness, article_id);
    std::fs::write(old_folder.join("keep.txt"), b"old final unrelated file")
        .expect("write old final unrelated file");
    let mut corrupted =
        std::fs::read(old_folder.join("001.webp")).expect("read final Slide to corrupt");
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xff;
    assert_eq!(
        corrupted.len(),
        VALID_WEBP.len(),
        "크기는 같고 CRC-32만 다르게 훼손한다"
    );
    std::fs::write(old_folder.join("001.webp"), &corrupted)
        .expect("corrupt old final Slide with the same size");
    harness.close().await;

    harness.open().await;
    let completed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let next = harness
        .default_download_root
        .join(format!("{article_id} (2)"));
    assert_eq!(completed.output_folder.as_deref(), Some(next.as_path()));
    assert_eq!(
        list_dir_sorted(&old_folder),
        vec!["001.webp", "002.webp", "keep.txt"],
        "최종 경로에 있던 것은 지우거나 고치지 않는다"
    );
    assert_eq!(
        std::fs::read(old_folder.join("001.webp")).expect("read old final Slide"),
        corrupted
    );
    assert_eq!(
        std::fs::read(old_folder.join("keep.txt")).expect("read old final unrelated file"),
        b"old final unrelated file"
    );
    assert_eq!(list_dir_sorted(&next), vec!["001.webp", "002.webp"]);
    for name in ["001.webp", "002.webp"] {
        assert_eq!(
            std::fs::read(next.join(name)).expect("read republished Slide"),
            VALID_WEBP
        );
    }
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1
    );
    assert_eq!(
        request_count(
            &harness.site,
            &format!("/viewer?articleId={article_id}&page=1")
        ),
        1
    );
    for path in &paths {
        assert_eq!(request_count(&harness.site, path), 2);
    }
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].output_folder, next);
    harness.close().await;
}

#[tokio::test]
async fn an_inaccessible_download_root_fails_with_io_error_and_keeps_verification_records() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_107u64;
    let (_, _) = stop_with_verified_slides(&mut harness, article_id, 3, 2).await;
    let old_root = harness.default_download_root.clone();
    let old_staging = staging_folder(&harness.database_path(), "job-1");
    let detached = old_root.with_file_name("downloads-detached");
    std::fs::rename(&old_root, &detached).expect("detach the download root");
    assert!(!old_root.exists());

    harness.open().await;
    let failed = tokio::time::timeout(
        Duration::from_secs(15),
        wait_for_terminal(harness.engine(), "job-1"),
    )
    .await
    .expect("접근할 수 없는 download root는 io_error로 실패해야 한다");
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(old_root.to_string_lossy().as_ref()),
        "실패한 download root 경로를 실어야 한다"
    );
    assert_eq!(error.slide_index, None);
    assert!(
        failed.output_folder.is_none(),
        "실패한 Download Job의 outputFolder는 null이어야 한다"
    );
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 2,
            total: Some(3),
        },
        "복구한 진행률은 검증된 Slide 수에서 이어진다"
    );
    let facts = slide_facts(&harness.database_path(), "job-1");
    assert_eq!(facts[0].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(facts[0].crc32, Some(0xe2b4_8d03));
    assert_eq!(facts[1].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(facts[1].crc32, Some(0xe2b4_8d03));
    assert_eq!((facts[2].byte_count, facts[2].crc32), (None, None));
    assert_eq!(
        staging_folder(&harness.database_path(), "job-1"),
        old_staging,
        "기록된 staging 경로를 바꾸면 안 된다"
    );
    assert!(
        !old_root.exists(),
        "접근할 수 없는 root를 새로 만들면 안 된다"
    );
    let relative_staging = old_staging
        .strip_prefix(&old_root)
        .expect("staging under download root");
    assert!(
        detached.join(relative_staging).join("001.webp").is_file(),
        "staging 파일을 지우면 안 된다"
    );
    assert!(
        detached.join(relative_staging).join("002.webp").is_file(),
        "검증된 Slide 파일을 지우면 안 된다"
    );
    harness.close().await;
    std::fs::rename(&detached, &old_root).expect("reattach the download root for cleanup");
}

#[tokio::test]
async fn recovery_rejects_recorded_staging_folders_that_are_not_owned_by_the_job() {
    #[derive(Clone, Copy)]
    enum BadStaging {
        WrongParent,
        WrongPrefix,
        Nested,
    }
    for (case_index, case) in [
        BadStaging::WrongParent,
        BadStaging::WrongPrefix,
        BadStaging::Nested,
    ]
    .into_iter()
    .enumerate()
    {
        let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
        harness.open().await;
        let article_id = 9_610_201 + case_index as u64;
        let (_, _) = stop_with_verified_slides(&mut harness, article_id, 3, 1).await;
        let recorded_staging = staging_folder(&harness.database_path(), "job-1");
        let root = harness.default_download_root.clone();
        let tampered = match case {
            BadStaging::WrongParent => root.join("other-staging").join("job-1-x"),
            BadStaging::WrongPrefix => root.join(".hentaipaw-staging").join("other-job-x"),
            BadStaging::Nested => root
                .join(".hentaipaw-staging")
                .join("nested")
                .join("job-1-x"),
        };
        std::fs::create_dir_all(&tampered).expect("create tampered staging folder");
        std::fs::write(tampered.join("001.webp"), VALID_WEBP).expect("write valid looking Slide");
        std::fs::write(tampered.join("keep.txt"), b"do not touch").expect("write sentinel");
        {
            let connection = Connection::open(harness.database_path()).expect("open database");
            connection
                .execute(
                    "UPDATE jobs SET staging_folder = ?1 WHERE id = 'job-1'",
                    rusqlite::params![tampered.to_string_lossy().into_owned()],
                )
                .expect("tamper the recorded staging path");
        }
        let facts_before = slide_facts(&harness.database_path(), "job-1");
        let requests_before = harness.site.request_paths().len();

        harness.open().await;
        let failed = wait_for_terminal(harness.engine(), "job-1").await;
        assert_eq!(failed.status, JobStatus::Failed, "case {case_index}");
        let error = failed.error.expect("explicit storage_error");
        assert_eq!(
            error.code,
            ErrorCode::StorageError,
            "case {case_index}: {error:?}"
        );
        assert!(failed.output_folder.is_none());
        assert_eq!(
            harness.site.request_paths().len(),
            requests_before,
            "case {case_index}: 소유권이 없는 staging으로 복구를 시작하면 안 된다"
        );
        assert_eq!(
            slide_facts(&harness.database_path(), "job-1"),
            facts_before,
            "case {case_index}: 검증 기록은 그대로 남아야 한다"
        );
        assert_eq!(
            stored_paths(&harness.database_path(), "job-1").0,
            Some(tampered.clone()),
            "case {case_index}: 기록된 staging 경로를 바꾸면 안 된다"
        );
        assert_eq!(
            list_dir_sorted(&tampered),
            vec!["001.webp", "keep.txt"],
            "case {case_index}: 소유권이 없는 폴더를 건드리면 안 된다"
        );
        assert_eq!(
            std::fs::read(tampered.join("001.webp")).expect("read tampered Slide"),
            VALID_WEBP
        );
        assert_eq!(
            std::fs::read(tampered.join("keep.txt")).expect("read sentinel"),
            b"do not touch"
        );
        assert_eq!(
            list_dir_sorted(&recorded_staging),
            vec!["001.webp"],
            "case {case_index}: 원래 staging도 그대로여야 한다"
        );
        assert!(
            !final_folder(&harness, article_id).exists(),
            "case {case_index}"
        );
        {
            let connection = Connection::open(harness.database_path()).expect("open database");
            connection
                .execute(
                    "UPDATE jobs SET staging_folder = ?1 WHERE id = 'job-1'",
                    rusqlite::params![recorded_staging.to_string_lossy().into_owned()],
                )
                .expect("restore the recorded staging path");
        }
        harness.close().await;
    }
}

#[tokio::test]
async fn recovery_rejects_recorded_final_folders_that_are_not_owned_by_the_job() {
    #[derive(Clone, Copy)]
    enum BadFinal {
        NumberedOne,
        OutsideRoot,
    }
    for (case_index, case) in [BadFinal::NumberedOne, BadFinal::OutsideRoot]
        .into_iter()
        .enumerate()
    {
        let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
        harness.open().await;
        let article_id = 9_610_220 + case_index as u64;
        let (_, _) = publish_disk_but_block_completion_record(&harness, article_id, 2).await;
        let valid = final_folder(&harness, article_id);
        let tampered = match case {
            BadFinal::NumberedOne => harness
                .default_download_root
                .join(format!("{article_id} (1)")),
            BadFinal::OutsideRoot => harness
                .default_download_root
                .with_file_name("outside-final"),
        };
        std::fs::rename(&valid, &tampered).expect("move published folder to unowned path");
        {
            let connection = Connection::open(harness.database_path()).expect("open database");
            connection
                .execute(
                    "UPDATE jobs SET final_folder = ?1 WHERE id = 'job-1'",
                    rusqlite::params![tampered.to_string_lossy().into_owned()],
                )
                .expect("tamper the recorded final path");
        }
        let facts_before = slide_facts(&harness.database_path(), "job-1");
        let requests_before = harness.site.request_paths().len();
        harness.close().await;

        harness.open().await;
        let failed = wait_for_terminal(harness.engine(), "job-1").await;
        assert_eq!(failed.status, JobStatus::Failed, "case {case_index}");
        let error = failed.error.expect("explicit storage_error");
        assert_eq!(
            error.code,
            ErrorCode::StorageError,
            "case {case_index}: {error:?}"
        );
        assert!(failed.output_folder.is_none());
        assert_eq!(
            harness.site.request_paths().len(),
            requests_before,
            "case {case_index}: 소유권이 없는 최종 폴더로 복구를 시작하면 안 된다"
        );
        assert_eq!(
            slide_facts(&harness.database_path(), "job-1"),
            facts_before,
            "case {case_index}: 검증 기록은 그대로 남아야 한다"
        );
        assert_eq!(
            stored_paths(&harness.database_path(), "job-1").1,
            Some(tampered.clone()),
            "case {case_index}: 기록된 최종 경로를 바꾸면 안 된다"
        );
        assert_eq!(
            list_dir_sorted(&tampered),
            vec!["001.webp", "002.webp"],
            "case {case_index}: 소유권이 없는 최종 폴더를 건드리면 안 된다"
        );
        assert_eq!(
            std::fs::read(tampered.join("001.webp")).expect("read Slide 1"),
            VALID_WEBP
        );
        assert_eq!(
            std::fs::read(tampered.join("002.webp")).expect("read Slide 2"),
            VALID_WEBP
        );
        assert!(
            !harness
                .default_download_root
                .join(format!("{article_id} (2)"))
                .exists(),
            "case {case_index}: 소유권이 없는 경로를 대신할 새 폴더를 만들면 안 된다"
        );
        harness.close().await;
    }
}

#[tokio::test]
async fn recovery_refuses_a_staging_folder_that_is_a_junction() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_230u64;
    let (_, _) = stop_with_verified_slides(&mut harness, article_id, 3, 1).await;
    let recorded_staging = staging_folder(&harness.database_path(), "job-1");
    let target = harness
        .default_download_root
        .with_file_name("recovery-junction-target");
    std::fs::rename(&recorded_staging, &target).expect("move staging aside");
    create_directory_junction(&recorded_staging, &target);
    let facts_before = slide_facts(&harness.database_path(), "job-1");
    let requests_before = harness.site.request_paths().len();

    harness.open().await;
    let failed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(recorded_staging.to_string_lossy().as_ref()),
        "junction인 staging 폴더 경로를 실어야 한다"
    );
    assert!(failed.output_folder.is_none());
    assert_eq!(harness.site.request_paths().len(), requests_before);
    assert_eq!(slide_facts(&harness.database_path(), "job-1"), facts_before);
    assert_eq!(
        stored_paths(&harness.database_path(), "job-1").0,
        Some(recorded_staging.clone())
    );
    assert_eq!(
        list_dir_sorted(&target),
        vec!["001.webp"],
        "junction 대상의 파일을 지우거나 쓰면 안 된다"
    );
    assert!(
        std::fs::symlink_metadata(&recorded_staging)
            .expect("inspect junction")
            .file_type()
            .is_symlink(),
        "junction 자체는 지우지 않는다"
    );
    assert!(!final_folder(&harness, article_id).exists());

    std::fs::remove_dir(&recorded_staging).expect("remove junction before cleanup");
    harness.close().await;
}

#[tokio::test]
async fn recovery_refuses_a_staging_parent_that_is_a_junction_without_resetting_records() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_231u64;
    let (_, _) = stop_with_verified_slides(&mut harness, article_id, 3, 1).await;
    let staging_parent = harness.default_download_root.join(".hentaipaw-staging");
    let recorded_staging = staging_folder(&harness.database_path(), "job-1");
    let saved = harness
        .default_download_root
        .with_file_name("saved-staging-parent");
    std::fs::rename(&staging_parent, &saved).expect("move staging parent aside");
    let target = harness
        .default_download_root
        .with_file_name("recovery-parent-junction-target");
    std::fs::create_dir_all(&target).expect("create junction target");
    create_directory_junction(&staging_parent, &target);
    let facts_before = slide_facts(&harness.database_path(), "job-1");
    let requests_before = harness.site.request_paths().len();

    harness.open().await;
    let failed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(staging_parent.to_string_lossy().as_ref()),
        "junction인 staging 부모 경로를 실어야 한다"
    );
    assert!(failed.output_folder.is_none());
    assert_eq!(harness.site.request_paths().len(), requests_before);
    assert_eq!(
        slide_facts(&harness.database_path(), "job-1"),
        facts_before,
        "junction 부모에서 기록을 지우면 안 된다"
    );
    assert_eq!(
        stored_paths(&harness.database_path(), "job-1").0,
        Some(recorded_staging.clone()),
        "새 staging 경로로 기록을 바꾸면 안 된다"
    );
    assert!(
        list_dir_sorted(&target).is_empty(),
        "junction 대상 안에 새 staging을 만들면 안 된다"
    );
    let saved_staging = saved.join(
        recorded_staging
            .file_name()
            .expect("recorded staging has a file name"),
    );
    assert!(
        saved_staging.join("001.webp").is_file(),
        "옮겨 둔 원래 staging은 그대로여야 한다"
    );
    assert!(
        std::fs::symlink_metadata(&staging_parent)
            .expect("inspect junction")
            .file_type()
            .is_symlink(),
        "junction 자체는 지우지 않는다"
    );

    std::fs::remove_dir(&staging_parent).expect("remove junction before cleanup");
    harness.close().await;
}

#[tokio::test]
async fn recovery_fails_only_the_job_when_job_slides_rows_do_not_match_the_recorded_total() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_240u64;
    let (_, _) = stop_with_verified_slides(&mut harness, article_id, 3, 1).await;
    let staging = staging_folder(&harness.database_path(), "job-1");
    let facts_before = slide_facts(&harness.database_path(), "job-1");
    let mut expected_facts = facts_before.clone();
    assert_eq!(expected_facts.len(), 3);
    expected_facts.remove(2);
    {
        let connection = Connection::open(harness.database_path()).expect("open database");
        let deleted = connection
            .execute(
                "DELETE FROM job_slides WHERE job_id = 'job-1' AND slide_index = 3",
                [],
            )
            .expect("delete a Slide row");
        assert_eq!(deleted, 1);
    }
    let requests_before = harness.site.request_paths().len();

    harness.open().await;
    let failed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit storage_error");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert!(failed.output_folder.is_none());
    assert_eq!(
        failed.progress.total,
        Some(3),
        "기록된 전체 수를 job_slides 행 수로 덮어쓰면 안 된다"
    );
    assert_eq!(failed.progress.completed, 1);
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before,
        "행 수가 기록된 전체 수와 다르면 복구를 시작하면 안 된다"
    );
    assert_eq!(
        slide_facts(&harness.database_path(), "job-1"),
        expected_facts,
        "job_slides 행은 그대로여야 한다"
    );
    assert_eq!(
        list_dir_sorted(&staging),
        vec!["001.webp"],
        "staging 파일은 그대로여야 한다"
    );
    assert_eq!(
        stored_paths(&harness.database_path(), "job-1").0,
        Some(staging.clone())
    );
    assert!(!final_folder(&harness, article_id).exists());

    // 이 작업만 실패하고 앱 전체는 열린 채 다른 작업을 처리할 수 있어야 한다.
    let other_article = 9_610_241u64;
    let _ = publish_article(&harness, other_article, 1);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness, other_article)).await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 1);
    harness.close().await;
}

#[tokio::test]
async fn a_failed_download_root_creation_records_no_slide_sequence() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    let root = harness.default_download_root.clone();
    std::fs::create_dir_all(root.parent().expect("download root has a parent"))
        .expect("create temporary parent");
    std::fs::write(&root, b"a file where the download root should be")
        .expect("block the download root with a file");
    harness.open().await;
    let article_id = 9_610_270u64;
    let paths = publish_article(&harness, article_id, 2);
    let submitted = submit_one_article(harness.engine(), &article_url(&harness, article_id)).await;
    let failed = wait_for_terminal(harness.engine(), &submitted.id).await;

    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(root.to_string_lossy().as_ref()),
        "만들지 못한 download root 경로를 실어야 한다"
    );
    assert!(failed.output_folder.is_none());
    assert!(
        slide_facts(&harness.database_path(), &submitted.id).is_empty(),
        "download root를 만들지 못하면 Slide Sequence를 기록하지 않는다"
    );
    assert_eq!(
        stored_paths(&harness.database_path(), &submitted.id),
        (None, None)
    );
    assert_eq!(
        std::fs::read(&root).expect("read blocking file"),
        b"a file where the download root should be"
    );
    for path in &paths {
        assert_eq!(
            request_count(&harness.site, path),
            0,
            "download root를 만들지 못하면 Slide를 요청하지 않는다"
        );
    }
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1
    );
    assert_eq!(
        request_count(
            &harness.site,
            &format!("/viewer?articleId={article_id}&page=1")
        ),
        1
    );
    harness.close().await;
}

#[tokio::test]
async fn clearing_verification_records_updates_progress_before_a_failed_cleanup() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_250u64;
    let (_, _) = stop_with_verified_slides(&mut harness, article_id, 3, 1).await;
    let staging = staging_folder(&harness.database_path(), "job-1");
    // 검증된 Slide 1을 같은 크기로 훼손해 검증 기록을 지우게 한다.
    let mut corrupted = std::fs::read(staging.join("001.webp")).expect("read verified Slide");
    let last = corrupted.len() - 1;
    corrupted[last] ^= 0xff;
    std::fs::write(staging.join("001.webp"), &corrupted).expect("corrupt verified Slide");
    // 정리 단계에서 지우려는 .part를 핸들로 막아 정리가 실패하게 한다.
    let blocked_part = staging.join("002.webp.part");
    std::fs::write(&blocked_part, b"stale part").expect("write stale part");
    let handle = open_handle_blocking_rename(&blocked_part);

    harness.open().await;
    let failed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(blocked_part.to_string_lossy().as_ref())
    );
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 0,
            total: Some(3),
        },
        "검증 기록을 지운 직후 정리가 실패해도 스냅샷 진행률은 실제 검증 수여야 한다"
    );
    assert_eq!(
        stored_progress(&harness.database_path(), "job-1"),
        (0, Some(3)),
        "DB 진행률도 실제 검증 수와 같아야 한다"
    );
    let facts = slide_facts(&harness.database_path(), "job-1");
    assert!(facts
        .iter()
        .all(|fact| fact.byte_count.is_none() && fact.crc32.is_none()));
    assert!(!staging.join("001.webp").exists());
    assert!(failed.output_folder.is_none());
    drop(handle);
    harness.close().await;
}

#[tokio::test]
async fn resetting_to_a_new_staging_updates_progress_before_a_failed_creation() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_251u64;
    let (_, _) = stop_with_verified_slides(&mut harness, article_id, 3, 1).await;
    let old_staging = staging_folder(&harness.database_path(), "job-1");
    let staging_parent = harness.default_download_root.join(".hentaipaw-staging");
    std::fs::remove_dir_all(&staging_parent).expect("remove staging parent with old staging");
    std::fs::write(&staging_parent, b"not a directory").expect("block staging parent with a file");

    harness.open().await;
    let failed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit io_error");
    assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
    let new_staging = staging_folder(&harness.database_path(), "job-1");
    assert_ne!(new_staging, old_staging, "새 staging 경로를 기록해야 한다");
    assert_eq!(
        error.path.as_deref(),
        Some(new_staging.to_string_lossy().as_ref())
    );
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 0,
            total: Some(3),
        },
        "새 staging을 만들기 전에 스냅샷 진행률을 0으로 맞춰야 한다"
    );
    assert_eq!(
        stored_progress(&harness.database_path(), "job-1"),
        (0, Some(3)),
        "DB 진행률도 실제 검증 수와 같아야 한다"
    );
    let facts = slide_facts(&harness.database_path(), "job-1");
    assert!(facts
        .iter()
        .all(|fact| fact.byte_count.is_none() && fact.crc32.is_none()));
    assert!(failed.output_folder.is_none());
    assert_eq!(
        std::fs::read(&staging_parent).expect("read blocking file"),
        b"not a directory"
    );
    harness.close().await;
}

#[tokio::test]
async fn a_failed_completion_record_keeps_the_staging_parent_until_completion_succeeds() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_260u64;
    let (_, _) = publish_disk_but_block_completion_record(&harness, article_id, 2).await;
    let staging_parent = harness.default_download_root.join(".hentaipaw-staging");
    let recorded_staging = staging_folder(&harness.database_path(), "job-1");
    assert!(
        !recorded_staging.exists(),
        "공개된 staging 폴더는 최종 위치로 옮겨졌다"
    );
    assert!(
        staging_parent.is_dir(),
        "완료 기록이 실패하면 빈 .hentaipaw-staging을 지우면 안 된다"
    );
    assert!(list_dir_sorted(&staging_parent).is_empty());
    let folder = final_folder(&harness, article_id);
    assert_eq!(list_dir_sorted(&folder), vec!["001.webp", "002.webp"]);
    harness.close().await;

    harness.open().await;
    let completed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    wait_for_condition("완료 기록 뒤 빈 staging 부모 정리", || {
        !staging_parent.exists()
    })
    .await;
    assert_eq!(
        list_dir_sorted(&harness.default_download_root),
        vec![article_id.to_string()]
    );
    harness.close().await;
}

#[tokio::test]
async fn recovery_removes_unverified_staging_files_before_downloading_the_next_slide() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_610_280u64;
    let (_, paths) = stop_with_verified_slides(&mut harness, article_id, 3, 2).await;
    let staging = staging_folder(&harness.database_path(), "job-1");
    std::fs::write(staging.join("003.webp"), b"unverified slide junk")
        .expect("write unverified Slide");
    std::fs::write(staging.join("002.webp.part"), b"stale part").expect("write stale part");
    std::fs::write(staging.join("notes.txt"), b"unknown file stays").expect("write unknown file");
    let gate = harness.site.hold_response(&paths[2]);
    harness.open().await;
    // 다음 Slide 응답을 붙잡아 둔 상태에서 정리 결과를 본다.
    wait_for_condition("복구 뒤 다음 Slide 요청 도착", || {
        request_count(&harness.site, &paths[2]) >= 2
    })
    .await;

    assert_eq!(
        list_dir_sorted(&staging),
        vec!["001.webp", "002.webp", "notes.txt"],
        "검증되지 않은 003.webp와 남은 .part는 다음 Slide를 받기 전에 지워야 한다"
    );
    assert!(!staging.join("003.webp").exists());
    assert!(!staging.join("002.webp.part").exists());
    assert!(staging.join("001.webp").is_file());
    assert!(staging.join("002.webp").is_file());
    assert_eq!(
        std::fs::read(staging.join("notes.txt")).expect("read unknown file"),
        b"unknown file stays"
    );

    gate.release();
    let completed = wait_for_terminal(harness.engine(), "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[1]), 1);
    assert_eq!(request_count(&harness.site, &paths[2]), 2);
    let folder = completed.output_folder.expect("output folder");
    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.webp", "003.webp", "notes.txt"]
    );
    harness.close().await;
}
