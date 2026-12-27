//! 이슈 #7의 **Download Job** 제어, 이어받기 **Slide Sequence** 비교,
//! 처음부터 다시 받기 시험.

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::Connection;

use crate::support::{
    list_dir_sorted, open_handle_blocking_rename, request_count, slide_facts, staging_folder,
    stored_paths, submit_one_article, wait_for_condition, wait_for_job, wait_for_terminal,
    DurableHarness, EngineHarness, TestArticle, TestResponse, TestSite, VALID_PNG, VALID_WEBP,
};
use hentaipaw_engine::{
    ClearanceOutcome, DownloaderEngine, EngineSnapshot, ErrorCode, JobProgress, JobStatus,
    RetryPolicy, Settings, Url,
};

fn publish_article(site: &TestSite, article_id: u64, slide_count: u32) -> Vec<String> {
    let mut article = TestArticle::new(article_id);
    let mut paths = Vec::new();
    for number in 1..=slide_count {
        let path = format!("/cdn/{article_id}/{number}.webp");
        site.serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        article.slide_urls.push(site.url(&path));
        paths.push(path);
    }
    site.publish(&article);
    paths
}

fn article_url(site: &TestSite, article_id: u64) -> String {
    site.url(&format!("/articles/{article_id}"))
}

fn viewer_path(article_id: u64) -> String {
    format!("/viewer?articleId={article_id}&page=1")
}

fn status_of(snapshot: &EngineSnapshot, job_id: &str) -> JobStatus {
    snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .unwrap_or_else(|| panic!("job {job_id} missing from snapshot"))
        .status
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

async fn submit_urls(engine: &DownloaderEngine, site: &TestSite, article_ids: &[u64]) {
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

#[tokio::test]
async fn control_commands_only_apply_in_their_states_and_unknown_jobs_are_noops() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    let (a, b, c, e) = (9_800_001u64, 9_800_002u64, 9_800_003u64, 9_800_005u64);
    let a_paths = publish_article(site, a, 1);
    let b_paths = publish_article(site, b, 1);
    publish_article(site, c, 1);
    publish_article(site, e, 1);
    let a_gate = site.hold_response(&a_paths[0]);
    let b_gate = site.hold_response(&b_paths[0]);
    submit_urls(engine, site, &[a, b, c, e]).await;
    let snapshot = engine.snapshot();
    let (a_id, b_id, c_id, e_id) = (
        job_id_for(&snapshot, a),
        job_id_for(&snapshot, b),
        job_id_for(&snapshot, c),
        job_id_for(&snapshot, e),
    );
    wait_for_job(engine, &a_id, |job| {
        job.status == JobStatus::Downloading && job.progress.total == Some(1)
    })
    .await;
    wait_for_job(engine, &b_id, |job| {
        job.status == JobStatus::Downloading && job.progress.total == Some(1)
    })
    .await;
    assert_eq!(status_of(&engine.snapshot(), &c_id), JobStatus::Queued);
    assert_eq!(status_of(&engine.snapshot(), &e_id), JobStatus::Queued);

    // 통하지 않는 상태와 없는 작업은 스냅샷을 바꾸지 않는다.
    let before = engine.snapshot();
    assert_eq!(engine.retry_job(&c_id).await.unwrap(), before);
    assert_eq!(engine.start_over_job(&c_id).await.unwrap(), before);
    assert_eq!(engine.resume_job(&c_id).await.unwrap(), before);
    for missing in ["missing-job", ""] {
        assert_eq!(engine.pause_job(missing).await.unwrap(), before);
        assert_eq!(engine.resume_job(missing).await.unwrap(), before);
        assert_eq!(engine.cancel_job(missing).await.unwrap(), before);
        assert_eq!(engine.retry_job(missing).await.unwrap(), before);
        assert_eq!(engine.start_over_job(missing).await.unwrap(), before);
    }

    // queued -> paused.
    let paused = engine.pause_job(&c_id).await.unwrap();
    assert_eq!(status_of(&paused, &c_id), JobStatus::Paused);
    let paused_snapshot = engine.snapshot();
    assert_eq!(engine.pause_job(&c_id).await.unwrap(), paused_snapshot);
    assert_eq!(engine.retry_job(&c_id).await.unwrap(), paused_snapshot);
    assert_eq!(engine.start_over_job(&c_id).await.unwrap(), paused_snapshot);

    // paused -> queued (두 슬롯이 차 있어 곧바로 실행되지는 않는다).
    let resumed = engine.resume_job(&c_id).await.unwrap();
    assert_eq!(status_of(&resumed, &c_id), JobStatus::Queued);
    let resumed_snapshot = engine.snapshot();
    assert_eq!(engine.resume_job(&c_id).await.unwrap(), resumed_snapshot);

    // paused -> cancelled.
    let paused_again = engine.pause_job(&c_id).await.unwrap();
    assert_eq!(status_of(&paused_again, &c_id), JobStatus::Paused);
    let cancelled = engine.cancel_job(&c_id).await.unwrap();
    assert_eq!(status_of(&cancelled, &c_id), JobStatus::Cancelled);
    let cancelled_snapshot = engine.snapshot();
    for result in [
        engine.pause_job(&c_id).await.unwrap(),
        engine.resume_job(&c_id).await.unwrap(),
        engine.retry_job(&c_id).await.unwrap(),
        engine.start_over_job(&c_id).await.unwrap(),
        engine.cancel_job(&c_id).await.unwrap(),
    ] {
        assert_eq!(result, cancelled_snapshot);
    }

    // queued -> cancelled. 대기 중인 작업을 취소하면 새 요청을 보내지 않는다.
    let cancelled_queued = engine.cancel_job(&e_id).await.unwrap();
    assert_eq!(status_of(&cancelled_queued, &e_id), JobStatus::Cancelled);
    assert_eq!(request_count(site, &format!("/articles/{e}")), 0);

    a_gate.release();
    b_gate.release();
    wait_for_terminal(engine, &a_id).await;
    wait_for_terminal(engine, &b_id).await;
    let completed_snapshot = engine.snapshot();
    for result in [
        engine.pause_job(&a_id).await.unwrap(),
        engine.resume_job(&a_id).await.unwrap(),
        engine.cancel_job(&a_id).await.unwrap(),
        engine.retry_job(&a_id).await.unwrap(),
        engine.start_over_job(&a_id).await.unwrap(),
    ] {
        assert_eq!(result, completed_snapshot);
    }

    // failed 작업에는 pause/resume/cancel이 통하지 않는다.
    let d = 9_800_004u64;
    site.serve(&format!("/articles/{d}"), TestResponse::status(404));
    let failed = submit_one_article(engine, &article_url(site, d)).await;
    wait_for_terminal(engine, &failed.id).await;
    let failed_snapshot = engine.snapshot();
    for result in [
        engine.pause_job(&failed.id).await.unwrap(),
        engine.resume_job(&failed.id).await.unwrap(),
        engine.cancel_job(&failed.id).await.unwrap(),
    ] {
        assert_eq!(result, failed_snapshot);
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn pause_frees_the_slot_for_the_next_queued_job_and_resume_continues_from_verified_slides() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    let (a, b, c) = (9_800_101u64, 9_800_102u64, 9_800_103u64);
    let a_paths = publish_article(site, a, 3);
    let b_paths = publish_article(site, b, 2);
    publish_article(site, c, 1);
    let a_slide_two = site.hold_response(&a_paths[1]);
    let b_article = site.hold_response(&format!("/articles/{b}"));
    submit_urls(engine, site, &[a, b, c]).await;
    let snapshot = engine.snapshot();
    let (a_id, b_id, c_id) = (
        job_id_for(&snapshot, a),
        job_id_for(&snapshot, b),
        job_id_for(&snapshot, c),
    );
    wait_for_job(engine, &a_id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(3),
                }
    })
    .await;
    wait_for_condition("paused job's pending Slide 2 request", || {
        request_count(site, &a_paths[1]) == 1
    })
    .await;

    let paused = engine.pause_job(&a_id).await.unwrap();
    let paused_job = paused.jobs.iter().find(|job| job.id == a_id).unwrap();
    assert_eq!(paused_job.status, JobStatus::Paused);
    assert_eq!(
        paused_job.progress,
        JobProgress {
            completed: 1,
            total: Some(3),
        },
        "일시정지한 작업은 받은 Slide 수를 보여 준다"
    );
    assert!(paused_job.error.is_none());

    // 빈 자리는 다음 대기 작업이 바로 쓴다. 이전 작업의 막힌 응답을 풀지 않아도 된다.
    wait_for_job(engine, &c_id, |job| {
        matches!(job.status, JobStatus::Resolving | JobStatus::Downloading)
    })
    .await;
    wait_for_condition("queued job C starts after pause", || {
        request_count(site, &format!("/articles/{c}")) == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        request_count(site, &a_paths[1]),
        1,
        "일시정지를 받아들인 뒤 그 작업은 새 요청을 보내지 않는다"
    );
    assert_eq!(status_of(&engine.snapshot(), &a_id), JobStatus::Paused);

    a_slide_two.release();
    b_article.release();
    wait_for_terminal(engine, &c_id).await;
    wait_for_terminal(engine, &b_id).await;

    let resume_gate = site.hold_response(&a_paths[1]);
    engine.resume_job(&a_id).await.unwrap();
    wait_for_condition("resumed job re-reads the viewer", || {
        request_count(site, &viewer_path(a)) == 2
    })
    .await;
    wait_for_job(engine, &a_id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(3),
                }
    })
    .await;
    wait_for_condition("resumed job requests only the missing Slide 2", || {
        request_count(site, &a_paths[1]) == 2
    })
    .await;
    assert_eq!(
        request_count(site, &a_paths[0]),
        1,
        "검증된 Slide 1은 다시 받지 않는다"
    );
    assert_eq!(request_count(site, &a_paths[2]), 0);
    assert!(!harness.download_root().join(a.to_string()).exists());
    resume_gate.release();
    let completed = wait_for_terminal(engine, &a_id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.progress,
        JobProgress {
            completed: 3,
            total: Some(3),
        }
    );
    assert_eq!(request_count(site, &a_paths[0]), 1);
    assert_eq!(request_count(site, &a_paths[1]), 2);
    assert_eq!(request_count(site, &a_paths[2]), 1);
    assert_eq!(request_count(site, &format!("/articles/{a}")), 1);
    assert_eq!(request_count(site, &viewer_path(a)), 2);
    let folder = completed.output_folder.expect("output folder");
    assert_eq!(
        list_dir_sorted(&folder),
        vec![
            "001.webp",
            "002.webp",
            "003.webp",
            "ComicInfo.xml",
            "info.json"
        ]
    );
    // 작업 B와 C도 정상 완료된다.
    let completed_b = wait_for_terminal(engine, &b_id).await;
    assert_eq!(completed_b.status, JobStatus::Completed);
    assert_eq!(request_count(site, &b_paths[0]), 1);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn paused_job_stays_paused_across_restart_and_resumes_with_progress() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let article_id = 9_800_201u64;
    let paths = publish_article(&harness.site, article_id, 3);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(3),
                }
    })
    .await;
    wait_for_condition("first pending Slide 2 request", || {
        request_count(&harness.site, &paths[1]) == 1
    })
    .await;
    harness.engine().pause_job(&submitted.id).await.unwrap();
    harness.close().await;
    gate.release();

    let requests_before_reopen = harness.site.request_paths().len();
    harness.open().await;
    let paused = wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Paused
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(3),
                }
    })
    .await;
    assert_eq!(paused.status, JobStatus::Paused);
    assert!(paused.output_folder.is_none());
    assert!(paused.error.is_none());
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_reopen,
        "일시정지한 작업은 다시 켠 뒤 스스로 시작하지 않는다"
    );
    assert_eq!(
        status_of(&harness.engine().snapshot(), &submitted.id),
        JobStatus::Paused
    );

    harness.engine().resume_job(&submitted.id).await.unwrap();
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.progress,
        JobProgress {
            completed: 3,
            total: Some(3),
        }
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[1]), 2);
    assert_eq!(request_count(&harness.site, &paths[2]), 1);
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1
    );
    assert_eq!(
        request_count(&harness.site, &viewer_path(article_id)),
        2,
        "재개한 작업은 viewer를 다시 읽어 저장된 Slide Sequence와 비교한다"
    );
    assert_eq!(
        list_dir_sorted(completed.output_folder.as_ref().expect("output folder")),
        vec![
            "001.webp",
            "002.webp",
            "003.webp",
            "ComicInfo.xml",
            "info.json"
        ]
    );
    harness.close().await;
}

#[tokio::test]
async fn cancel_deletes_only_its_temp_files_and_it_can_be_added_again_after_restart() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let (a, b) = (9_800_301u64, 9_800_302u64);
    let a_paths = publish_article(&harness.site, a, 2);
    let b_paths = publish_article(&harness.site, b, 2);
    let keep = harness.default_download_root.join("keep.txt");
    std::fs::create_dir_all(&harness.default_download_root).expect("create download root");
    std::fs::write(&keep, b"user file").expect("write user file");
    let a_gate = harness.site.hold_response(&a_paths[1]);
    let b_gate = harness.site.hold_response(&b_paths[1]);
    submit_urls(harness.engine(), &harness.site, &[a, b]).await;
    let snapshot = harness.engine().snapshot();
    let a_id = job_id_for(&snapshot, a);
    let b_id = job_id_for(&snapshot, b);
    for (id, paths) in [(&a_id, &a_paths), (&b_id, &b_paths)] {
        wait_for_job(harness.engine(), id, |job| {
            job.status == JobStatus::Downloading
                && job.progress
                    == JobProgress {
                        completed: 1,
                        total: Some(2),
                    }
        })
        .await;
        wait_for_condition("pending Slide 2 request", || {
            request_count(&harness.site, &paths[1]) == 1
        })
        .await;
    }
    let a_staging = staging_folder(&harness.database_path(), &a_id);
    let b_staging = staging_folder(&harness.database_path(), &b_id);
    assert!(a_staging.join("001.webp").is_file());
    assert!(b_staging.join("001.webp").is_file());

    let cancelled = harness.engine().cancel_job(&a_id).await.unwrap();
    let cancelled_job = cancelled
        .jobs
        .iter()
        .find(|job| job.id == a_id)
        .expect("cancelled job");
    assert_eq!(cancelled_job.status, JobStatus::Cancelled);
    assert!(cancelled_job.output_folder.is_none());
    assert!(
        !a_staging.exists(),
        "취소한 작업의 staging 폴더와 받아 둔 임시 파일은 지워진다"
    );
    assert!(
        b_staging.join("001.webp").is_file(),
        "다른 작업의 파일은 건드리지 않는다"
    );
    assert_eq!(
        std::fs::read(&keep).expect("read user file"),
        b"user file",
        "저장 폴더 안의 사용자 파일은 건드리지 않는다"
    );
    assert!(!harness.default_download_root.join(a.to_string()).exists());
    assert!(!harness.default_download_root.join(b.to_string()).exists());

    harness.close().await;
    a_gate.release();
    b_gate.release();
    harness.open().await;
    let completed_b = wait_for_terminal(harness.engine(), &b_id).await;
    assert_eq!(
        completed_b.status,
        JobStatus::Completed,
        "{:?}",
        completed_b.error
    );
    assert_eq!(
        status_of(&harness.engine().snapshot(), &a_id),
        JobStatus::Cancelled,
        "취소한 작업은 앱을 다시 켜도 취소 상태로 남는다"
    );
    let a_requests_before_readd = request_count(&harness.site, &format!("/articles/{a}"));
    assert_eq!(
        a_requests_before_readd, 1,
        "취소한 작업은 다시 시작하지 않는다"
    );
    assert!(!a_staging.exists());

    // 취소한 작품의 URL은 다시 추가할 수 있다.
    let readded = submit_one_article(harness.engine(), &article_url(&harness.site, a)).await;
    assert_ne!(readded.id, a_id);
    let completed_a = wait_for_terminal(harness.engine(), &readded.id).await;
    assert_eq!(
        completed_a.status,
        JobStatus::Completed,
        "{:?}",
        completed_a.error
    );
    let folder = completed_a.output_folder.expect("output folder");
    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    assert_eq!(request_count(&harness.site, &a_paths[0]), 2);
    assert_eq!(request_count(&harness.site, &a_paths[1]), 2);
    assert_eq!(std::fs::read(&keep).expect("read user file"), b"user file");
    harness.close().await;
}

#[tokio::test]
async fn pause_during_the_final_move_wins_without_a_final_folder_and_resume_republishes() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let article_id = 9_800_401u64;
    let paths = publish_article(&harness.site, article_id, 2);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(2),
                }
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("final folder recorded before the move", || {
        stored_paths(&harness.database_path(), &submitted.id)
            .1
            .is_some()
    })
    .await;

    let pause_engine = harness.engine.clone();
    let pause_job_id = submitted.id.clone();
    let pause_task = tokio::spawn(async move { pause_engine.pause_job(&pause_job_id).await });
    let paused = wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Paused
    })
    .await;
    assert_eq!(
        paused.progress,
        JobProgress {
            completed: 2,
            total: Some(2),
        }
    );
    drop(handle);
    let snapshot = pause_task
        .await
        .expect("join pause task")
        .expect("pause succeeds");
    assert_eq!(status_of(&snapshot, &submitted.id), JobStatus::Paused);
    let final_folder = harness.download_root().join(article_id.to_string());
    assert!(
        !final_folder.exists(),
        "최종 폴더로 옮기는 중에 받아들인 일시정지는 최종 폴더 없이 끝난다"
    );
    assert_eq!(
        list_dir_sorted(&staging),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"],
        "최종 폴더는 staging으로 되돌아와야 한다"
    );

    harness.engine.resume_job(&submitted.id).await.unwrap();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(final_folder.as_path())
    );
    assert_eq!(
        list_dir_sorted(&final_folder),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[1]), 1);
    assert_eq!(
        request_count(&harness.site, &viewer_path(article_id)),
        1,
        "모든 Slide가 이미 검증됐으면 재개할 때 요청하지 않는다"
    );
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1
    );
    assert!(!staging.exists());
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn cancel_during_the_final_move_leaves_no_final_folder_and_cleans_the_staging() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let article_id = 9_800_501u64;
    let paths = publish_article(&harness.site, article_id, 2);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(2),
                }
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("final folder recorded before the move", || {
        stored_paths(&harness.database_path(), &submitted.id)
            .1
            .is_some()
    })
    .await;

    let cancel_engine = harness.engine.clone();
    let cancel_job_id = submitted.id.clone();
    let cancel_task = tokio::spawn(async move { cancel_engine.cancel_job(&cancel_job_id).await });
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Cancelled
    })
    .await;
    drop(handle);
    let snapshot = cancel_task
        .await
        .expect("join cancel task")
        .expect("cancel succeeds");
    assert_eq!(status_of(&snapshot, &submitted.id), JobStatus::Cancelled);
    let final_folder = harness.download_root().join(article_id.to_string());
    assert!(
        !final_folder.exists(),
        "최종 폴더로 옮기는 중에 받아들인 취소는 최종 폴더 없이 끝난다"
    );
    assert!(
        !staging.exists(),
        "취소한 작업의 staging과 임시 파일은 지워진다"
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[1]), 1);
    assert_eq!(
        harness
            .engine
            .completed_history()
            .await
            .expect("read history")
            .len(),
        0
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn pause_then_immediate_resume_never_runs_the_same_job_twice() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let article_id = 9_800_601u64;
    let paths = publish_article(&harness.site, article_id, 2);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(2),
                }
    })
    .await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("final folder recorded before the move", || {
        stored_paths(&harness.database_path(), &submitted.id)
            .1
            .is_some()
    })
    .await;

    let pause_engine = harness.engine.clone();
    let pause_job_id = submitted.id.clone();
    let pause_task = tokio::spawn(async move { pause_engine.pause_job(&pause_job_id).await });
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Paused
    })
    .await;
    // 이전 시도가 아직 공개를 되돌리느라 살아 있다. 이때 재개하면 새 시도는
    // 이전 시도가 완전히 끝난 뒤에만 시작해야 한다.
    let resumed = harness.engine.resume_job(&submitted.id).await.unwrap();
    assert_eq!(status_of(&resumed, &submitted.id), JobStatus::Queued);
    drop(handle);
    pause_task
        .await
        .expect("join pause task")
        .expect("pause succeeds");

    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let folder = completed.output_folder.expect("output folder");
    assert_eq!(
        list_dir_sorted(&folder),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[1]), 1);
    assert_eq!(request_count(&harness.site, &viewer_path(article_id)), 1);
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read history");
    assert_eq!(history.len(), 1, "같은 작업이 두 번 완료되면 안 된다");
    assert!(!staging.exists());
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn retry_with_44_of_45_verified_requests_only_the_missing_slide_with_refreshed_urls() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_800_701u64;
    let old_paths = publish_article(site, article_id, 45);
    site.serve(&old_paths[44], TestResponse::status(500));
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::HttpError);
    assert_eq!(error.slide_index, Some(45));
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 44,
            total: Some(45),
        }
    );
    assert_eq!(request_count(site, &old_paths[44]), 4);
    for path in &old_paths[..44] {
        assert_eq!(request_count(site, path), 1);
    }

    // 같은 경로를 유지하고 출처·쿼리·조각만 바꾼 새 URL을 viewer에 둔다.
    let mut fresh_urls = Vec::new();
    for number in 1..=45u32 {
        let mut url = Url::parse(&site.url(&format!("/cdn/{article_id}/{number}.webp")))
            .expect("parse slide URL");
        url.set_host(Some("localhost")).expect("change origin host");
        url.set_query(Some("rev=2"));
        url.set_fragment(Some("fresh"));
        site.serve_url(
            url.as_str(),
            TestResponse::bytes(if number == 45 {
                VALID_PNG.to_vec()
            } else {
                VALID_WEBP.to_vec()
            }),
        );
        fresh_urls.push(url.to_string());
    }
    let mut refreshed = TestArticle::new(article_id);
    refreshed.slide_urls = fresh_urls;
    site.publish(&refreshed);

    harness.engine.retry_job(&submitted.id).await.unwrap();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.progress,
        JobProgress {
            completed: 45,
            total: Some(45),
        }
    );
    assert_eq!(request_count(site, &old_paths[44]), 4);
    assert_eq!(
        request_count(site, &format!("/cdn/{article_id}/45.webp?rev=2")),
        1,
        "새로 읽은 URL로 남은 Slide 하나만 받는다"
    );
    for number in 1..45u32 {
        assert_eq!(
            request_count(site, &format!("/cdn/{article_id}/{number}.webp?rev=2")),
            0,
            "검증된 Slide는 새 URL로도 다시 받지 않는다"
        );
    }
    for path in &old_paths[..44] {
        assert_eq!(request_count(site, path), 1);
    }
    assert_eq!(request_count(site, &viewer_path(article_id)), 2);
    assert_eq!(request_count(site, &format!("/articles/{article_id}")), 1);
    let folder = completed.output_folder.expect("output folder");
    let names = list_dir_sorted(&folder);
    assert_eq!(names.len(), 47, "{names:?}");
    assert!(names.contains(&"ComicInfo.xml".to_string()));
    assert!(names.contains(&"info.json".to_string()));
    assert_eq!(
        std::fs::read(folder.join("045.webp")).expect("read refreshed Slide"),
        VALID_PNG,
        "새로 읽은 URL의 응답을 저장한다"
    );
    assert_eq!(
        std::fs::read(folder.join("001.webp")).expect("read verified Slide"),
        VALID_WEBP
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn changed_slide_sequence_fails_as_article_changed_and_start_over_downloads_the_new_revision()
{
    let mut harness = DurableHarness::start_pristine(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    let captured_template = "captured/{artist}/{title} ({id})";
    harness
        .engine()
        .update_settings(Settings {
            download_root: root.clone(),
            metadata_sidecars: true,
            output_template: captured_template.to_string(),
        })
        .await
        .expect("save captured settings");
    let article_id = 9_800_801u64;
    let old_paths = [
        format!("/cdn/{article_id}/1.webp"),
        format!("/cdn/{article_id}/2.webp"),
        format!("/cdn/{article_id}/3.webp"),
    ];
    for path in [&old_paths[0], &old_paths[2]] {
        harness
            .site
            .serve(path, TestResponse::bytes(VALID_WEBP.to_vec()));
    }
    harness.site.serve(&old_paths[1], TestResponse::status(500));
    std::fs::create_dir_all(&root).expect("create download root");
    std::fs::write(root.join("keep.txt"), b"user file").expect("write user file");
    let mut old_article = TestArticle::new(article_id);
    old_article.title = "Old Title".to_string();
    old_article.artists = vec![(1, "Old Artist".to_string())];
    old_article.slide_urls = old_paths
        .iter()
        .map(|path| harness.site.url(path))
        .collect();
    harness.site.publish(&old_article);

    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let failed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let failed_error = failed.error.expect("failed slide");
    assert_eq!(failed_error.code, ErrorCode::HttpError);
    assert_eq!(failed_error.slide_index, Some(2));
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 1,
            total: Some(3),
        }
    );
    assert_eq!(request_count(&harness.site, &old_paths[1]), 4);
    let old_staging = staging_folder(&harness.database_path(), &submitted.id);
    assert!(old_staging.join("001.webp").is_file());
    let facts_before = slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(facts_before[0].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(facts_before[1].byte_count, None);
    let views_before = request_count(&harness.site, &viewer_path(article_id));
    assert_eq!(views_before, 1);

    // 새 리비전: Slide 수와 경로, 작품 정보가 모두 바뀌었다.
    let new_paths = [
        format!("/cdn/{article_id}/rev2/1.png"),
        format!("/cdn/{article_id}/rev2/2.png"),
    ];
    for path in &new_paths {
        harness
            .site
            .serve(path, TestResponse::bytes(VALID_PNG.to_vec()));
    }
    let mut new_article = TestArticle::new(article_id);
    new_article.title = "New Title".to_string();
    new_article.artists = vec![(2, "New Artist".to_string())];
    new_article.slide_urls = new_paths
        .iter()
        .map(|path| harness.site.url(path))
        .collect();
    harness.site.publish(&new_article);

    // 재시도는 viewer를 다시 읽고 저장된 Slide Sequence와 다르면 article_changed로 끝난다.
    harness.engine().retry_job(&submitted.id).await.unwrap();
    let changed = wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Failed
            && job
                .error
                .as_ref()
                .is_some_and(|error| error.code == ErrorCode::ArticleChanged)
    })
    .await;
    assert!(changed.output_folder.is_none());
    assert_eq!(
        changed.progress,
        JobProgress {
            completed: 1,
            total: Some(3),
        }
    );
    let changed_error = changed.error.expect("article changed error");
    assert!(
        changed_error.message.contains("Slide Sequence"),
        "{}",
        changed_error.message
    );
    assert_eq!(changed_error.slide_index, None);
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1,
        "재시도는 Article을 다시 읽지 않는다"
    );
    assert_eq!(
        request_count(&harness.site, &viewer_path(article_id)),
        views_before + 1
    );
    assert!(!root.join("captured").exists(), "최종 폴더를 만들지 않는다");
    assert_eq!(
        stored_paths(&harness.database_path(), &submitted.id).0,
        Some(old_staging.clone()),
        "받아 둔 기록은 그대로 남는다"
    );
    assert!(old_staging.join("001.webp").is_file());
    assert_eq!(
        slide_facts(&harness.database_path(), &submitted.id),
        facts_before,
        "받아 둔 검증 기록은 그대로 남는다"
    );
    for path in &new_paths {
        assert_eq!(request_count(&harness.site, path), 0);
    }

    // 이전 staging에 남은 미검증 파일과 부분 파일도 처음부터 다시 받을 때 버린다.
    std::fs::write(old_staging.join("002.webp"), b"partial").expect("write partial file");
    std::fs::write(old_staging.join("002.webp.part"), b"partial").expect("write partial part");

    // 현재 설정을 바꿔도 처음부터 다시 받기는 추가할 때의 설정을 그대로 쓴다.
    let other_root = root.with_file_name("other-root");
    harness
        .engine()
        .update_settings(Settings {
            download_root: other_root.clone(),
            metadata_sidecars: false,
            output_template: "{id}".to_string(),
        })
        .await
        .expect("change current settings");

    harness
        .engine()
        .start_over_job(&submitted.id)
        .await
        .unwrap();
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.progress,
        JobProgress {
            completed: 2,
            total: Some(2),
        }
    );
    let expected = root
        .join("captured")
        .join("New Artist")
        .join(format!("New Title ({article_id})"));
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(expected.as_path()),
        "처음부터 다시 받기는 추가할 때의 저장 폴더와 이름 규칙을 쓴다"
    );
    assert_eq!(
        list_dir_sorted(&expected),
        vec!["001.png", "002.png", "ComicInfo.xml", "info.json"],
        "처음부터 다시 받기는 추가할 때의 Metadata Sidecar 설정을 쓴다"
    );
    for name in ["001.png", "002.png"] {
        assert_eq!(
            std::fs::read(expected.join(name)).expect("read new Slide"),
            VALID_PNG
        );
    }
    let xml = std::fs::read_to_string(expected.join("ComicInfo.xml")).expect("read ComicInfo");
    assert!(xml.contains("<Title>New Title</Title>"), "{xml}");
    assert!(xml.contains("New Artist"), "{xml}");
    assert!(!xml.contains("Old Title"), "{xml}");
    let info = std::fs::read_to_string(expected.join("info.json")).expect("read info.json");
    assert!(info.contains("New Title"), "{info}");
    assert!(!info.contains("Old Title"), "{info}");
    assert!(
        !old_staging.exists(),
        "처음부터 다시 받기는 이전 임시 파일을 버린다"
    );
    assert!(
        list_dir_sorted(&other_root).is_empty(),
        "현재 설정의 저장 폴더에 작업물을 쓰지 않는다"
    );
    assert_eq!(
        std::fs::read(root.join("keep.txt")).expect("read user file"),
        b"user file"
    );
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        2,
        "처음부터 다시 받기는 Article 정보를 새로 읽는다"
    );
    assert_eq!(
        request_count(&harness.site, &viewer_path(article_id)),
        views_before + 2,
        "처음부터 다시 받기는 viewer의 Slide Sequence를 새로 읽는다"
    );
    assert_eq!(request_count(&harness.site, &old_paths[0]), 1);
    assert_eq!(request_count(&harness.site, &old_paths[2]), 0);
    assert_eq!(request_count(&harness.site, &new_paths[0]), 1);
    assert_eq!(request_count(&harness.site, &new_paths[1]), 1);
    harness.close().await;
}

#[tokio::test]
async fn viewer_read_failure_keeps_progress_and_a_later_retry_recovers() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_800_901u64;
    let paths = publish_article(site, article_id, 3);
    site.serve(&paths[1], TestResponse::status(404));
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    let error = failed.error.expect("missing Slide error");
    assert_eq!(error.code, ErrorCode::NotFound);
    assert_eq!(error.slide_index, Some(2));
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 1,
            total: Some(3),
        }
    );
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    assert!(staging.join("001.webp").is_file());
    let facts_before = slide_facts(&harness.database_path(), &submitted.id);
    let views_before = request_count(site, &viewer_path(article_id));
    let slide_two_before = request_count(site, &paths[1]);

    // 비교에 필요한 viewer 문서를 읽지 못하면 그 오류로 끝나고 기록은 남는다.
    site.serve(&viewer_path(article_id), TestResponse::status(403));
    harness.engine.retry_job(&submitted.id).await.unwrap();
    let failed_again = wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Failed
            && job
                .error
                .as_ref()
                .is_some_and(|error| error.code == ErrorCode::AccessDenied)
    })
    .await;
    assert_eq!(
        failed_again.error.as_ref().unwrap().code,
        ErrorCode::AccessDenied
    );
    assert_eq!(
        failed_again.progress,
        JobProgress {
            completed: 1,
            total: Some(3),
        }
    );
    assert_eq!(
        request_count(site, &viewer_path(article_id)),
        views_before + 1,
        "viewer 403은 자동 재시도하지 않는다"
    );
    assert_eq!(request_count(site, &paths[1]), slide_two_before);
    assert_eq!(
        slide_facts(&harness.database_path(), &submitted.id),
        facts_before,
        "viewer 오류는 받아 둔 기록을 바꾸지 않는다"
    );
    assert!(staging.join("001.webp").is_file());
    assert!(failed_again.output_folder.is_none());
    assert!(!harness
        .download_root()
        .join(article_id.to_string())
        .exists());

    // viewer가 같은 Slide Sequence로 돌아오면 남은 Slide만 받아 완료한다.
    let mut article = TestArticle::new(article_id);
    article.slide_urls = paths.iter().map(|path| site.url(path)).collect();
    site.publish(&article);
    site.serve(&paths[1], TestResponse::bytes(VALID_WEBP.to_vec()));
    harness.engine.retry_job(&submitted.id).await.unwrap();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(request_count(site, &paths[0]), 1);
    assert_eq!(request_count(site, &paths[1]), 2);
    assert_eq!(request_count(site, &paths[2]), 1);
    assert_eq!(
        request_count(site, &viewer_path(article_id)),
        views_before + 2
    );
    assert_eq!(request_count(site, &format!("/articles/{article_id}")), 1);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn resumed_jobs_rejoin_the_queue_in_original_order_within_the_active_limit() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let site = &harness.site;
    let engine = &harness.engine;
    let ids = [9_801_001u64, 9_801_002, 9_801_003, 9_801_004];
    let mut paths = Vec::new();
    let mut gates = Vec::new();
    for id in ids {
        let path = publish_article(site, id, 1);
        let gate = site.hold_response(&path[0]);
        paths.push(path);
        gates.push(Some(gate));
    }
    submit_urls(engine, site, &ids).await;
    let snapshot = engine.snapshot();
    let job_ids = ids
        .iter()
        .map(|id| job_id_for(&snapshot, *id))
        .collect::<Vec<_>>();
    for job_id in job_ids.iter().take(2) {
        wait_for_job(engine, job_id, |job| {
            job.status == JobStatus::Downloading && job.progress.total == Some(1)
        })
        .await;
    }
    assert_eq!(
        status_of(&engine.snapshot(), &job_ids[2]),
        JobStatus::Queued
    );
    assert_eq!(
        status_of(&engine.snapshot(), &job_ids[3]),
        JobStatus::Queued
    );

    // A를 일시정지하면 C가, B를 일시정지하면 D가 빈 자리를 쓴다.
    engine.pause_job(&job_ids[0]).await.unwrap();
    wait_for_job(engine, &job_ids[2], |job| {
        job.status == JobStatus::Downloading && job.progress.total == Some(1)
    })
    .await;
    assert_eq!(
        status_of(&engine.snapshot(), &job_ids[3]),
        JobStatus::Queued
    );
    gates[0].take().expect("A gate").release();

    engine.pause_job(&job_ids[1]).await.unwrap();
    wait_for_job(engine, &job_ids[3], |job| {
        job.status == JobStatus::Downloading && job.progress.total == Some(1)
    })
    .await;
    gates[1].take().expect("B gate").release();

    // 재개한 A와 B는 원래 추가한 순서대로 대기열에 돌아가고, 두 슬롯이
    // 차 있으므로 C와 D가 끝날 때까지 기다린다.
    gates[0] = Some(site.hold_response(&paths[0][0]));
    gates[1] = Some(site.hold_response(&paths[1][0]));
    engine.resume_job(&job_ids[0]).await.unwrap();
    assert_eq!(
        status_of(&engine.snapshot(), &job_ids[0]),
        JobStatus::Queued
    );
    engine.resume_job(&job_ids[1]).await.unwrap();
    let waiting = engine.snapshot();
    assert_eq!(status_of(&waiting, &job_ids[0]), JobStatus::Queued);
    assert_eq!(status_of(&waiting, &job_ids[1]), JobStatus::Queued);

    // C가 끝나면 원래 순서가 더 앞선 A가 먼저 시작한다.
    gates[2].take().expect("C gate").release();
    wait_for_terminal(engine, &job_ids[2]).await;
    wait_for_condition("resumed A becomes active before B", || {
        request_count(site, &paths[0][0]) == 2
    })
    .await;
    wait_for_job(engine, &job_ids[0], |job| {
        job.status == JobStatus::Downloading && job.progress.total == Some(1)
    })
    .await;
    let after_c = engine.snapshot();
    assert_eq!(status_of(&after_c, &job_ids[2]), JobStatus::Completed);
    assert_eq!(status_of(&after_c, &job_ids[3]), JobStatus::Downloading);
    assert_eq!(
        status_of(&after_c, &job_ids[1]),
        JobStatus::Queued,
        "B는 A와 D 뒤에서 기다린다"
    );

    // D가 끝나면 B가 시작한다.
    gates[3].take().expect("D gate").release();
    wait_for_terminal(engine, &job_ids[3]).await;
    wait_for_condition("resumed B becomes active", || {
        request_count(site, &paths[1][0]) == 2
    })
    .await;
    wait_for_job(engine, &job_ids[1], |job| {
        job.status == JobStatus::Downloading && job.progress.total == Some(1)
    })
    .await;

    gates[0].take().expect("new A gate").release();
    gates[1].take().expect("new B gate").release();
    for job_id in &job_ids {
        let completed = wait_for_terminal(engine, job_id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{}: {:?}",
            completed.id,
            completed.error
        );
    }
    for (index, id) in ids.iter().enumerate() {
        let job_id = &job_ids[index];
        assert_eq!(request_count(site, &format!("/articles/{id}")), 1);
        let expected_viewer = if index < 2 { 2 } else { 1 };
        assert_eq!(request_count(site, &viewer_path(*id)), expected_viewer);
        let slide_count = if index < 2 { 2 } else { 1 };
        assert_eq!(request_count(site, &paths[index][0]), slide_count);
        let _ = job_id;
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn transition_storage_failure_keeps_the_original_state_and_a_later_attempt_succeeds() {
    // 일시정지 상태 저장 실패.
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_801_101u64;
    let paths = publish_article(site, article_id, 2);
    let gate = site.hold_response(&paths[1]);
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Downloading
            && job.progress
                == JobProgress {
                    completed: 1,
                    total: Some(2),
                }
    })
    .await;
    install_trigger(
        &harness.database_path(),
        "CREATE TRIGGER refuse_pause BEFORE UPDATE ON jobs
         WHEN OLD.id = 'job-1' AND NEW.status = 'paused'
         BEGIN SELECT RAISE(ABORT, 'pause blocked'); END;",
    );
    let before = harness.engine.snapshot();
    let error = harness
        .engine
        .pause_job(&submitted.id)
        .await
        .expect_err("pause must fail when the state cannot be saved");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert_eq!(
        harness.engine.snapshot(),
        before,
        "저장하지 못한 전이는 스냅샷과 작업 상태를 바꾸지 않는다"
    );
    assert_eq!(status_of(&before, &submitted.id), JobStatus::Downloading);
    drop_trigger(&harness.database_path(), "refuse_pause");
    gate.release();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    harness.engine.shutdown().await;

    // 처음부터 다시 받기 상태 저장 실패.
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_801_102u64;
    let paths = publish_article(site, article_id, 2);
    site.serve(&paths[1], TestResponse::status(404));
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(
        failed.progress,
        JobProgress {
            completed: 1,
            total: Some(2),
        }
    );
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let facts_before = slide_facts(&harness.database_path(), &submitted.id);
    install_trigger(
        &harness.database_path(),
        "CREATE TRIGGER refuse_start_over BEFORE UPDATE ON jobs
         WHEN OLD.id = 'job-1' AND OLD.status = 'failed'
              AND NEW.status IN ('queued', 'resolving')
         BEGIN SELECT RAISE(ABORT, 'start over blocked'); END;",
    );
    let before = harness.engine.snapshot();
    let error = harness
        .engine
        .start_over_job(&submitted.id)
        .await
        .expect_err("start over must fail when the state cannot be saved");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert_eq!(harness.engine.snapshot(), before);
    assert_eq!(
        slide_facts(&harness.database_path(), &submitted.id),
        facts_before,
        "저장하지 못한 처음부터 다시 받기는 검증 기록을 지우지 않는다"
    );
    assert!(staging.join("001.webp").is_file());
    assert_eq!(
        stored_paths(&harness.database_path(), &submitted.id).0,
        Some(staging.clone())
    );
    assert_eq!(
        stored_paths(&harness.database_path(), &submitted.id).1,
        None
    );
    drop_trigger(&harness.database_path(), "refuse_start_over");
    site.serve(&paths[1], TestResponse::bytes(VALID_WEBP.to_vec()));
    harness.engine.start_over_job(&submitted.id).await.unwrap();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert!(!staging.exists());
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn reordered_or_changed_slide_paths_fail_as_article_changed_without_touching_progress() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_802_401u64;
    let paths = publish_article(site, article_id, 3);
    site.serve(&paths[1], TestResponse::status(404));
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let failed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(failed.error.unwrap().code, ErrorCode::NotFound);
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    let facts = slide_facts(&harness.database_path(), &submitted.id);

    // 같은 Slide 수와 경로지만 순서가 다르면 article_changed.
    let mut reordered = TestArticle::new(article_id);
    reordered.slide_urls = vec![
        site.url(&paths[0]),
        site.url(&paths[2]),
        site.url(&paths[1]),
    ];
    site.publish(&reordered);
    harness.engine.retry_job(&submitted.id).await.unwrap();
    let changed_order = wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Failed
            && job
                .error
                .as_ref()
                .is_some_and(|error| error.code == ErrorCode::ArticleChanged)
    })
    .await;
    assert_eq!(
        changed_order.progress,
        JobProgress {
            completed: 1,
            total: Some(3),
        }
    );
    assert_eq!(slide_facts(&harness.database_path(), &submitted.id), facts);
    assert!(staging.join("001.webp").is_file());
    assert!(!harness
        .download_root()
        .join(article_id.to_string())
        .exists());
    assert_eq!(
        request_count(site, &viewer_path(article_id)),
        2,
        "순서 비교를 위해 viewer를 다시 읽는다"
    );

    // 같은 수와 순서지만 경로 하나가 다르면 article_changed.
    let mut moved = TestArticle::new(article_id);
    moved.slide_urls = vec![
        site.url(&paths[0]),
        site.url(&format!("/cdn/{article_id}/moved/2.webp")),
        site.url(&paths[2]),
    ];
    site.publish(&moved);
    harness.engine.retry_job(&submitted.id).await.unwrap();
    let changed_path = wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Failed
            && job
                .error
                .as_ref()
                .is_some_and(|error| error.code == ErrorCode::ArticleChanged)
    })
    .await;
    assert_eq!(
        changed_path
            .error
            .as_ref()
            .and_then(|error| error.slide_index),
        None
    );
    assert_eq!(
        changed_path.progress,
        JobProgress {
            completed: 1,
            total: Some(3),
        }
    );
    assert_eq!(slide_facts(&harness.database_path(), &submitted.id), facts);
    assert!(staging.join("001.webp").is_file());
    assert_eq!(
        request_count(site, &viewer_path(article_id)),
        3,
        "경로 비교를 위해 viewer를 다시 읽는다"
    );
    assert_eq!(request_count(site, &paths[2]), 0);
    harness.engine.shutdown().await;
}

fn retry_wait_policy() -> RetryPolicy {
    RetryPolicy {
        response_retry_initial_delay: Duration::from_secs(3),
        response_retry_max_delay: Duration::from_secs(6),
        ..RetryPolicy::default()
    }
}

async fn start_waiting_on_retry(article_id: u64) -> (EngineHarness, u64) {
    let harness = EngineHarness::start_with_policy(
        ClearanceOutcome::Unavailable,
        Duration::from_secs(5),
        retry_wait_policy(),
    )
    .await;
    harness.use_id_template().await;
    publish_article(&harness.site, article_id, 1);
    harness.site.serve_sequence(
        &format!("/articles/{article_id}"),
        vec![TestResponse::status(503)],
    );
    (harness, article_id)
}

#[tokio::test]
async fn pause_cancel_and_shutdown_interrupt_a_retry_wait_immediately() {
    // 일시정지 뒤 재개.
    let (harness, article_id) = start_waiting_on_retry(9_802_301u64).await;
    let site = &harness.site;
    let engine = &harness.engine;
    let submitted = submit_one_article(engine, &article_url(site, article_id)).await;
    wait_for_condition("first attempt before retry wait", || {
        request_count(site, &format!("/articles/{article_id}")) == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let started = Instant::now();
    let paused = engine.pause_job(&submitted.id).await.unwrap();
    assert_eq!(status_of(&paused, &submitted.id), JobStatus::Paused);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "재시도 대기 중 일시정지는 바로 통한다: {:?}",
        started.elapsed()
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        request_count(site, &format!("/articles/{article_id}")),
        1,
        "일시정지 뒤 자동 재시도를 보내지 않는다"
    );
    engine.resume_job(&submitted.id).await.unwrap();
    let completed = wait_for_terminal(engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(request_count(site, &format!("/articles/{article_id}")), 2);
    engine.shutdown().await;

    // 취소.
    let (harness, article_id) = start_waiting_on_retry(9_802_302u64).await;
    let site = &harness.site;
    let engine = &harness.engine;
    let submitted = submit_one_article(engine, &article_url(site, article_id)).await;
    wait_for_condition("first attempt before retry wait", || {
        request_count(site, &format!("/articles/{article_id}")) == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let started = Instant::now();
    let cancelled = engine.cancel_job(&submitted.id).await.unwrap();
    assert_eq!(status_of(&cancelled, &submitted.id), JobStatus::Cancelled);
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "재시도 대기 중 취소는 바로 통한다: {:?}",
        started.elapsed()
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        request_count(site, &format!("/articles/{article_id}")),
        1,
        "취소 뒤 자동 재시도를 보내지 않는다"
    );
    assert_eq!(
        status_of(&engine.snapshot(), &submitted.id),
        JobStatus::Cancelled
    );
    engine.shutdown().await;

    // 앱 종료.
    let (harness, article_id) = start_waiting_on_retry(9_802_303u64).await;
    let site = &harness.site;
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_for_condition("first attempt before retry wait", || {
        request_count(site, &format!("/articles/{article_id}")) == 1
    })
    .await;
    tokio::time::sleep(Duration::from_millis(80)).await;
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(1), harness.engine.shutdown())
        .await
        .expect("재시도 대기 중 종료는 바로 통한다");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "shutdown waited for the retry backoff: {:?}",
        started.elapsed()
    );
    tokio::time::sleep(Duration::from_millis(250)).await;
    assert_eq!(
        request_count(site, &format!("/articles/{article_id}")),
        1,
        "종료 뒤 자동 재시도를 보내지 않는다"
    );
    let _ = submitted;
}
