//! 이슈 #20 구현 계약 4~7: 모두 일시정지와 모두 재개.

use std::path::Path;
use std::time::Duration;

use rusqlite::Connection;

use crate::support::{
    article_url, assert_folder_contents, install_verified_session, open_handle_blocking_rename,
    publish_article, publish_slides, request_count, save_slide_limit, staging_folder,
    submit_one_article, viewer_path, wait_for_condition, wait_for_hold, wait_for_job,
    wait_for_terminal, DurableHarness, EngineHarness, TestResponse, TestSite, VALID_JPEG,
    VALID_PNG, VALID_WEBP,
};
use hentaipaw_engine::{
    DownloadJob, DownloaderEngine, EngineSnapshot, ErrorCode, JobStatus, QueueHold,
};

async fn save_job_limit(engine: &DownloaderEngine, jobs: u32) {
    let mut settings = engine.settings();
    settings.max_concurrent_jobs = jobs;
    engine
        .update_settings(settings)
        .await
        .expect("save the test job limit");
}

fn status_of(snapshot: &EngineSnapshot, job_id: &str) -> JobStatus {
    snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .unwrap_or_else(|| panic!("job {job_id} missing from snapshot"))
        .status
}

fn is_active(status: JobStatus) -> bool {
    matches!(status, JobStatus::Resolving | JobStatus::Downloading)
}

fn job_id_for(snapshot: &EngineSnapshot, article_id: u64) -> String {
    snapshot
        .jobs
        .iter()
        .find(|job| job.article_id == article_id)
        .unwrap_or_else(|| panic!("job for Article {article_id} missing"))
        .id
        .clone()
}

async fn submit_ids(
    engine: &DownloaderEngine,
    site: &TestSite,
    article_ids: &[u64],
) -> Vec<String> {
    let input = article_ids
        .iter()
        .map(|id| article_url(site, *id))
        .collect::<Vec<_>>()
        .join("\n");
    let result = engine.submit_text(&input).await.expect("submit articles");
    assert_eq!(
        result.added.len(),
        article_ids.len(),
        "every article should add a Download Job"
    );
    article_ids
        .iter()
        .map(|id| job_id_for(&result.snapshot, *id))
        .collect()
}

async fn wait_for_downloading(
    engine: &DownloaderEngine,
    job_id: &str,
    completed: u32,
    total: u32,
) -> DownloadJob {
    wait_for_job(engine, job_id, |job| {
        job.status == JobStatus::Downloading
            && job.progress.completed == completed
            && job.progress.total == Some(total)
    })
    .await
}

fn install_trigger(db_path: &Path, sql: &str) {
    let connection = Connection::open(db_path).expect("open database");
    connection
        .execute_batch(sql)
        .expect("install SQLite trigger");
}

fn drop_trigger(db_path: &Path, name: &str) {
    let connection = Connection::open(db_path).expect("open database");
    connection
        .execute_batch(&format!("DROP TRIGGER {name};"))
        .expect("drop SQLite trigger");
}

fn db_statuses(db_path: &Path) -> Vec<(String, String)> {
    let connection = Connection::open(db_path).expect("open database");
    let mut statement = connection
        .prepare("SELECT id, status FROM jobs ORDER BY seq")
        .expect("prepare job status query");
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .expect("query job statuses")
        .map(|row| row.expect("read job status"))
        .collect()
}

fn db_paused_by_all(db_path: &Path) -> Vec<(String, bool)> {
    let connection = Connection::open(db_path).expect("open database");
    let mut statement = connection
        .prepare("SELECT id, paused_by_all FROM jobs ORDER BY seq")
        .expect("prepare paused_by_all query");
    statement
        .query_map([], |row| Ok((row.get(0)?, row.get::<_, bool>(1)?)))
        .expect("query paused_by_all")
        .map(|row| row.expect("read paused_by_all"))
        .collect()
}

fn memory_statuses(snapshot: &EngineSnapshot) -> Vec<(String, JobStatus)> {
    snapshot
        .jobs
        .iter()
        .map(|job| (job.id.clone(), job.status))
        .collect()
}

#[tokio::test]
async fn pause_all_pauses_every_active_job_without_starting_waiting_jobs() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    assert!(!harness.engine.can_pause_all());
    assert!(!harness.engine.can_resume_all());
    let site = &harness.site;
    let engine = &harness.engine;
    let done_id = 9_850_000u64;
    let done_paths = publish_article(site, done_id, 1);
    let done = submit_one_article(engine, &article_url(site, done_id)).await;
    let completed = wait_for_terminal(engine, &done.id).await;
    assert_eq!(completed.status, JobStatus::Completed);

    save_job_limit(engine, 2).await;
    let ids = [9_850_001u64, 9_850_002, 9_850_003, 9_850_004, 9_850_005];
    let mut paths = Vec::new();
    for id in ids {
        paths.push(publish_article(site, id, 1));
    }
    let a_gate = site.hold_response(&paths[0][0]);
    let b_gate = site.hold_response(&paths[1][0]);
    let job_ids = submit_ids(engine, site, &ids).await;
    let (a_id, b_id, c_id, d_id, e_id) = (
        job_ids[0].clone(),
        job_ids[1].clone(),
        job_ids[2].clone(),
        job_ids[3].clone(),
        job_ids[4].clone(),
    );
    wait_for_downloading(engine, &a_id, 0, 1).await;
    wait_for_downloading(engine, &b_id, 0, 1).await;
    wait_for_condition("both active Slide requests arrive", || {
        request_count(site, &paths[0][0]) == 1 && request_count(site, &paths[1][0]) == 1
    })
    .await;
    let queued = engine.snapshot();
    assert_eq!(status_of(&queued, &c_id), JobStatus::Queued);
    assert_eq!(status_of(&queued, &d_id), JobStatus::Queued);
    assert_eq!(status_of(&queued, &e_id), JobStatus::Queued);

    let individually_paused = engine.pause_job(&e_id).await.unwrap();
    assert_eq!(status_of(&individually_paused, &e_id), JobStatus::Paused);
    let before = engine.snapshot();
    let before_a = before.jobs.iter().find(|job| job.id == a_id).unwrap();
    let before_b = before.jobs.iter().find(|job| job.id == b_id).unwrap();
    assert!(engine.can_pause_all());

    let paused = engine.pause_all_jobs().await.expect("pause all succeeds");
    for job_id in [&a_id, &b_id, &c_id, &d_id, &e_id] {
        assert_eq!(
            status_of(&paused, job_id),
            JobStatus::Paused,
            "{job_id} must be paused"
        );
    }
    assert_eq!(status_of(&paused, &done.id), JobStatus::Completed);
    let paused_a = paused.jobs.iter().find(|job| job.id == a_id).unwrap();
    let paused_b = paused.jobs.iter().find(|job| job.id == b_id).unwrap();
    assert_eq!(paused_a.progress.completed, before_a.progress.completed);
    assert_eq!(paused_a.progress.total, before_a.progress.total);
    assert_eq!(paused_b.progress.completed, before_b.progress.completed);
    assert_eq!(paused_b.progress.total, before_b.progress.total);
    assert!(!engine.can_pause_all());
    assert!(engine.can_resume_all());

    for index in 2..5 {
        assert_eq!(
            request_count(site, &format!("/articles/{}", ids[index])),
            0,
            "waiting Article {} must not send a request",
            ids[index]
        );
        assert_eq!(
            request_count(site, &paths[index][0]),
            0,
            "waiting Slide {} must not send a request",
            ids[index]
        );
    }
    assert_eq!(request_count(site, &paths[0][0]), 1);
    assert_eq!(request_count(site, &paths[1][0]), 1);
    assert_eq!(request_count(site, &done_paths[0]), 1);
    let db = db_statuses(&harness.database_path());
    assert_eq!(
        db,
        vec![
            (done.id.clone(), "completed".to_string()),
            (a_id.clone(), "paused".to_string()),
            (b_id.clone(), "paused".to_string()),
            (c_id.clone(), "paused".to_string()),
            (d_id.clone(), "paused".to_string()),
            (e_id.clone(), "paused".to_string()),
        ]
    );

    let added_id = 9_850_006u64;
    let added_paths = publish_article(site, added_id, 1);
    let added = submit_one_article(engine, &article_url(site, added_id)).await;
    let added_completed = wait_for_terminal(engine, &added.id).await;
    assert_eq!(
        added_completed.status,
        JobStatus::Completed,
        "a job added after pause all must still start: {:?}",
        added_completed.error
    );
    assert_eq!(request_count(site, &added_paths[0]), 1);
    assert_eq!(status_of(&engine.snapshot(), &a_id), JobStatus::Paused);
    assert!(!engine.can_pause_all());
    assert!(engine.can_resume_all());

    a_gate.release();
    b_gate.release();
    assert_eq!(request_count(site, &paths[0][0]), 1);
    assert_eq!(request_count(site, &paths[1][0]), 1);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn pause_all_waits_for_a_publishing_job_to_complete_and_pauses_waiting_jobs() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    let mut settings = engine.settings();
    settings.output_template = "nested/{id}".to_string();
    settings.max_concurrent_jobs = 1;
    engine
        .update_settings(settings)
        .await
        .expect("save nested template and one slot");

    let (a, b) = (9_850_101u64, 9_850_102u64);
    let a_paths = publish_article(site, a, 2);
    publish_article(site, b, 1);
    let a_gate = site.hold_response(&a_paths[1]);
    let submitted = submit_one_article(engine, &article_url(site, a)).await;
    let a_id = submitted.id;
    wait_for_downloading(engine, &a_id, 1, 2).await;
    wait_for_condition("second Slide request arrives", || {
        request_count(site, &a_paths[1]) == 1
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &a_id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    a_gate.release();
    let final_folder = harness.download_root().join("nested").join(a.to_string());
    wait_for_condition("final move started", || {
        final_folder.parent().is_some_and(Path::exists)
    })
    .await;

    let b_id = submit_one_article(engine, &article_url(site, b)).await.id;
    assert_eq!(status_of(&engine.snapshot(), &b_id), JobStatus::Queued);
    let pause_engine = engine.clone();
    let mut pause_task = tokio::spawn(async move { pause_engine.pause_all_jobs().await });
    wait_for_job(engine, &b_id, |job| job.status == JobStatus::Paused).await;
    let while_publishing = engine.snapshot();
    assert_eq!(
        status_of(&while_publishing, &a_id),
        JobStatus::Downloading,
        "the publishing job must keep running until its move finishes"
    );
    assert_eq!(status_of(&while_publishing, &b_id), JobStatus::Paused);
    assert!(
        !pause_task.is_finished(),
        "pause all must wait for the publishing move like individual pause"
    );
    assert_eq!(request_count(site, &format!("/articles/{b}")), 0);

    drop(handle);
    let snapshot = tokio::time::timeout(Duration::from_secs(5), &mut pause_task)
        .await
        .expect("pause all finishes after the move")
        .expect("join pause task")
        .expect("pause all succeeds");
    assert_eq!(status_of(&snapshot, &a_id), JobStatus::Completed);
    assert_eq!(status_of(&snapshot, &b_id), JobStatus::Paused);
    assert_eq!(
        snapshot
            .jobs
            .iter()
            .find(|job| job.id == a_id)
            .unwrap()
            .output_folder
            .as_deref(),
        Some(final_folder.as_path())
    );
    assert!(!engine.can_pause_all());
    assert!(engine.can_resume_all());
    assert_eq!(request_count(site, &format!("/articles/{b}")), 0);
    engine.shutdown().await;
}

#[tokio::test]
async fn resume_all_leaves_jobs_paused_individually_before_pause_all() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    save_job_limit(engine, 1).await;
    let ids = [9_850_201u64, 9_850_202, 9_850_203];
    let mut paths = Vec::new();
    for id in ids {
        paths.push(publish_article(site, id, 1));
    }
    let a_gate = site.hold_response(&paths[0][0]);
    let job_ids = submit_ids(engine, site, &ids).await;
    let (a_id, b_id, c_id) = (job_ids[0].clone(), job_ids[1].clone(), job_ids[2].clone());
    wait_for_downloading(engine, &a_id, 0, 1).await;
    wait_for_condition("first Slide request arrives", || {
        request_count(site, &paths[0][0]) == 1
    })
    .await;

    let paused_c = engine.pause_job(&c_id).await.unwrap();
    assert_eq!(status_of(&paused_c, &c_id), JobStatus::Paused);
    assert!(engine.can_pause_all());
    assert!(!engine.can_resume_all());

    engine.pause_all_jobs().await.expect("pause all succeeds");
    a_gate.release();
    let before = engine.snapshot();
    assert_eq!(status_of(&before, &a_id), JobStatus::Paused);
    assert_eq!(status_of(&before, &b_id), JobStatus::Paused);
    assert_eq!(status_of(&before, &c_id), JobStatus::Paused);
    assert!(engine.can_resume_all());

    let a_resume_gate = site.hold_response(&paths[0][0]);
    let resumed = engine.resume_all_jobs().await.expect("resume all succeeds");
    assert_eq!(status_of(&resumed, &c_id), JobStatus::Paused);
    assert_eq!(status_of(&resumed, &b_id), JobStatus::Queued);
    wait_for_downloading(engine, &a_id, 0, 1).await;
    wait_for_condition("resumed A requests its Slide again", || {
        request_count(site, &paths[0][0]) == 2
    })
    .await;
    let after = engine.snapshot();
    assert_eq!(status_of(&after, &a_id), JobStatus::Downloading);
    assert_eq!(status_of(&after, &b_id), JobStatus::Queued);
    assert_eq!(status_of(&after, &c_id), JobStatus::Paused);
    assert!(!engine.can_resume_all());
    assert!(engine.can_pause_all());
    assert_eq!(request_count(site, &format!("/articles/{}", ids[2])), 0);
    assert_eq!(request_count(site, &paths[2][0]), 0);

    a_resume_gate.release();
    let completed_a = wait_for_terminal(engine, &a_id).await;
    assert_eq!(completed_a.status, JobStatus::Completed);
    let completed_b = wait_for_terminal(engine, &b_id).await;
    assert_eq!(completed_b.status, JobStatus::Completed);
    let final_snapshot = engine.snapshot();
    assert_eq!(status_of(&final_snapshot, &c_id), JobStatus::Paused);
    assert!(!engine.can_pause_all());
    assert!(!engine.can_resume_all());
    assert_eq!(request_count(site, &format!("/articles/{}", ids[2])), 0);
    assert_eq!(request_count(site, &paths[2][0]), 0);
    engine.shutdown().await;
}

#[tokio::test]
async fn pause_all_kind_and_order_survive_restart_after_individual_resume_then_pause() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let site = harness.site.clone();
    let site = &site;
    save_job_limit(harness.engine(), 1).await;
    let ids = [9_850_301u64, 9_850_302, 9_850_303];
    let mut paths = Vec::new();
    for id in ids {
        paths.push(publish_article(site, id, 1));
    }
    let a_initial_gate = site.hold_response(&paths[0][0]);
    let job_ids = submit_ids(harness.engine(), site, &ids).await;
    let (a_id, b_id, c_id) = (job_ids[0].clone(), job_ids[1].clone(), job_ids[2].clone());
    wait_for_downloading(harness.engine(), &a_id, 0, 1).await;
    wait_for_condition("first A Slide request arrives", || {
        request_count(site, &paths[0][0]) == 1
    })
    .await;

    harness
        .engine()
        .pause_all_jobs()
        .await
        .expect("pause all succeeds");
    a_initial_gate.release();
    let before_repeat = harness.engine().snapshot();
    assert_eq!(
        harness
            .engine()
            .pause_all_jobs()
            .await
            .expect("quiet no-op"),
        before_repeat,
        "pause all on already paused jobs must not change the snapshot"
    );
    assert_eq!(request_count(site, &paths[1][0]), 0);
    assert_eq!(request_count(site, &paths[2][0]), 0);

    let a_resume_gate = site.hold_response(&paths[0][0]);
    harness
        .engine()
        .resume_job(&a_id)
        .await
        .expect("resume A individually");
    wait_for_downloading(harness.engine(), &a_id, 0, 1).await;
    wait_for_condition("individually resumed A requests its Slide again", || {
        request_count(site, &paths[0][0]) == 2
    })
    .await;
    let after_individual_resume = harness.engine().snapshot();
    assert_eq!(
        status_of(&after_individual_resume, &a_id),
        JobStatus::Downloading
    );
    assert_eq!(
        status_of(&after_individual_resume, &b_id),
        JobStatus::Paused
    );
    assert_eq!(
        status_of(&after_individual_resume, &c_id),
        JobStatus::Paused
    );
    harness
        .engine()
        .pause_job(&a_id)
        .await
        .expect("pause A individually again");
    a_resume_gate.release();
    let before_close = harness.engine().snapshot();
    assert_eq!(status_of(&before_close, &a_id), JobStatus::Paused);
    assert_eq!(status_of(&before_close, &b_id), JobStatus::Paused);
    assert_eq!(status_of(&before_close, &c_id), JobStatus::Paused);
    harness.close().await;

    harness.open().await;
    let after_open = harness.engine().snapshot();
    for job_id in [&a_id, &b_id, &c_id] {
        assert_eq!(
            status_of(&after_open, job_id),
            JobStatus::Paused,
            "{job_id} must stay paused after restart"
        );
    }
    assert_eq!(request_count(site, &paths[0][0]), 2);
    assert_eq!(request_count(site, &paths[1][0]), 0);
    assert_eq!(request_count(site, &paths[2][0]), 0);
    assert!(!harness.engine().can_pause_all());
    assert!(harness.engine().can_resume_all());

    let b_resume_gate = site.hold_response(&paths[1][0]);
    let resumed = harness
        .engine()
        .resume_all_jobs()
        .await
        .expect("resume all after restart");
    assert_eq!(
        status_of(&resumed, &a_id),
        JobStatus::Paused,
        "A is individually paused and must stay paused"
    );
    assert!(is_active(status_of(&resumed, &b_id)));
    assert_eq!(status_of(&resumed, &c_id), JobStatus::Queued);
    assert!(!harness.engine().can_resume_all());
    assert!(harness.engine().can_pause_all());
    wait_for_downloading(harness.engine(), &b_id, 0, 1).await;
    wait_for_condition("resumed B requests its Slide", || {
        request_count(site, &paths[1][0]) == 1
    })
    .await;
    assert_eq!(request_count(site, &paths[0][0]), 2);
    assert_eq!(request_count(site, &paths[2][0]), 0);

    b_resume_gate.release();
    let completed_b = wait_for_terminal(harness.engine(), &b_id).await;
    assert_eq!(completed_b.status, JobStatus::Completed);
    let completed_c = wait_for_terminal(harness.engine(), &c_id).await;
    assert_eq!(completed_c.status, JobStatus::Completed);
    let final_snapshot = harness.engine().snapshot();
    assert_eq!(status_of(&final_snapshot, &a_id), JobStatus::Paused);
    assert_eq!(request_count(site, &paths[0][0]), 2);
    assert!(!harness.engine().can_pause_all());
    assert!(!harness.engine().can_resume_all());
    harness.close().await;
}

#[tokio::test]
async fn pause_all_storage_failure_changes_no_job_and_downloads_continue() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    save_job_limit(engine, 2).await;
    let ids = [9_850_401u64, 9_850_402, 9_850_403, 9_850_404];
    let mut paths = Vec::new();
    for id in ids {
        paths.push(publish_article(site, id, 1));
    }
    let a_gate = site.hold_response(&paths[0][0]);
    let b_gate = site.hold_response(&paths[1][0]);
    let job_ids = submit_ids(engine, site, &ids).await;
    let (a_id, b_id, c_id, d_id) = (
        job_ids[0].clone(),
        job_ids[1].clone(),
        job_ids[2].clone(),
        job_ids[3].clone(),
    );
    wait_for_downloading(engine, &a_id, 0, 1).await;
    wait_for_downloading(engine, &b_id, 0, 1).await;
    wait_for_condition("both active Slide requests arrive", || {
        request_count(site, &paths[0][0]) == 1 && request_count(site, &paths[1][0]) == 1
    })
    .await;
    install_trigger(
        &harness.database_path(),
        &format!(
            "CREATE TRIGGER refuse_pause_all BEFORE UPDATE ON jobs
             WHEN OLD.id = '{b_id}' AND NEW.status = 'paused'
             BEGIN SELECT RAISE(ABORT, 'pause all blocked'); END;"
        ),
    );
    let before_memory = memory_statuses(&engine.snapshot());
    let before_db = db_statuses(&harness.database_path());
    let before_paused_by_all = db_paused_by_all(&harness.database_path());
    let error = engine
        .pause_all_jobs()
        .await
        .expect_err("pause all must fail when the state cannot be saved");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert_eq!(memory_statuses(&engine.snapshot()), before_memory);
    assert_eq!(db_statuses(&harness.database_path()), before_db);
    assert_eq!(
        db_paused_by_all(&harness.database_path()),
        before_paused_by_all,
        "저장에 실패한 모두 일시정지는 paused_by_all도 바꾸지 않는다"
    );
    assert!(engine.can_pause_all());
    assert_eq!(request_count(site, &paths[0][0]), 1);
    assert_eq!(request_count(site, &paths[1][0]), 1);
    assert_eq!(request_count(site, &format!("/articles/{}", ids[2])), 0);
    assert_eq!(request_count(site, &format!("/articles/{}", ids[3])), 0);

    drop_trigger(&harness.database_path(), "refuse_pause_all");
    a_gate.release();
    b_gate.release();
    for (job_id, expected) in [
        (&a_id, JobStatus::Completed),
        (&b_id, JobStatus::Completed),
        (&c_id, JobStatus::Completed),
        (&d_id, JobStatus::Completed),
    ] {
        let terminal = wait_for_terminal(engine, job_id).await;
        assert_eq!(
            terminal.status, expected,
            "{}: {:?}",
            job_id, terminal.error
        );
    }
    engine.shutdown().await;
}

#[tokio::test]
async fn resume_all_storage_failure_keeps_every_job_paused_and_a_later_attempt_resumes() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    save_job_limit(engine, 1).await;
    let ids = [9_850_501u64, 9_850_502, 9_850_503];
    let mut paths = Vec::new();
    for id in ids {
        paths.push(publish_article(site, id, 1));
    }
    let a_initial_gate = site.hold_response(&paths[0][0]);
    let job_ids = submit_ids(engine, site, &ids).await;
    let (a_id, b_id, c_id) = (job_ids[0].clone(), job_ids[1].clone(), job_ids[2].clone());
    wait_for_downloading(engine, &a_id, 0, 1).await;
    wait_for_condition("first A Slide request arrives", || {
        request_count(site, &paths[0][0]) == 1
    })
    .await;

    engine.pause_all_jobs().await.expect("pause all succeeds");
    a_initial_gate.release();
    install_trigger(
        &harness.database_path(),
        &format!(
            "CREATE TRIGGER refuse_resume_all BEFORE UPDATE ON jobs
             WHEN OLD.id = '{b_id}' AND OLD.status = 'paused'
                  AND NEW.status IN ('queued', 'resolving')
             BEGIN SELECT RAISE(ABORT, 'resume all blocked'); END;"
        ),
    );
    let before_memory = memory_statuses(&engine.snapshot());
    let before_db = db_statuses(&harness.database_path());
    let before_paused_by_all = db_paused_by_all(&harness.database_path());
    let error = engine
        .resume_all_jobs()
        .await
        .expect_err("resume all must fail when the state cannot be saved");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert_eq!(memory_statuses(&engine.snapshot()), before_memory);
    assert_eq!(db_statuses(&harness.database_path()), before_db);
    assert_eq!(
        db_paused_by_all(&harness.database_path()),
        before_paused_by_all,
        "저장에 실패한 모두 재개는 paused_by_all도 바꾸지 않는다"
    );
    assert!(engine.can_resume_all());
    assert_eq!(request_count(site, &paths[0][0]), 1);
    assert_eq!(request_count(site, &paths[1][0]), 0);
    assert_eq!(request_count(site, &paths[2][0]), 0);

    drop_trigger(&harness.database_path(), "refuse_resume_all");
    let a_resume_gate = site.hold_response(&paths[0][0]);
    let resumed = engine
        .resume_all_jobs()
        .await
        .expect("resume all succeeds after the trigger is dropped");
    assert!(is_active(status_of(&resumed, &a_id)));
    assert_eq!(status_of(&resumed, &b_id), JobStatus::Queued);
    assert_eq!(status_of(&resumed, &c_id), JobStatus::Queued);
    wait_for_downloading(engine, &a_id, 0, 1).await;
    wait_for_condition("resumed A requests its Slide again", || {
        request_count(site, &paths[0][0]) == 2
    })
    .await;
    a_resume_gate.release();
    for job_id in [&a_id, &b_id, &c_id] {
        let terminal = wait_for_terminal(engine, job_id).await;
        assert_eq!(
            terminal.status,
            JobStatus::Completed,
            "{}: {:?}",
            job_id,
            terminal.error
        );
    }
    engine.shutdown().await;
}

#[tokio::test]
async fn pause_all_and_resume_all_complete_a_replacement_job_like_individual_commands() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    let article_id = 9_850_601u64;
    let old_paths = publish_article(site, article_id, 1);
    let old = submit_one_article(engine, &article_url(site, article_id)).await;
    let completed = wait_for_terminal(engine, &old.id).await;
    assert_eq!(completed.status, JobStatus::Completed);
    assert_eq!(request_count(site, &old_paths[0]), 1);
    let old_folder = completed.output_folder.expect("old output folder");
    let old_files = crate::support::list_dir_sorted(&old_folder);

    let new_slides = [VALID_WEBP, VALID_PNG];
    let new_paths = crate::support::publish_slides(site, article_id, &new_slides);
    let gate = site.hold_response(&new_paths[1]);
    let forced = engine
        .force_redownload(&[article_id])
        .await
        .expect("force re-download");
    assert_eq!(forced.added.len(), 1);
    let replacement_id = forced.added[0].job_id.clone();
    wait_for_downloading(engine, &replacement_id, 1, 2).await;
    wait_for_condition("replacement Slide 2 request arrives", || {
        request_count(site, &new_paths[1]) == 1
    })
    .await;
    assert!(crate::support::list_dir_sorted(&old_folder) == old_files);

    let paused = engine
        .pause_all_jobs()
        .await
        .expect("pause all pauses the replacement");
    assert_eq!(status_of(&paused, &replacement_id), JobStatus::Paused);
    assert_eq!(status_of(&paused, &old.id), JobStatus::Completed);
    assert_eq!(crate::support::list_dir_sorted(&old_folder), old_files);
    gate.release();

    let resumed = engine
        .resume_all_jobs()
        .await
        .expect("resume all resumes the replacement");
    assert!(is_active(status_of(&resumed, &replacement_id)));
    let completed_replacement = wait_for_terminal(engine, &replacement_id).await;
    assert_eq!(
        completed_replacement.status,
        JobStatus::Completed,
        "{:?}",
        completed_replacement.error
    );
    assert!(completed_replacement.is_replacement);
    wait_for_condition("replacement output published", || {
        std::fs::read(old_folder.join("002.webp")).is_ok_and(|bytes| bytes == VALID_PNG)
    })
    .await;
    assert_folder_contents(&old_folder, &new_slides);
    let history = engine.completed_history().await.expect("read history");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].article_id, article_id);
    engine.shutdown().await;
}

#[tokio::test]
async fn pause_all_and_resume_all_handle_a_hold_waiting_job_with_a_downloading_job() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    let (a, b) = (9_850_701u64, 9_850_702u64);
    let a_paths = publish_article(site, a, 1);
    publish_article(site, b, 1);
    let b_article_path = format!("/articles/{b}");
    site.challenge_path_next(&b_article_path, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    let a_gate = site.hold_response(&a_paths[0]);
    let b_gate = site.hold_response(&b_article_path);
    let job_ids = submit_ids(engine, site, &[a, b]).await;
    let (a_id, b_id) = (job_ids[0].clone(), job_ids[1].clone());
    wait_for_condition("both first requests reach the site", || {
        request_count(site, &a_paths[0]) == 1 && request_count(site, &b_article_path) == 1
    })
    .await;
    b_gate.release();
    wait_for_hold(engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    wait_for_downloading(engine, &a_id, 0, 1).await;
    let waiting_status = status_of(&engine.snapshot(), &b_id);
    assert!(
        is_active(waiting_status),
        "the challenged job must still be in progress while it waits: {waiting_status:?}"
    );

    let paused = engine
        .pause_all_jobs()
        .await
        .expect("pause all pauses hold-waiting and downloading jobs");
    assert_eq!(status_of(&paused, &a_id), JobStatus::Paused);
    assert_eq!(status_of(&paused, &b_id), JobStatus::Paused);
    assert!(!engine.can_pause_all());
    assert!(engine.can_resume_all());
    a_gate.release();
    assert_eq!(request_count(site, &a_paths[0]), 1);
    assert_eq!(request_count(site, &b_article_path), 1);

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    wait_for_hold(engine, |hold| hold.is_none()).await;
    let a_resume_gate = site.hold_response(&a_paths[0]);
    let resumed = engine
        .resume_all_jobs()
        .await
        .expect("resume all resumes both paused jobs");
    assert!(is_active(status_of(&resumed, &a_id)));
    assert!(is_active(status_of(&resumed, &b_id)));
    wait_for_condition("resumed A requests its Slide again", || {
        request_count(site, &a_paths[0]) == 2
    })
    .await;
    let completed_b = wait_for_terminal(engine, &b_id).await;
    assert_eq!(
        completed_b.status,
        JobStatus::Completed,
        "{:?}",
        completed_b.error
    );
    assert_eq!(request_count(site, &b_article_path), 2);
    a_resume_gate.release();
    let completed_a = wait_for_terminal(engine, &a_id).await;
    assert_eq!(
        completed_a.status,
        JobStatus::Completed,
        "{:?}",
        completed_a.error
    );
    assert_eq!(request_count(site, &a_paths[0]), 2);
    engine.shutdown().await;
}

#[tokio::test]
async fn pause_all_waits_for_a_publishing_replacement_and_keeps_its_backup_until_completion() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    let root = harness.download_root();
    let article_id = 9_850_801u64;
    publish_article(site, article_id, 1);
    let old = submit_one_article(engine, &article_url(site, article_id)).await;
    let completed = wait_for_terminal(engine, &old.id).await;
    assert_eq!(completed.status, JobStatus::Completed);
    let old_folder = completed.output_folder.expect("old output folder");
    assert_folder_contents(&old_folder, &[VALID_WEBP]);
    save_job_limit(engine, 1).await;

    let new_paths = publish_slides(site, article_id, &[VALID_PNG, VALID_JPEG]);
    let gate = site.hold_response(&new_paths[1]);
    let forced = engine
        .force_redownload(&[article_id])
        .await
        .expect("force re-download");
    let replacement_id = forced.added[0].job_id.clone();
    wait_for_downloading(engine, &replacement_id, 1, 2).await;
    let staging = staging_folder(&harness.database_path(), &replacement_id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let backup = crate::redownload::backup_folder(&root, &replacement_id);
    wait_for_condition("replacement backup recorded and old folder moved", || {
        backup.join("001.webp").is_file() && !old_folder.exists()
    })
    .await;

    let b = 9_850_802u64;
    publish_article(site, b, 1);
    let b_id = submit_one_article(engine, &article_url(site, b)).await.id;
    assert_eq!(status_of(&engine.snapshot(), &b_id), JobStatus::Queued);
    let pause_engine = engine.clone();
    let mut pause_task = tokio::spawn(async move { pause_engine.pause_all_jobs().await });
    wait_for_job(engine, &b_id, |job| job.status == JobStatus::Paused).await;
    assert_eq!(
        status_of(&engine.snapshot(), &replacement_id),
        JobStatus::Downloading
    );
    assert!(!pause_task.is_finished());
    assert_eq!(request_count(site, &format!("/articles/{b}")), 0);
    assert!(backup.join("001.webp").is_file());

    drop(handle);
    let snapshot = tokio::time::timeout(Duration::from_secs(5), &mut pause_task)
        .await
        .expect("pause all finishes after the replacement move")
        .expect("join pause task")
        .expect("pause all succeeds");
    assert_eq!(status_of(&snapshot, &replacement_id), JobStatus::Completed);
    assert_eq!(status_of(&snapshot, &b_id), JobStatus::Paused);
    assert!(engine.can_resume_all());
    crate::redownload::wait_for_cleanup_at(&root).await;
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    assert_eq!(request_count(site, &format!("/articles/{b}")), 0);

    engine
        .resume_all_jobs()
        .await
        .expect("resume all resumes the waiting job");
    let completed_b = wait_for_terminal(engine, &b_id).await;
    assert_eq!(
        completed_b.status,
        JobStatus::Completed,
        "{:?}",
        completed_b.error
    );
    assert_eq!(request_count(site, &format!("/articles/{b}")), 1);
    assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
    engine.shutdown().await;
}

#[tokio::test]
async fn pause_all_then_immediate_resume_all_never_runs_the_same_job_twice() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    save_slide_limit(engine, 1).await;
    let article_id = 9_850_901u64;
    let paths = publish_article(site, article_id, 2);
    let gate = site.hold_response(&paths[0]);
    let submitted = submit_one_article(engine, &article_url(site, article_id)).await;
    wait_for_downloading(engine, &submitted.id, 0, 2).await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    wait_for_condition("staging folder created", || staging.is_dir()).await;
    std::fs::write(staging.join("001.webp"), VALID_WEBP).expect("create a slide being written");
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("Slide 1 write blocked at rename", || {
        staging.join("001.webp.part").exists()
    })
    .await;

    let pause_engine = engine.clone();
    let mut pause_task = tokio::spawn(async move { pause_engine.pause_all_jobs().await });
    wait_for_job(engine, &submitted.id, |job| job.status == JobStatus::Paused).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut pause_task)
            .await
            .is_err(),
        "pause all waits until the old attempt finishes its file write"
    );

    let resumed = engine
        .resume_all_jobs()
        .await
        .expect("resume all is accepted while the old attempt is still stopping");
    assert_eq!(status_of(&resumed, &submitted.id), JobStatus::Queued);
    assert!(
        !pause_task.is_finished(),
        "the old attempt cannot finish while its rename is blocked"
    );
    assert_eq!(
        status_of(&engine.snapshot(), &submitted.id),
        JobStatus::Queued,
        "a new attempt must not start before the old one has finished"
    );

    drop(handle);
    pause_task
        .await
        .expect("join pause task")
        .expect("pause all succeeds");
    let completed = wait_for_terminal(engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let folder = completed.output_folder.expect("output folder");
    assert_folder_contents(&folder, &[VALID_WEBP, VALID_WEBP]);
    assert_eq!(request_count(site, &paths[0]), 2);
    assert_eq!(request_count(site, &paths[1]), 1);
    assert_eq!(request_count(site, &viewer_path(article_id)), 2);
    let history = engine.completed_history().await.expect("read history");
    assert_eq!(history.len(), 1, "the same job must not complete twice");
    assert!(!staging.exists());
    engine.shutdown().await;
}

#[tokio::test]
async fn resume_all_after_pause_all_reserves_the_earlier_seat_before_later_and_new_jobs() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    save_slide_limit(engine, 1).await;
    save_job_limit(engine, 1).await;
    let (a, b, c) = (9_851_001u64, 9_851_002, 9_851_003);
    let a_paths = publish_article(site, a, 2);
    publish_article(site, b, 1);
    publish_article(site, c, 1);
    let a_gate = site.hold_response(&a_paths[0]);
    let job_ids = submit_ids(engine, site, &[a, b]).await;
    let (a_id, b_id) = (job_ids[0].clone(), job_ids[1].clone());
    wait_for_downloading(engine, &a_id, 0, 2).await;
    let staging = staging_folder(&harness.database_path(), &a_id);
    wait_for_condition("staging 폴더가 만들어지면", || staging.is_dir()).await;
    std::fs::write(staging.join("001.webp"), VALID_WEBP).expect("쓰던 Slide 파일을 만든다");
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    a_gate.release();
    wait_for_condition(
        "A의 Slide 1 쓰기가 이름 바꾸기에서 막히면",
        || staging.join("001.webp.part").exists(),
    )
    .await;

    let pause_engine = engine.clone();
    let mut pause_task = tokio::spawn(async move { pause_engine.pause_all_jobs().await });
    wait_for_job(engine, &a_id, |job| job.status == JobStatus::Paused).await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut pause_task)
            .await
            .is_err(),
        "모두 일시정지는 이전 시도가 파일 쓰기를 끝낼 때까지 기다린다"
    );

    let resumed = engine
        .resume_all_jobs()
        .await
        .expect("이전 시도가 멈추는 중에도 모두 재개를 받아들인다");
    assert_eq!(status_of(&resumed, &a_id), JobStatus::Queued);
    assert_eq!(
        status_of(&resumed, &b_id),
        JobStatus::Queued,
        "A의 이전 시도가 자리를 맡아 둔 동안 B는 기다린다"
    );
    assert_eq!(request_count(site, &format!("/articles/{b}")), 0);

    let c_job = submit_one_article(engine, &article_url(site, c)).await;
    let c_id = c_job.id;
    let with_c = engine.snapshot();
    assert_eq!(status_of(&with_c, &a_id), JobStatus::Queued);
    assert_eq!(status_of(&with_c, &b_id), JobStatus::Queued);
    assert_eq!(status_of(&with_c, &c_id), JobStatus::Queued);
    assert_eq!(request_count(site, &format!("/articles/{b}")), 0);
    assert_eq!(request_count(site, &format!("/articles/{c}")), 0);

    let a_next_gate = site.hold_response(&a_paths[0]);
    drop(handle);
    pause_task
        .await
        .expect("모두 일시정지 작업을 기다린다")
        .expect("모두 일시정지가 성공한다");
    wait_for_downloading(engine, &a_id, 0, 2).await;
    let while_a_runs = engine.snapshot();
    assert_eq!(status_of(&while_a_runs, &b_id), JobStatus::Queued);
    assert_eq!(status_of(&while_a_runs, &c_id), JobStatus::Queued);
    assert_eq!(request_count(site, &format!("/articles/{b}")), 0);
    assert_eq!(request_count(site, &format!("/articles/{c}")), 0);

    a_next_gate.release();
    for (job_id, label) in [(&a_id, "A"), (&b_id, "B"), (&c_id, "C")] {
        let completed = wait_for_terminal(engine, job_id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{label}: {:?}",
            completed.error
        );
    }
    assert_eq!(request_count(site, &format!("/articles/{b}")), 1);
    assert_eq!(request_count(site, &format!("/articles/{c}")), 1);
    engine.shutdown().await;
}

#[tokio::test]
async fn cancelling_a_job_holding_a_reserved_seat_frees_it_for_the_next_job_immediately() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    save_slide_limit(engine, 1).await;
    save_job_limit(engine, 1).await;
    let (a, b) = (9_851_101u64, 9_851_102u64);
    let a_paths = publish_article(site, a, 2);
    publish_article(site, b, 1);
    let a_gate = site.hold_response(&a_paths[0]);
    let job_ids = submit_ids(engine, site, &[a, b]).await;
    let (a_id, b_id) = (job_ids[0].clone(), job_ids[1].clone());
    wait_for_downloading(engine, &a_id, 0, 2).await;
    let staging = staging_folder(&harness.database_path(), &a_id);
    wait_for_condition("staging 폴더가 만들어지면", || staging.is_dir()).await;
    std::fs::write(staging.join("001.webp"), VALID_WEBP).expect("쓰던 Slide 파일을 만든다");
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    a_gate.release();
    wait_for_condition(
        "A의 Slide 1 쓰기가 이름 바꾸기에서 막히면",
        || staging.join("001.webp.part").exists(),
    )
    .await;

    let pause_engine = engine.clone();
    let pause_task = tokio::spawn(async move { pause_engine.pause_all_jobs().await });
    wait_for_job(engine, &a_id, |job| job.status == JobStatus::Paused).await;
    let resumed = engine
        .resume_all_jobs()
        .await
        .expect("이전 시도가 멈추는 중에도 모두 재개를 받아들인다");
    assert_eq!(status_of(&resumed, &a_id), JobStatus::Queued);
    assert_eq!(status_of(&resumed, &b_id), JobStatus::Queued);

    let cancel_engine = engine.clone();
    let cancel_id = a_id.clone();
    let cancel_task = tokio::spawn(async move { cancel_engine.cancel_job(&cancel_id).await });
    wait_for_job(engine, &a_id, |job| job.status == JobStatus::Cancelled).await;
    let completed_b = wait_for_terminal(engine, &b_id).await;
    assert_eq!(
        completed_b.status,
        JobStatus::Completed,
        "{:?}",
        completed_b.error
    );
    assert_eq!(request_count(site, &format!("/articles/{b}")), 1);
    assert_eq!(status_of(&engine.snapshot(), &a_id), JobStatus::Cancelled);

    drop(handle);
    let cancelled = cancel_task
        .await
        .expect("취소 작업을 기다린다")
        .expect("취소가 성공한다");
    assert_eq!(status_of(&cancelled, &a_id), JobStatus::Cancelled);
    pause_task
        .await
        .expect("모두 일시정지 작업을 기다린다")
        .expect("모두 일시정지가 성공한다");
    engine.shutdown().await;
}
