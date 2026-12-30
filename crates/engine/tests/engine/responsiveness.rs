use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::Connection;

use crate::support::{
    list_dir_sorted, open_handle_blocking_rename, slide_facts, staging_folder, stored_paths,
    wait_for_condition, wait_for_terminal, DurableHarness, ResponseGate, TestArticle, TestResponse,
    VALID_WEBP,
};
use hentaipaw_engine::{
    DownloaderEngine, EngineSnapshot, ErrorCode, JobProgress, JobStatus, SubmissionResult,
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
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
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

fn job<'a>(snapshot: &'a EngineSnapshot, id: &str) -> &'a hentaipaw_engine::DownloadJob {
    snapshot
        .jobs
        .iter()
        .find(|job| job.id == id)
        .unwrap_or_else(|| panic!("job {id} missing from snapshot"))
}

/// 마지막 **Slide** 응답을 풀기 전에 staging 파일 핸들을 쥐어 최종 폴더 이동을
/// 막고, 최종 경로 기록이 끝나면 SQLite writer lock을 쥔 뒤 핸들을 풀어 폴더를
/// 공개한다. 그 결과 완료 기록 트랜잭션만 DB 잠금에 막힌 상태가 된다.
async fn block_completion_transaction(
    harness: &DurableHarness,
    job_id: &str,
    gate: ResponseGate,
    staging_verified_file: &str,
    expected_files: &[&str],
) -> (Connection, PathBuf) {
    let staging = staging_folder(&harness.database_path(), job_id);
    let handle = open_handle_blocking_rename(&staging.join(staging_verified_file));
    gate.release();
    wait_for_condition("최종 경로 기록 뒤 공유 위반 재시도", || {
        stored_paths(&harness.database_path(), job_id).1.is_some()
    })
    .await;
    let blocker = Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    drop(handle);
    let final_folder = stored_paths(&harness.database_path(), job_id)
        .1
        .expect("recorded final folder");
    let expected = expected_files
        .iter()
        .map(|name| final_folder.join(name))
        .collect::<Vec<_>>();
    wait_for_condition("최종 폴더 공개", || {
        expected.iter().all(|path| path.is_file())
    })
    .await;
    (blocker, final_folder)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settings_snapshot_and_progress_stay_responsive_during_a_blocked_submission() {
    let mut harness = DurableHarness::start().await;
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
            && job(snapshot, &active_job_id).progress.completed == 1
            && job(snapshot, &active_job_id).progress.total == Some(3)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await;
    let active_staging = staging_folder(&harness.database_path(), &active_job_id);
    assert!(active_staging.join("001.webp").is_file());
    assert!(!harness
        .default_download_root
        .join(active_id.to_string())
        .exists());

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
    // Slide 2 파일 쓰기·동기화와 스냅샷 읽기는 외부 writer lock이 잡혀 있는
    // 동안, 즉 제출이 아직 잠금에 막혀 있는 동안 끝나야 한다. SQLite 잠금
    // 대기는 5초에서 끝나므로 시간 제한만 늘리면 검증력이 사라진다. 그래서
    // 관찰하는 시점에 제출이 아직 끝나지 않았는지 순서로 확인한다.
    gate_two.release();
    let snapshot_before_slide = tokio::time::timeout(Duration::from_secs(60), async {
        wait_for_condition("Slide 2 파일이 staging에 쓰인 상태", || {
            active_staging.join("002.webp").is_file()
        })
        .await;
        assert!(
            !submit_task.is_finished(),
            "Slide 2 파일이 쓰이는 동안 제출이 외부 writer lock에서 풀리면 안 된다"
        );
        let snapshot = engine.snapshot();
        assert!(
            !submit_task.is_finished(),
            "스냅샷을 읽는 동안 제출이 외부 writer lock에서 풀리면 안 된다"
        );
        snapshot
    })
    .await
    .expect("외부 writer lock 동안 Slide 2 파일 쓰기와 스냅샷 읽기가 끝나지 않았다");

    // Slide 2 파일은 이미 이름이 바뀌었지만, 검증 기록은 writer lock 때문에
    // 커밋되지 않았다. 계약상 커밋된 기록만 진행률에 센다.
    assert_eq!(
        job(&snapshot_before_slide, &active_job_id)
            .progress
            .completed,
        1,
        "검증 기록이 커밋되기 전에는 진행률을 세지 않는다"
    );
    assert_eq!(
        job(&snapshot_before_slide, &active_job_id).progress.total,
        Some(3),
        "검증 기록이 커밋되기 전에는 진행률을 세지 않는다"
    );
    assert_eq!(snapshot_before_slide.jobs.len(), 1);
    let facts_while_locked = slide_facts(&harness.database_path(), &active_job_id);
    assert_eq!(
        facts_while_locked[0].byte_count,
        Some(VALID_WEBP.len() as u64)
    );
    assert_eq!(facts_while_locked[1].byte_count, None);
    assert_eq!(facts_while_locked[1].crc32, None);
    assert!(
        !harness
            .default_download_root
            .join(active_id.to_string())
            .exists(),
        "내려받는 중에는 최종 폴더가 없어야 한다"
    );

    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);
    let submission_result = tokio::time::timeout(Duration::from_secs(60), &mut submit_task)
        .await
        .expect("the submission must finish after the writer lock is released")
        .expect("join submission")
        .expect("submit new Article");
    assert_eq!(submission_result.added.len(), 1);
    wait_for_snapshot(
        &engine,
        "active job at 2/3 after the lock was released",
        |snapshot| {
            job(snapshot, &active_job_id).status == JobStatus::Downloading
                && job(snapshot, &active_job_id).progress.completed == 2
                && job(snapshot, &active_job_id).progress.total == Some(3)
            // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
        },
    )
    .await;
    let after_submission = engine.snapshot();
    let active_after_submission = job(&after_submission, &active_job_id).clone();
    assert_eq!(
        active_after_submission.progress.completed, 2,
        "blocked submission이 스냅샷을 발행해도 먼저 커밋된 진행률을 잃지 않는다"
    );
    assert_eq!(
        active_after_submission.progress.total,
        Some(3),
        "blocked submission이 스냅샷을 발행해도 먼저 커밋된 진행률을 잃지 않는다"
    );
    assert_eq!(active_after_submission.status, JobStatus::Downloading);
    assert!(active_after_submission.output_folder.is_none());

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
            bytes_per_second: None,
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
    assert_eq!(snapshot_before_slide.jobs.len(), 1);
    assert_eq!(
        job(&snapshot_before_slide, &active_job_id).status,
        JobStatus::Downloading
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn settings_snapshot_and_progress_stay_responsive_during_a_blocked_ending() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let ending_id = 9_710_010u64;
    let active_id = 9_710_011u64;
    publish_article(&harness, ending_id, 2);
    publish_article(&harness, active_id, 3);
    let ending_last_slide = format!("/cdn/{ending_id}/2.webp");
    let active_last_slide = format!("/cdn/{active_id}/3.webp");
    let ending_gate = harness.site.hold_response(&ending_last_slide);
    let active_gate = harness.site.hold_response(&active_last_slide);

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
    wait_for_snapshot(
        &engine,
        "두 작업이 각자의 마지막 Slide를 기다리는 상태",
        |snapshot| {
            snapshot.jobs.len() == 2
                && job(snapshot, &ending_job_id).status == JobStatus::Downloading
                && job(snapshot, &ending_job_id).progress.completed == 1
                && job(snapshot, &ending_job_id).progress.total == Some(2)
                && job(snapshot, &active_job_id).status == JobStatus::Downloading
                && job(snapshot, &active_job_id).progress.completed == 2
                && job(snapshot, &active_job_id).progress.total == Some(3)
            // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
        },
    )
    .await;
    let active_staging = staging_folder(&harness.database_path(), &active_job_id);
    assert!(active_staging.join("002.webp").is_file());
    assert!(
        !harness
            .default_download_root
            .join(ending_id.to_string())
            .exists(),
        "최종 폴더는 공개 전까지 없어야 한다"
    );

    // ending 작업의 검증된 파일 핸들을 쥐어 이동을 막고, 최종 경로가 기록된 뒤
    // DB writer lock을 쥐어 완료 기록을 막는다.
    let (blocker, ending_final) = block_completion_transaction(
        &harness,
        &ending_job_id,
        ending_gate,
        "001.webp",
        &["001.webp", "002.webp"],
    )
    .await;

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
        "완료 기록이 DB 잠금에 막혀 있는 동안 ending은 아직 Downloading이어야 한다"
    );
    assert!(
        job(&snapshot_while_locked, &ending_job_id)
            .output_folder
            .is_none(),
        "완료되기 전에는 outputFolder가 null이어야 한다"
    );
    assert_eq!(
        job(&snapshot_while_locked, &active_job_id)
            .progress
            .completed,
        2
    );
    assert_eq!(
        job(&snapshot_while_locked, &active_job_id).progress.total,
        Some(3)
    );

    // active의 마지막 Slide도 파일은 쓰이지만 DB 기록은 잠금 때문에 기다린다.
    active_gate.release();
    wait_for_condition("active Slide 3 파일이 staging에 쓰인 상태", || {
        active_staging.join("003.webp").is_file()
    })
    .await;
    let snapshot_while_both_blocked = engine.snapshot();
    assert_eq!(
        job(&snapshot_while_both_blocked, &active_job_id)
            .progress
            .completed,
        2,
        "writer lock 동안에는 Slide 3이 진행률에 세지지 않는다"
    );
    assert_eq!(
        job(&snapshot_while_both_blocked, &active_job_id)
            .progress
            .total,
        Some(3),
        "writer lock 동안에는 Slide 3이 진행률에 세지지 않는다"
    );

    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);
    let after_ending = wait_for_snapshot(
        &engine,
        "ending이 완료되면서 active 진행률이 보존되는 상태",
        |snapshot| {
            job(snapshot, &ending_job_id).status == JobStatus::Completed
                && job(snapshot, &active_job_id).progress.completed >= 2
        },
    )
    .await;
    assert_eq!(
        job(&after_ending, &ending_job_id).status,
        JobStatus::Completed
    );
    assert_eq!(
        job(&after_ending, &ending_job_id).output_folder.as_deref(),
        Some(ending_final.as_path())
    );
    assert!(
        job(&after_ending, &active_job_id).progress.completed >= 2,
        "ending 완료 스냅샷이 다른 작업의 진행률을 되돌리면 안 된다"
    );

    let final_snapshot =
        wait_until_all_terminal(&engine, 2, "both jobs after the blocked ending").await;
    assert!(final_snapshot
        .jobs
        .iter()
        .all(|job| job.status == JobStatus::Completed));
    assert_eq!(
        job(&final_snapshot, &active_job_id).progress,
        JobProgress {
            completed: 3,
            total: Some(3),
            bytes_per_second: None,
        }
    );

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
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_busy_ending_uses_one_busy_timeout_and_frees_the_slot() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let ending_id = 9_710_020u64;
    let gated_id = 9_710_021u64;
    let waiting_id = 9_710_022u64;
    publish_article(&harness, ending_id, 2);
    publish_article(&harness, gated_id, 1);
    publish_article(&harness, waiting_id, 1);
    let ending_last_slide = format!("/cdn/{ending_id}/2.webp");
    let gated_article = format!("/articles/{gated_id}");
    let ending_gate = harness.site.hold_response(&ending_last_slide);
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
    let gated_job_id = result.added[1].job_id.clone();
    let waiting_job_id = result.added[2].job_id.clone();
    let engine = harness.engine().clone();
    wait_for_snapshot(
        &engine,
        "ending 작업이 마지막 Slide를 기다리는 상태",
        |snapshot| {
            snapshot.jobs.len() == 3
                && job(snapshot, &ending_job_id).status == JobStatus::Downloading
                && job(snapshot, &ending_job_id).progress.completed == 1
                && job(snapshot, &ending_job_id).progress.total == Some(2)
                && snapshot
                    .jobs
                    .iter()
                    .any(|job| job.id == gated_job_id && job.status == JobStatus::Resolving)
                && snapshot.jobs[2].status == JobStatus::Queued
            // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
        },
    )
    .await;

    // 최종 폴더가 공개된 뒤 완료 기록만 SQLite writer lock에 막힌 상태로 만든다.
    let (blocker, ending_final) = block_completion_transaction(
        &harness,
        &ending_job_id,
        ending_gate,
        "001.webp",
        &["001.webp", "002.webp"],
    )
    .await;
    let started = Instant::now();
    let busy_result = tokio::time::timeout(
        Duration::from_secs(8),
        wait_for_snapshot(
            &engine,
            "busy ending이 한 번의 busy timeout 뒤 슬롯을 비우는 상태",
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
    let gated_job = wait_for_terminal(&engine, &gated_job_id).await;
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
        job(&snapshot, &ending_job_id).output_folder.is_none(),
        "실패한 작업의 outputFolder는 null이어야 한다"
    );
    assert_eq!(
        job(&snapshot, &ending_job_id).progress,
        JobProgress {
            completed: 2,
            total: Some(2),
            bytes_per_second: None,
        },
        "완료 직전까지 검증된 Slide 수는 유지된다"
    );
    assert_eq!(
        list_dir_sorted(&ending_final),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"],
        "완료 기록에 실패해도 공개된 최종 폴더는 남는다"
    );
    assert!(
        elapsed >= Duration::from_secs(4),
        "busy 완료 기록은 한 번의 5초 busy timeout을 기다려야 한다; elapsed {elapsed:?}"
    );
    assert!(
        elapsed < Duration::from_secs(8),
        "a busy ending must stop after one 5 s busy timeout, not multiply it; elapsed {elapsed:?}"
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancelling_a_blocked_submission_still_starts_its_committed_jobs() {
    let mut harness = DurableHarness::start().await;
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

#[test]
fn dropping_the_last_handle_after_a_cancelled_submission_recovers_without_panic() {
    const WORKER_RUNTIME_NAME: &str = "hentaipaw-drop-last-handle-runtime";
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .thread_name(WORKER_RUNTIME_NAME)
        .enable_all()
        .build()
        .expect("build the named engine runtime");

    // 전용 런타임의 worker/blocking thread에서 난 panic만 기록한다. 이 이름은
    // 다른 테스트의 스레드 이름과 겹치지 않으므로 병렬 실행 중인 테스트의
    // panic과 섞이지 않는다. panic 메시지는 보지 않는다.
    let previous_hook = Arc::new(std::panic::take_hook());
    let previous_hook_for_hook = Arc::clone(&previous_hook);
    let worker_panicked = Arc::new(AtomicBool::new(false));
    let worker_panicked_for_hook = Arc::clone(&worker_panicked);
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().name() == Some(WORKER_RUNTIME_NAME) {
            worker_panicked_for_hook.store(true, Ordering::SeqCst);
        }
        previous_hook_for_hook(info);
    }));

    let final_snapshot = runtime.block_on(async {
        let mut harness = DurableHarness::start().await;
        let first = 9_710_040u64;
        let second = 9_710_041u64;
        for article_id in [first, second] {
            publish_article(&harness, article_id, 1);
        }
        let engine = harness
            .try_open()
            .await
            .expect("open the engine whose last handle will be dropped");
        let mut closed = engine.subscribe();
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

        drop(engine);
        blocker
            .execute_batch("ROLLBACK;")
            .expect("release SQLite writer lock");
        drop(blocker);

        // 마지막 handle이 떨어진 뒤 blocking closure가 Inner를 놓으면 snapshot
        // watch의 sender도 사라져 subscribe receiver가 닫힌다. 원시 SQL 대신
        // 이 공개 신호를 기다린 다음 재오픈한다.
        tokio::time::timeout(Duration::from_secs(10), async {
            while closed.changed().await.is_ok() {}
        })
        .await
        .expect(
            "the snapshot channel must close after the last handle and its blocking submission finish",
        );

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
        final_snapshot
    });
    drop(runtime);

    let _ = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| previous_hook(info)));
    assert!(
        !worker_panicked.load(Ordering::SeqCst),
        "an engine worker thread panicked during the drop scenario"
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
        vec![9_710_040u64, 9_710_041u64]
    );
}
