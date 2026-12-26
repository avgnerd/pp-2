use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::Connection;

use crate::support::{wait_for_terminal, DurableHarness, TestArticle, TestResponse, VALID_WEBP};
use hentaipaw_engine::{
    ClearanceOutcome, DownloaderEngine, EngineSnapshot, ErrorCode, JobProgress, JobStatus,
    SubmissionResult,
};

fn publish_article(harness: &DurableHarness, article_id: u64, slides: u32) {
    let mut article = TestArticle::new(article_id);
    for number in 1..=slides {
        let path = format!("/cdn/{article_id}/{number}.webp");
        harness
            .site
            .serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        article.slide_urls.push(harness.site.url(&path));
    }
    harness.site.publish(&article);
}

fn article_url(harness: &DurableHarness, article_id: u64) -> String {
    harness.site.url(&format!("/articles/{article_id}"))
}

async fn submit(harness: &DurableHarness, input: &str) -> SubmissionResult {
    harness
        .engine()
        .submit_text(input)
        .await
        .expect("submit_text should succeed")
}

async fn wait_for_snapshot<F>(
    engine: &DownloaderEngine,
    label: &str,
    mut condition: F,
) -> EngineSnapshot
where
    F: FnMut(&EngineSnapshot) -> bool,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let snapshot = engine.snapshot();
        if condition(&snapshot) {
            return snapshot;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {label}; current jobs: {:?}",
            snapshot
                .jobs
                .iter()
                .map(|job| (
                    job.id.clone(),
                    job.status,
                    job.progress.completed,
                    job.progress.total
                ))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait_until_all_terminal(
    engine: &DownloaderEngine,
    expected_jobs: usize,
    label: &str,
) -> EngineSnapshot {
    wait_for_snapshot(engine, label, |snapshot| {
        snapshot.jobs.len() == expected_jobs
            && snapshot.jobs.iter().all(|job| job.status.is_terminal())
    })
    .await
}

async fn wait_for_file(path: &std::path::Path) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if path.is_file() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn job<'a>(snapshot: &'a EngineSnapshot, id: &str) -> &'a hentaipaw_engine::DownloadJob {
    snapshot
        .jobs
        .iter()
        .find(|job| job.id == id)
        .unwrap_or_else(|| panic!("job {id} missing from snapshot"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settings_snapshot_and_progress_stay_responsive_during_a_blocked_submission() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let active_id = 9_710_001u64;
    let new_id = 9_710_002u64;
    publish_article(&harness, active_id, 3);
    publish_article(&harness, new_id, 1);
    let slide_two = format!("/cdn/{active_id}/2.webp");
    let slide_three = format!("/cdn/{active_id}/3.webp");
    let gate_two = harness.site.hold_response(&slide_two);
    let gate_three = harness.site.hold_response(&slide_three);

    let active_result = submit(&harness, &article_url(&harness, active_id)).await;
    assert_eq!(active_result.added.len(), 1);
    let active_job_id = active_result.added[0].job_id.clone();
    let engine = harness.engine().clone();
    wait_for_snapshot(&engine, "active job at 1/3", |snapshot| {
        job(snapshot, &active_job_id).status == JobStatus::Downloading
            && job(snapshot, &active_job_id).progress
                == JobProgress {
                    completed: 1,
                    total: Some(3),
                }
    })
    .await;
    let before_submission = engine.snapshot();

    // 외부에서 SQLite writer lock을 잡아 제출이 데이터베이스 트랜잭션 안에서
    // 기다리게 한다.
    let blocker = Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    let new_url = article_url(&harness, new_id);
    let submit_engine = engine.clone();
    let mut submit_task = tokio::spawn(async move { submit_engine.submit_text(&new_url).await });
    let submission_pending_while_locked =
        tokio::time::timeout(Duration::from_millis(150), &mut submit_task)
            .await
            .is_err();
    assert!(
        submission_pending_while_locked,
        "the external writer lock must keep the submission pending"
    );

    let settings_engine = engine.clone();
    let settings_call = tokio::task::spawn_blocking(move || {
        let started = Instant::now();
        let settings = settings_engine.settings();
        (settings, started.elapsed())
    });
    let settings_while_locked =
        tokio::time::timeout(Duration::from_millis(600), settings_call).await;
    let snapshot_while_locked = engine.snapshot();

    gate_two.release();
    let progress_while_locked = tokio::time::timeout(
        Duration::from_secs(2),
        wait_for_snapshot(
            &engine,
            "active job at 2/3 while submission waits",
            |snapshot| {
                job(snapshot, &active_job_id).status == JobStatus::Downloading
                    && job(snapshot, &active_job_id).progress
                        == JobProgress {
                            completed: 2,
                            total: Some(3),
                        }
            },
        ),
    )
    .await;

    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);
    let submission_result = tokio::time::timeout(Duration::from_secs(10), &mut submit_task)
        .await
        .expect("the submission must finish after the writer lock is released")
        .expect("join submission")
        .expect("submit new Article");
    assert_eq!(submission_result.added.len(), 1);
    let after_submission = engine.snapshot();
    let active_after_submission = job(&after_submission, &active_job_id).clone();
    assert_eq!(
        active_after_submission.progress,
        JobProgress {
            completed: 2,
            total: Some(3),
        },
        "a progress update made during the blocked submission must survive its snapshot"
    );
    assert_eq!(active_after_submission.status, JobStatus::Downloading);

    gate_three.release();
    let final_snapshot =
        wait_until_all_terminal(&engine, 2, "both jobs after the blocked submission").await;
    assert!(
        final_snapshot
            .jobs
            .iter()
            .all(|job| job.status == JobStatus::Completed),
        "{:?}",
        final_snapshot.jobs
    );
    assert_eq!(
        job(&final_snapshot, &active_job_id).progress,
        JobProgress {
            completed: 3,
            total: Some(3),
        }
    );

    let (settings_returned, settings_elapsed) = match settings_while_locked {
        Ok(Ok(returned)) => returned,
        Ok(Err(error)) => panic!("settings worker failed: {error}"),
        Err(_) => panic!(
            "settings() was blocked while the submission waited on SQLite (held the state mutex during the write)"
        ),
    };
    assert_eq!(
        settings_returned.download_root,
        harness.default_download_root
    );
    assert!(
        settings_elapsed < Duration::from_millis(600),
        "settings() took {settings_elapsed:?} during the blocked submission"
    );
    assert_eq!(
        snapshot_while_locked, before_submission,
        "snapshot() must stay responsive and unchanged while the submission waits on SQLite"
    );
    assert!(
        progress_while_locked.is_ok(),
        "a running job's progress update was blocked while the submission waited on SQLite"
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settings_snapshot_and_progress_stay_responsive_during_a_blocked_ending() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let ending_id = 9_710_010u64;
    let active_id = 9_710_011u64;
    publish_article(&harness, ending_id, 1);
    publish_article(&harness, active_id, 3);
    let ending_slide = format!("/cdn/{ending_id}/1.webp");
    let active_slide_two = format!("/cdn/{active_id}/2.webp");
    let active_slide_three = format!("/cdn/{active_id}/3.webp");
    let ending_gate = harness.site.hold_response(&ending_slide);
    let active_gate_two = harness.site.hold_response(&active_slide_two);
    let active_gate_three = harness.site.hold_response(&active_slide_three);

    let input = format!(
        "{} {}",
        article_url(&harness, ending_id),
        article_url(&harness, active_id)
    );
    let result = submit(&harness, &input).await;
    assert_eq!(result.added.len(), 2);
    let ending_job_id = result.added[0].job_id.clone();
    let active_job_id = result.added[1].job_id.clone();
    let engine = harness.engine().clone();
    wait_for_snapshot(&engine, "active job at 1/3", |snapshot| {
        job(snapshot, &active_job_id).status == JobStatus::Downloading
            && job(snapshot, &active_job_id).progress
                == JobProgress {
                    completed: 1,
                    total: Some(3),
                }
    })
    .await;

    let blocker = Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    ending_gate.release();
    // 슬라이드 쓰기 성공은 작업이 종료 트랜잭션에 들어가기 직전의 관찰 가능한
    // 단계다.
    wait_for_file(
        &harness
            .default_download_root
            .join(ending_id.to_string())
            .join("001.webp"),
    )
    .await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }

    let settings_engine = engine.clone();
    let settings_call = tokio::task::spawn_blocking(move || {
        let started = Instant::now();
        let settings = settings_engine.settings();
        (settings, started.elapsed())
    });
    let settings_while_locked =
        tokio::time::timeout(Duration::from_millis(600), settings_call).await;
    let snapshot_while_locked = engine.snapshot();
    assert_eq!(
        job(&snapshot_while_locked, &ending_job_id).status,
        JobStatus::Downloading,
        "the ending must still be blocked in SQLite while the writer lock is held"
    );

    active_gate_two.release();
    let progress_while_locked = tokio::time::timeout(
        Duration::from_secs(2),
        wait_for_snapshot(
            &engine,
            "active job at 2/3 while ending waits",
            |snapshot| {
                job(snapshot, &active_job_id).status == JobStatus::Downloading
                    && job(snapshot, &active_job_id).progress
                        == JobProgress {
                            completed: 2,
                            total: Some(3),
                        }
            },
        ),
    )
    .await;

    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);
    let after_ending = wait_for_snapshot(
        &engine,
        "the ending to commit while the other job stays at 2/3",
        |snapshot| {
            job(snapshot, &ending_job_id).status == JobStatus::Completed
                && job(snapshot, &active_job_id).progress
                    == JobProgress {
                        completed: 2,
                        total: Some(3),
                    }
        },
    )
    .await;
    assert_eq!(
        job(&after_ending, &ending_job_id).status,
        JobStatus::Completed
    );
    assert_eq!(
        job(&after_ending, &active_job_id).status,
        JobStatus::Downloading,
        "progress made during the blocked ending must not be lost by applying a stale job list"
    );

    active_gate_three.release();
    let final_snapshot =
        wait_until_all_terminal(&engine, 2, "both jobs after the blocked ending").await;
    assert!(final_snapshot
        .jobs
        .iter()
        .all(|job| job.status == JobStatus::Completed));

    let (settings_returned, settings_elapsed) = match settings_while_locked {
        Ok(Ok(returned)) => returned,
        Ok(Err(error)) => panic!("settings worker failed: {error}"),
        Err(_) => panic!(
            "settings() was blocked while a job ending waited on SQLite (held the state mutex during the write)"
        ),
    };
    assert_eq!(
        settings_returned.download_root,
        harness.default_download_root
    );
    assert!(
        settings_elapsed < Duration::from_millis(600),
        "settings() took {settings_elapsed:?} during the blocked ending"
    );
    assert!(
        progress_while_locked.is_ok(),
        "another job's progress update was blocked while the ending waited on SQLite"
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_busy_ending_uses_one_busy_timeout_and_frees_the_slot() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let ending_id = 9_710_020u64;
    let gated_id = 9_710_021u64;
    let waiting_id = 9_710_022u64;
    publish_article(&harness, ending_id, 1);
    publish_article(&harness, gated_id, 1);
    publish_article(&harness, waiting_id, 1);
    let ending_slide = format!("/cdn/{ending_id}/1.webp");
    let gated_article = format!("/articles/{gated_id}");
    let ending_gate = harness.site.hold_response(&ending_slide);
    let gated_gate = harness.site.hold_response(&gated_article);
    let input = format!(
        "{} {} {}",
        article_url(&harness, ending_id),
        article_url(&harness, gated_id),
        article_url(&harness, waiting_id)
    );
    let result = submit(&harness, &input).await;
    assert_eq!(result.added.len(), 3);
    let ending_job_id = result.added[0].job_id.clone();
    let waiting_job_id = result.added[2].job_id.clone();
    let engine = harness.engine().clone();
    wait_for_snapshot(
        &engine,
        "the ending job to reach its gated last Slide",
        |snapshot| {
            snapshot.jobs.len() == 3
                && job(snapshot, &ending_job_id).status == JobStatus::Downloading
                && job(snapshot, &ending_job_id).progress
                    == JobProgress {
                        completed: 0,
                        total: Some(1),
                    }
                && snapshot.jobs.iter().any(|job| {
                    job.id == result.added[1].job_id && job.status == JobStatus::Resolving
                })
                && snapshot.jobs[2].status == JobStatus::Queued
        },
    )
    .await;

    let blocker = Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    let started = Instant::now();
    ending_gate.release();
    let busy_result = tokio::time::timeout(
        Duration::from_secs(8),
        wait_for_snapshot(
            &engine,
            "busy ending to free its slot from memory",
            |snapshot| {
                snapshot.jobs.len() == 3
                    && job(snapshot, &ending_job_id).status == JobStatus::Failed
                    && job(snapshot, &ending_job_id)
                        .error
                        .as_ref()
                        .map(|error| error.code)
                        == Some(ErrorCode::StorageError)
                    && snapshot.jobs[1].status == JobStatus::Resolving
                    && snapshot.jobs[2].status != JobStatus::Queued
            },
        ),
    )
    .await;
    let elapsed = started.elapsed();

    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);
    gated_gate.release();
    let gated_job = wait_for_terminal(&engine, &result.added[1].job_id).await;
    assert_eq!(
        gated_job.status,
        JobStatus::Completed,
        "{:?}",
        gated_job.error
    );
    let waiting_job = wait_for_terminal(&engine, &waiting_job_id).await;
    assert_eq!(
        waiting_job.status,
        JobStatus::Completed,
        "{:?}",
        waiting_job.error
    );
    harness.close().await;

    let snapshot = busy_result.unwrap_or_else(|_| {
        panic!("a busy ending did not release its slot after one busy timeout; elapsed {elapsed:?}")
    });
    assert_eq!(job(&snapshot, &ending_job_id).status, JobStatus::Failed);
    assert!(
        elapsed < Duration::from_secs(8),
        "a busy ending must stop after one 5 s busy timeout, not multiply it; elapsed {elapsed:?}"
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelling_a_blocked_submission_still_starts_its_committed_jobs() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    harness.open().await;
    let first = 9_710_030u64;
    let second = 9_710_031u64;
    let third = 9_710_032u64;
    for article_id in [first, second, third] {
        publish_article(&harness, article_id, 1);
    }
    let blocker = Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    let engine = harness.engine().clone();
    let cancelled_input = format!(
        "{} {}",
        article_url(&harness, first),
        article_url(&harness, second)
    );
    let cancelled = tokio::time::timeout(
        Duration::from_millis(150),
        engine.submit_text(&cancelled_input),
    )
    .await;
    assert!(
        cancelled.is_err(),
        "the two-Article submission must still be waiting on the external writer lock when its future is dropped"
    );

    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);
    let third_submission = submit(&harness, &article_url(&harness, third)).await;
    assert_eq!(third_submission.added.len(), 1);
    assert_eq!(third_submission.added[0].article_id, third);

    let final_snapshot = tokio::time::timeout(
        Duration::from_secs(10),
        wait_until_all_terminal(&engine, 3, "all three jobs after the cancelled submission"),
    )
    .await
    .expect("a cancelled submission stranded its committed jobs; all jobs did not finish");
    assert!(
        final_snapshot
            .jobs
            .iter()
            .all(|job| job.status == JobStatus::Completed),
        "{:?}",
        final_snapshot.jobs
    );
    assert_eq!(
        final_snapshot
            .jobs
            .iter()
            .map(|job| job.article_id)
            .collect::<Vec<_>>(),
        vec![first, second, third]
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropping_the_last_handle_after_a_cancelled_submission_recovers_without_panic() {
    let mut harness = DurableHarness::start(ClearanceOutcome::Unavailable).await;
    let first = 9_710_040u64;
    let second = 9_710_041u64;
    for article_id in [first, second] {
        publish_article(&harness, article_id, 1);
    }
    let engine = harness
        .try_open()
        .await
        .expect("open the engine whose last handle will be dropped");
    let blocker = Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    let input = format!(
        "{} {}",
        article_url(&harness, first),
        article_url(&harness, second)
    );
    let cancelled =
        tokio::time::timeout(Duration::from_millis(150), engine.submit_text(&input)).await;
    assert!(
        cancelled.is_err(),
        "the two-Article submission must be waiting on the writer lock when its future is dropped"
    );

    // Drop 경로의 begin_shutdown은 lifecycle write를 기다리지 않는다. 그래서
    // blocking closure 안의 spawn_job이 false를 정상적으로 돌려줄 수 있다.
    // blocking thread의 debug_assert panic은 caller로 전파되지 않으므로,
    // 이 테스트 동안만 panic hook으로 기록해 “panic 없음”을 확인한다.
    let previous_hook = Arc::new(std::panic::take_hook());
    let previous_hook_for_hook = Arc::clone(&previous_hook);
    let debug_panic = Arc::new(AtomicBool::new(false));
    let debug_panic_for_hook = Arc::clone(&debug_panic);
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let message = payload
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
        if message.is_some_and(|message| message.contains("holds the lifecycle read gate")) {
            debug_panic_for_hook.store(true, Ordering::SeqCst);
        }
        previous_hook_for_hook(info);
    }));

    drop(engine);
    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);

    // 취소한 제출의 blocking closure가 커밋을 마쳤는지 공개 DB 상태로
    // 동기화한 뒤 재오픈한다. SQL assertion이 아니라 setup 관찰용이다.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let committed: i64 = {
            let connection =
                Connection::open(harness.database_path()).expect("open observer connection");
            connection
                .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
                .expect("count committed Download Jobs")
        };
        if committed == 2 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for the cancelled submission's commit, got {committed} rows"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    harness.open().await;
    let final_snapshot = tokio::time::timeout(
        Duration::from_secs(10),
        wait_until_all_terminal(
            harness.engine(),
            2,
            "jobs recovered after dropping the last handle",
        ),
    )
    .await
    .expect("committed jobs must be recovered and finish after the last handle is dropped");
    harness.close().await;

    let _ = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| previous_hook(info)));
    assert!(
        !debug_panic.load(Ordering::SeqCst),
        "spawn_job returning false after Drop must be a normal stop, not a debug assertion"
    );
    assert!(
        final_snapshot
            .jobs
            .iter()
            .all(|job| job.status == JobStatus::Completed),
        "{:?}",
        final_snapshot.jobs
    );
    assert_eq!(
        final_snapshot
            .jobs
            .iter()
            .map(|job| job.article_id)
            .collect::<Vec<_>>(),
        vec![first, second]
    );
}
