use std::collections::HashSet;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rusqlite::Connection;

use crate::support::{
    open_handle_blocking_rename, staging_folder, stored_paths, wait_for_condition,
    wait_for_terminal, DurableHarness, ResponseGate, TestArticle, TestResponse, TestSite,
    VALID_WEBP,
};
use hentaipaw_engine::{
    DownloaderEngine, DuplicateArticle, DuplicateReason, EngineSnapshot, ErrorCode, JobProgress,
    JobStatus, SubmissionResult,
};

const WAIT: Duration = Duration::from_secs(10);

fn active_count(snapshot: &EngineSnapshot) -> usize {
    snapshot
        .jobs
        .iter()
        .filter(|job| matches!(job.status, JobStatus::Resolving | JobStatus::Downloading))
        .count()
}

fn statuses(snapshot: &EngineSnapshot) -> Vec<JobStatus> {
    snapshot.jobs.iter().map(|job| job.status).collect()
}

/// 실패한 작업의 id·상태와 오류 코드·메시지·path를 단언 실패 메시지용으로 요약한다.
fn failed_job_details(snapshot: &EngineSnapshot) -> String {
    let failed = snapshot
        .jobs
        .iter()
        .filter(|job| job.status == JobStatus::Failed || job.error.is_some())
        .map(|job| {
            let error = job
                .error
                .as_ref()
                .map(|error| {
                    format!(
                        "code={:?} message={:?} path={:?}",
                        error.code, error.message, error.path
                    )
                })
                .unwrap_or_else(|| "error=None".to_string());
            format!("(id={}, status={:?}, error={})", job.id, job.status, error)
        })
        .collect::<Vec<_>>();
    format!("{failed:?}")
}

fn article_url(harness: &DurableHarness, article_id: u64) -> String {
    harness.site.url(&format!("/articles/{article_id}"))
}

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

async fn submit(harness: &DurableHarness, input: &str) -> SubmissionResult {
    harness
        .engine()
        .submit_text(input)
        .await
        .expect("text is always accepted unless storage fails")
}

async fn wait_for_snapshot<F>(
    engine: &DownloaderEngine,
    label: &str,
    mut condition: F,
) -> EngineSnapshot
where
    F: FnMut(&EngineSnapshot) -> bool,
{
    let deadline = tokio::time::Instant::now() + WAIT;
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
                .map(|job| (job.id.clone(), job.article_id, job.status))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn request_count(site: &TestSite, path: &str) -> usize {
    site.request_paths()
        .iter()
        .filter(|requested| requested.as_str() == path)
        .count()
}

async fn wait_for_request_count(site: &TestSite, path: &str, expected: usize) {
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if request_count(site, path) >= expected {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {expected} request(s) to {path}; saw {:?}",
            site.request_paths()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn start_snapshot_recorder(
    engine: &DownloaderEngine,
) -> (Arc<Mutex<Vec<EngineSnapshot>>>, tokio::task::JoinHandle<()>) {
    let mut receiver = engine.subscribe();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    let task = tokio::spawn(async move {
        loop {
            let snapshot = receiver.borrow_and_update().clone();
            sink.lock().expect("snapshot sink lock").push(snapshot);
            if receiver.changed().await.is_err() {
                break;
            }
        }
    });
    (seen, task)
}

async fn stop_snapshot_recorder(
    seen: &Arc<Mutex<Vec<EngineSnapshot>>>,
    task: tokio::task::JoinHandle<()>,
) -> Vec<EngineSnapshot> {
    task.abort();
    let _ = task.await;
    seen.lock().expect("snapshot sink lock").clone()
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

fn assert_slot_and_active_article_invariants(snapshot: &EngineSnapshot) {
    assert!(
        active_count(snapshot) <= 2,
        "more than two active jobs in revision {}: {:?}",
        snapshot.revision,
        statuses(snapshot)
    );
    let mut active_articles = HashSet::new();
    for job in snapshot.jobs.iter().filter(|job| !job.status.is_terminal()) {
        assert!(
            active_articles.insert(job.article_id),
            "two non-terminal jobs for Article {} in revision {}: {:?}",
            job.article_id,
            snapshot.revision,
            snapshot.jobs
        );
    }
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

#[tokio::test]
async fn a_failed_batch_insert_rolls_back_every_job_and_publishes_nothing() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let first = 9_700_001u64;
    let second = 9_700_002u64;
    publish_article(&harness, first, 1);
    publish_article(&harness, second, 1);
    install_trigger(
        &harness,
        &format!(
            "CREATE TRIGGER refuse_second_insert BEFORE INSERT ON jobs
             WHEN NEW.article_id = {second}
             BEGIN SELECT RAISE(ABORT, 'second insert blocked'); END;"
        ),
    );
    let input = format!(
        "{} {}",
        article_url(&harness, first),
        article_url(&harness, second)
    );
    let before = harness.engine().snapshot();

    let error = harness
        .engine()
        .submit_text(&input)
        .await
        .expect_err("the failed batch insert must reject the submission");
    assert_eq!(error.code, ErrorCode::StorageError);
    assert_eq!(
        error.path.as_deref(),
        Some(harness.database_path().to_string_lossy().as_ref())
    );
    assert!(
        error.message.contains("second insert blocked"),
        "{}",
        error.message
    );
    assert_eq!(
        harness.engine().snapshot(),
        before,
        "a failed submission must publish no snapshot and consume no revision"
    );
    assert!(
        harness.site.request_paths().is_empty(),
        "no worker may start for a rolled-back submission"
    );
    // trigger가 남아 있는 동안 엔진을 다시 열면, 롤백된 두 작업이 저장되지
    // 않았음이 공개 스냅샷으로 드러난다. jobs를 직접 SQL로 세지 않는다.
    harness.reopen().await;
    let after_refused_insert = harness.engine().snapshot();
    assert!(
        after_refused_insert.jobs.is_empty(),
        "the first job insert must roll back together with the failed second insert: {:?}",
        after_refused_insert.jobs
    );
    harness.close().await;
    drop_trigger(&harness, "refuse_second_insert");
    harness.open().await;

    let retried = submit(&harness, &input).await;
    assert_eq!(retried.added.len(), 2);
    assert_eq!(
        retried
            .added
            .iter()
            .map(|added| added.article_id)
            .collect::<Vec<_>>(),
        vec![first, second]
    );
    assert_eq!(
        retried.snapshot.revision,
        before.revision + 1,
        "all new jobs and their claim state are published in one snapshot"
    );
    assert_eq!(retried.snapshot.jobs.len(), 2);
    assert_eq!(
        retried
            .snapshot
            .jobs
            .iter()
            .map(|job| job.id.as_str())
            .collect::<Vec<_>>(),
        vec!["job-1", "job-2"],
        "the rolled-back sequence numbers are not consumed"
    );
    for added in &retried.added {
        let job = wait_for_terminal(harness.engine(), &added.job_id).await;
        assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
    }
    harness.reopen().await;
    let restored = harness.engine().snapshot();
    assert_eq!(restored.jobs.len(), 2);
    assert_eq!(restored.jobs[0].id, "job-1");
    assert_eq!(restored.jobs[1].id, "job-2");
    harness.close().await;
}

#[tokio::test]
async fn restart_claims_only_two_jobs_and_waits_for_slots_in_order() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_ids = [9_700_010u64, 9_700_011, 9_700_012, 9_700_013];
    for article_id in article_ids {
        publish_article(&harness, article_id, 1);
    }
    let paths = article_ids
        .iter()
        .map(|article_id| format!("/articles/{article_id}"))
        .collect::<Vec<_>>();
    let mut gates = paths
        .iter()
        .map(|path| Some(harness.site.hold_response(path)))
        .collect::<Vec<Option<ResponseGate>>>();
    let input = article_ids
        .iter()
        .map(|article_id| article_url(&harness, *article_id))
        .collect::<Vec<_>>()
        .join("\n");

    let submitted = submit(&harness, &input).await;
    assert_eq!(
        statuses(&submitted.snapshot),
        vec![
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued,
            JobStatus::Queued
        ]
    );
    for path in &paths[..2] {
        wait_for_request_count(&harness.site, path, 1).await;
    }
    assert!(!harness
        .site
        .request_paths()
        .iter()
        .any(|path| path == &paths[2] || path == &paths[3]));
    harness.close().await;

    for gate in gates[..2].iter_mut() {
        gate.take().expect("old gate").release();
    }
    gates[0] = Some(harness.site.hold_response(&paths[0]));
    gates[1] = Some(harness.site.hold_response(&paths[1]));

    harness.open().await;
    let recovered = harness.engine().snapshot();
    assert_eq!(recovered.jobs.len(), 4);
    for job in &recovered.jobs {
        assert_eq!(
            job.status,
            JobStatus::Queued,
            "recovery first returns every unfinished job to queued"
        );
        assert_eq!(job.progress, JobProgress::default());
    }
    let (seen, recorder) = start_snapshot_recorder(harness.engine());

    let two_active = wait_for_snapshot(
        harness.engine(),
        "the two earliest recovered jobs to start",
        |snapshot| {
            snapshot.jobs.len() == 4
                && statuses(snapshot)
                    == vec![
                        JobStatus::Resolving,
                        JobStatus::Resolving,
                        JobStatus::Queued,
                        JobStatus::Queued,
                    ]
        },
    )
    .await;
    assert_eq!(active_count(&two_active), 2);
    for path in &paths[..2] {
        wait_for_request_count(&harness.site, path, 2).await;
    }
    assert_eq!(request_count(&harness.site, &paths[2]), 0);
    assert_eq!(request_count(&harness.site, &paths[3]), 0);

    gates[0].take().expect("new A gate").release();
    let after_a = wait_for_snapshot(
        harness.engine(),
        "job C to start while B still occupies the other slot",
        |snapshot| {
            snapshot.jobs.len() == 4
                && snapshot.jobs[0].status == JobStatus::Completed
                && snapshot.jobs[1].status == JobStatus::Resolving
                && snapshot.jobs[2].status != JobStatus::Queued
                && snapshot.jobs[3].status == JobStatus::Queued
        },
    )
    .await;
    assert_eq!(active_count(&after_a), 2);
    wait_for_request_count(&harness.site, &paths[2], 1).await;
    assert_eq!(request_count(&harness.site, &paths[3]), 0);

    gates[1].take().expect("new B gate").release();
    let after_b = wait_for_snapshot(
        harness.engine(),
        "job D to start once B finishes",
        |snapshot| {
            snapshot.jobs.len() == 4
                && snapshot.jobs[0].status == JobStatus::Completed
                && snapshot.jobs[1].status == JobStatus::Completed
                && snapshot.jobs[2].status != JobStatus::Queued
                && snapshot.jobs[3].status != JobStatus::Queued
        },
    )
    .await;
    assert_eq!(active_count(&after_b), 2);
    wait_for_request_count(&harness.site, &paths[3], 1).await;

    gates[2].take().expect("C gate").release();
    gates[3].take().expect("D gate").release();
    let final_snapshot = wait_until_all_terminal(harness.engine(), 4, "all recovered jobs").await;
    assert_eq!(
        statuses(&final_snapshot),
        vec![
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed
        ]
    );
    let seen = stop_snapshot_recorder(&seen, recorder).await;
    assert!(
        seen.windows(2)
            .all(|pair| pair[0].revision < pair[1].revision),
        "observed revisions must strictly increase"
    );
    for snapshot in &seen {
        assert_slot_and_active_article_invariants(snapshot);
        if snapshot.jobs.len() == 4 && snapshot.jobs[3].status != JobStatus::Queued {
            assert!(
                snapshot.jobs[2].status != JobStatus::Queued,
                "job D must not start while C is still queued: {:?}",
                statuses(snapshot)
            );
        }
    }
    let requests = harness.site.request_paths();
    let position = |path: &str| {
        requests
            .iter()
            .position(|requested| requested == path)
            .unwrap_or_else(|| panic!("missing request for {path}"))
    };
    assert!(
        position(&paths[2]) < position(&paths[3]),
        "queued jobs start in their original order: {requests:?}"
    );
    harness.close().await;
}

#[tokio::test]
async fn recovered_unfinished_jobs_and_completed_history_block_duplicates_but_terminal_jobs_do_not()
{
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let completed_id = 9_700_020u64;
    let failed_id = 9_700_021u64;
    let active_one = 9_700_022u64;
    let active_two = 9_700_023u64;
    for article_id in [completed_id, failed_id, active_one, active_two] {
        publish_article(&harness, article_id, 1);
    }
    // Make the first run of failed_id fail at its Article document.
    let failed_path = format!("/articles/{failed_id}");
    harness.site.serve(&failed_path, TestResponse::status(500));

    let first_batch = format!(
        "{} {}",
        article_url(&harness, completed_id),
        article_url(&harness, failed_id)
    );
    let first = submit(&harness, &first_batch).await;
    assert_eq!(first.added.len(), 2);
    let completed_job = wait_for_terminal(harness.engine(), &first.added[0].job_id).await;
    assert_eq!(
        completed_job.status,
        JobStatus::Completed,
        "{:?}",
        completed_job.error
    );
    let failed_job = wait_for_terminal(harness.engine(), &first.added[1].job_id).await;
    assert_eq!(failed_job.status, JobStatus::Failed);
    assert_eq!(
        failed_job.error.as_ref().map(|error| error.code),
        Some(ErrorCode::HttpError)
    );

    let active_paths = [
        format!("/articles/{active_one}"),
        format!("/articles/{active_two}"),
    ];
    let mut gates = active_paths
        .iter()
        .map(|path| Some(harness.site.hold_response(path)))
        .collect::<Vec<Option<ResponseGate>>>();
    let active_batch = format!(
        "{} {}",
        article_url(&harness, active_one),
        article_url(&harness, active_two)
    );
    let active_result = submit(&harness, &active_batch).await;
    assert_eq!(active_result.added.len(), 2);
    for path in &active_paths {
        wait_for_request_count(&harness.site, path, 1).await;
    }
    harness.close().await;
    for gate in gates.iter_mut() {
        gate.take().expect("old active gate").release();
    }
    gates[0] = Some(harness.site.hold_response(&active_paths[0]));
    gates[1] = Some(harness.site.hold_response(&active_paths[1]));
    harness.open().await;

    let recovered = wait_for_snapshot(
        harness.engine(),
        "the recovered active jobs to be claimed again",
        |snapshot| {
            snapshot.jobs.len() == 4
                && snapshot.jobs[0].status == JobStatus::Completed
                && snapshot.jobs[1].status == JobStatus::Failed
                && snapshot.jobs[2].status == JobStatus::Resolving
                && snapshot.jobs[3].status == JobStatus::Resolving
        },
    )
    .await;
    assert_eq!(active_count(&recovered), 2);
    for path in &active_paths {
        wait_for_request_count(&harness.site, path, 2).await;
    }

    // The failed Article's document is healthy again for its next attempt.
    publish_article(&harness, failed_id, 1);

    let before_new = harness.engine().snapshot();
    let again_completed = submit(&harness, &article_url(&harness, completed_id)).await;
    assert!(
        again_completed.added.is_empty(),
        "a completed Article is reported as already downloaded instead of adding a job"
    );
    assert!(again_completed.duplicates.is_empty());
    assert_eq!(again_completed.already_downloaded.len(), 1);
    assert_eq!(
        again_completed.already_downloaded[0].article_id,
        completed_id
    );
    assert_eq!(
        again_completed.snapshot, before_new,
        "already-downloaded detection creates no job and publishes no snapshot"
    );
    let forced_completed = harness
        .engine()
        .force_redownload(&[completed_id])
        .await
        .expect("force redownload of the completed Article succeeds");
    assert_eq!(forced_completed.added.len(), 1);
    assert_eq!(forced_completed.added[0].article_id, completed_id);
    assert_ne!(forced_completed.added[0].job_id, completed_job.id);
    assert!(forced_completed.duplicates.is_empty());
    let forced_completed_id = forced_completed.added[0].job_id.clone();
    assert_eq!(
        forced_completed.snapshot.revision,
        before_new.revision + 1,
        "adding one replacement job publishes one new snapshot"
    );
    let new_queued = forced_completed
        .snapshot
        .jobs
        .iter()
        .find(|job| job.id == forced_completed_id)
        .expect("added job present");
    assert_eq!(new_queued.status, JobStatus::Queued);
    assert!(new_queued.is_replacement);

    let again_failed = submit(&harness, &article_url(&harness, failed_id)).await;
    assert_eq!(
        again_failed.added.len(),
        1,
        "a Failed job from before the restart must not block a new Download Job"
    );
    assert!(again_failed.duplicates.is_empty());
    assert_eq!(again_failed.added[0].article_id, failed_id);
    assert_ne!(again_failed.added[0].job_id, failed_job.id);

    let stable = harness.engine().snapshot();
    assert_eq!(stable.jobs.len(), 6);
    let duplicates = submit(
        &harness,
        &format!(
            "{} {}",
            article_url(&harness, active_one),
            article_url(&harness, active_two)
        ),
    )
    .await;
    assert!(duplicates.added.is_empty());
    assert_eq!(
        duplicates.duplicates,
        vec![
            DuplicateArticle {
                article_id: active_one,
                reason: DuplicateReason::AlreadyActive,
            },
            DuplicateArticle {
                article_id: active_two,
                reason: DuplicateReason::AlreadyActive,
            },
        ],
        "recovered unfinished jobs count as active for duplicate detection"
    );
    assert_eq!(
        duplicates.snapshot, stable,
        "an all-duplicate submission publishes no snapshot"
    );

    for gate in gates.iter_mut() {
        gate.take().expect("new active gate").release();
    }
    let final_snapshot =
        wait_for_snapshot(harness.engine(), "all jobs after recovery", |snapshot| {
            snapshot.jobs.len() == 5 && snapshot.jobs.iter().all(|job| job.status.is_terminal())
        })
        .await;
    assert!(
        final_snapshot
            .jobs
            .iter()
            .all(|job| job.status.is_terminal()),
        "every job must settle after recovery"
    );
    assert!(
        !final_snapshot
            .jobs
            .iter()
            .any(|job| job.id == completed_job.id),
        "the old completed job is removed when its replacement completes"
    );
    assert!(final_snapshot
        .jobs
        .iter()
        .any(|job| job.id == forced_completed_id && job.status == JobStatus::Completed));
    assert_eq!(
        final_snapshot
            .jobs
            .iter()
            .find(|job| job.id == failed_job.id)
            .expect("original failed job remains")
            .status,
        JobStatus::Failed
    );
    assert!(
        final_snapshot
            .jobs
            .iter()
            .all(|job| job.id == failed_job.id || job.status == JobStatus::Completed),
        "{:?}",
        final_snapshot
            .jobs
            .iter()
            .map(|job| (job.id.clone(), job.status, job.error.clone()))
            .collect::<Vec<_>>()
    );
    assert_eq!(final_snapshot.jobs.len(), 5);
    harness.close().await;
}

#[tokio::test]
async fn a_history_write_failure_frees_the_slot_and_starts_the_next_job() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let first = 9_700_030u64;
    let gated = 9_700_031u64;
    let waiting = 9_700_032u64;
    for article_id in [first, gated, waiting] {
        publish_article(&harness, article_id, 1);
    }
    install_trigger(
        &harness,
        &format!(
            "CREATE TRIGGER refuse_history_first BEFORE INSERT ON completed_history
             WHEN NEW.article_id = {first}
             BEGIN SELECT RAISE(ABORT, 'history insert blocked'); END;"
        ),
    );
    let gate = harness.site.hold_response(&format!("/articles/{gated}"));
    let input = format!(
        "{} {} {}",
        article_url(&harness, first),
        article_url(&harness, gated),
        article_url(&harness, waiting)
    );
    let result = submit(&harness, &input).await;
    assert_eq!(result.added.len(), 3);
    assert_eq!(
        statuses(&result.snapshot),
        vec![
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued
        ]
    );
    wait_for_request_count(&harness.site, &format!("/articles/{gated}"), 1).await;

    let failed = wait_for_snapshot(
        harness.engine(),
        "the first job to fail on its history write and free a slot",
        |snapshot| {
            snapshot.jobs.len() == 3
                && snapshot.jobs[0].status == JobStatus::Failed
                && snapshot.jobs[1].status == JobStatus::Resolving
                && snapshot.jobs[2].status != JobStatus::Queued
        },
    )
    .await;
    let error = failed.jobs[0].error.clone().expect("storage failure");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert_eq!(
        error.path.as_deref(),
        Some(harness.database_path().to_string_lossy().as_ref())
    );
    assert!(
        error.message.contains("history insert blocked")
            && error.message.contains("Completed History"),
        "{}",
        error.message
    );
    assert_eq!(
        active_count(&failed),
        2,
        "the next queued job must claim the freed slot while the gated job stays active"
    );
    let waiting_job = wait_for_terminal(harness.engine(), &result.added[2].job_id).await;
    assert_eq!(
        waiting_job.status,
        JobStatus::Completed,
        "the queued job must not stall behind a history write failure: {:?}",
        waiting_job.error
    );
    wait_for_request_count(&harness.site, &format!("/articles/{waiting}"), 1).await;
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(
        history
            .iter()
            .map(|record| record.article_id)
            .collect::<Vec<_>>(),
        vec![waiting],
        "the rolled-back Article must not appear in Completed History"
    );

    gate.release();
    let gated_job = wait_for_terminal(harness.engine(), &result.added[1].job_id).await;
    assert_eq!(
        gated_job.status,
        JobStatus::Completed,
        "{:?}",
        gated_job.error
    );
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(
        history
            .iter()
            .map(|record| record.article_id)
            .collect::<Vec<_>>(),
        vec![gated, waiting]
    );
    let final_snapshot =
        wait_until_all_terminal(harness.engine(), 3, "all jobs after history failure").await;
    assert_eq!(statuses(&final_snapshot)[0], JobStatus::Failed);
    harness.close().await;
}

#[tokio::test]
async fn a_final_state_write_failure_frees_the_slot_and_leaves_the_job_recoverable() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let first = 9_700_040u64;
    let gated = 9_700_041u64;
    let waiting = 9_700_042u64;
    for article_id in [first, gated, waiting] {
        publish_article(&harness, article_id, 1);
    }
    install_trigger(
        &harness,
        "CREATE TRIGGER refuse_job1_terminal BEFORE UPDATE ON jobs
         WHEN OLD.id = 'job-1' AND NEW.status IN ('completed', 'failed')
         BEGIN SELECT RAISE(ABORT, 'final state blocked'); END;",
    );
    let gate = harness.site.hold_response(&format!("/articles/{gated}"));
    let input = format!(
        "{} {} {}",
        article_url(&harness, first),
        article_url(&harness, gated),
        article_url(&harness, waiting)
    );
    let result = submit(&harness, &input).await;
    assert_eq!(result.added.len(), 3);

    let failed = wait_for_snapshot(
        harness.engine(),
        "the first job to end in memory and free its slot",
        |snapshot| {
            snapshot.jobs.len() == 3
                && snapshot.jobs[0].status == JobStatus::Failed
                && snapshot.jobs[1].status == JobStatus::Resolving
                && snapshot.jobs[2].status != JobStatus::Queued
        },
    )
    .await;
    let error = failed.jobs[0].error.clone().expect("storage failure");
    assert_eq!(error.code, ErrorCode::StorageError, "{error:?}");
    assert!(
        error.message.contains("final state blocked"),
        "{}",
        error.message
    );
    assert_eq!(active_count(&failed), 2);
    let waiting_job = wait_for_terminal(harness.engine(), &result.added[2].job_id).await;
    assert_eq!(
        waiting_job.status,
        JobStatus::Completed,
        "the queued job must not stall when the terminal UPDATE fails: {:?}",
        waiting_job.error
    );
    gate.release();
    let gated_job = wait_for_terminal(harness.engine(), &result.added[1].job_id).await;
    assert_eq!(
        gated_job.status,
        JobStatus::Completed,
        "{:?}",
        gated_job.error
    );
    let final_snapshot =
        wait_until_all_terminal(harness.engine(), 3, "all jobs after final-state failure").await;
    assert_eq!(
        statuses(&final_snapshot),
        vec![
            JobStatus::Failed,
            JobStatus::Completed,
            JobStatus::Completed
        ]
    );

    // The terminal UPDATE never committed for job-1, so its last committed
    // state is still unfinished. Once the database accepts writes again, a
    // reopen recovers it instead of silently losing the job.
    drop_trigger(&harness, "refuse_job1_terminal");
    harness.reopen().await;
    let recovered_job = wait_for_terminal(harness.engine(), &result.added[0].job_id).await;
    assert_eq!(
        recovered_job.status,
        JobStatus::Completed,
        "the fallback terminal state was memory-only; the job must recover once persistence works: {:?}",
        recovered_job.error
    );
    assert_eq!(harness.engine().snapshot().jobs.len(), 3);
    harness.close().await;
}

#[tokio::test]
async fn a_failed_job_whose_failure_cannot_be_persisted_still_frees_its_slot() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let failing = 9_700_050u64;
    let gated = 9_700_051u64;
    let waiting = 9_700_052u64;
    for article_id in [failing, gated, waiting] {
        publish_article(&harness, article_id, 1);
    }
    let failing_path = format!("/articles/{failing}");
    harness.site.serve(&failing_path, TestResponse::status(500));
    install_trigger(
        &harness,
        "CREATE TRIGGER refuse_job1_terminal BEFORE UPDATE ON jobs
         WHEN OLD.id = 'job-1' AND NEW.status IN ('completed', 'failed')
         BEGIN SELECT RAISE(ABORT, 'final state blocked'); END;",
    );
    let gate = harness.site.hold_response(&format!("/articles/{gated}"));
    let input = format!(
        "{} {} {}",
        article_url(&harness, failing),
        article_url(&harness, gated),
        article_url(&harness, waiting)
    );
    let result = submit(&harness, &input).await;
    assert_eq!(result.added.len(), 3);

    let failed = wait_for_snapshot(
        harness.engine(),
        "the failing job to release its slot in memory",
        |snapshot| {
            snapshot.jobs.len() == 3
                && snapshot.jobs[0].status == JobStatus::Failed
                && snapshot.jobs[1].status == JobStatus::Resolving
                && snapshot.jobs[2].status != JobStatus::Queued
        },
    )
    .await;
    let error = failed.jobs[0].error.clone().expect("original job error");
    assert_eq!(
        error.code,
        ErrorCode::HttpError,
        "the original failure cause stays on the in-memory terminal job: {error:?}"
    );
    assert_eq!(active_count(&failed), 2);
    let waiting_job = wait_for_terminal(harness.engine(), &result.added[2].job_id).await;
    assert_eq!(
        waiting_job.status,
        JobStatus::Completed,
        "a job whose failure cannot be persisted must still free its slot: {:?}",
        waiting_job.error
    );
    gate.release();
    let gated_job = wait_for_terminal(harness.engine(), &result.added[1].job_id).await;
    assert_eq!(
        gated_job.status,
        JobStatus::Completed,
        "{:?}",
        gated_job.error
    );
    let final_snapshot = wait_until_all_terminal(harness.engine(), 3, "faith in the queue").await;
    assert_eq!(
        statuses(&final_snapshot),
        vec![
            JobStatus::Failed,
            JobStatus::Completed,
            JobStatus::Completed
        ]
    );
    harness.close().await;
}

/// R11: 종료 상태 저장이 실패해 메모리에서만 실패한 작업은, DB가 다시 쓰일 수
/// 있게 된 뒤에도 DB 상태가 뒤처져 있다는 이유로 목록 제거를 거부하면 안 된다.
#[tokio::test]
async fn r11_memory_only_failed_job_is_removed_despite_a_stale_database_status() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_700_031u64;
    publish_article(&harness, article_id, 1);
    let failing_path = format!("/articles/{article_id}");
    harness.site.serve(&failing_path, TestResponse::status(500));
    install_trigger(
        &harness,
        "CREATE TRIGGER refuse_job1_failed BEFORE UPDATE ON jobs
         WHEN OLD.id = 'job-1' AND NEW.status = 'failed'
         BEGIN SELECT RAISE(ABORT, 'failure blocked'); END;",
    );
    let result = submit(&harness, &article_url(&harness, article_id)).await;
    assert_eq!(result.added.len(), 1);
    let job_id = result.added[0].job_id.clone();
    let failed = wait_for_snapshot(
        harness.engine(),
        "the job to end as failed in memory",
        |snapshot| {
            snapshot.jobs.len() == 1
                && snapshot.jobs[0].id == job_id
                && snapshot.jobs[0].status == JobStatus::Failed
        },
    )
    .await;
    assert_eq!(
        failed.jobs[0].error.as_ref().map(|error| error.code),
        Some(ErrorCode::HttpError)
    );
    let stored_status: Option<String> = Connection::open(harness.database_path())
        .expect("open observation database")
        .query_row("SELECT status FROM jobs WHERE id = ?1", [&job_id], |row| {
            row.get(0)
        })
        .ok();
    assert_ne!(
        stored_status.as_deref(),
        Some("failed"),
        "the database still has the stale unfinished status"
    );

    drop_trigger(&harness, "refuse_job1_failed");
    let removed = harness
        .engine()
        .remove_job(&job_id)
        .await
        .expect("a memory-only terminal job can be removed once the DB accepts writes");
    assert!(
        removed.jobs.is_empty(),
        "the failed job must actually disappear from the list"
    );
    let remaining: i64 = Connection::open(harness.database_path())
        .expect("open observation database")
        .query_row(
            "SELECT COUNT(*) FROM jobs WHERE id = ?1",
            [&job_id],
            |row| row.get(0),
        )
        .expect("count removed job rows");
    assert_eq!(remaining, 0, "the stale job row is deleted");
    harness.close().await;
    harness.open().await;
    assert!(
        harness.engine().snapshot().jobs.is_empty(),
        "the removed job stays removed after restart"
    );
    harness.close().await;
}

#[tokio::test]
async fn a_claim_write_failure_keeps_the_completion_and_frees_the_slot() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let first = 9_700_055u64;
    let gated = 9_700_056u64;
    let waiting = 9_700_057u64;
    for article_id in [first, gated, waiting] {
        publish_article(&harness, article_id, 1);
    }
    install_trigger(
        &harness,
        "CREATE TRIGGER refuse_claim_job3 BEFORE UPDATE ON jobs
         WHEN OLD.id = 'job-3' AND NEW.status = 'resolving' AND NEW.metadata_json IS NULL
         BEGIN SELECT RAISE(ABORT, 'claim write blocked'); END;",
    );
    let gate = harness.site.hold_response(&format!("/articles/{gated}"));
    let input = format!(
        "{} {} {}",
        article_url(&harness, first),
        article_url(&harness, gated),
        article_url(&harness, waiting)
    );
    let result = submit(&harness, &input).await;
    assert_eq!(result.added.len(), 3);
    wait_for_request_count(&harness.site, &format!("/articles/{gated}"), 1).await;

    let after_first = wait_for_snapshot(
        harness.engine(),
        "the completed job to keep its success while the next job claims from memory",
        |snapshot| {
            snapshot.jobs.len() == 3
                && snapshot.jobs[0].status == JobStatus::Completed
                && snapshot.jobs[1].status == JobStatus::Resolving
                && snapshot.jobs[2].status != JobStatus::Queued
        },
    )
    .await;
    assert_eq!(
        after_first.jobs[0].status,
        JobStatus::Completed,
        "the completion and its history were writable; only the next claim row was rejected: {:?}",
        after_first.jobs[0].error
    );
    assert!(after_first.jobs[0].error.is_none());
    assert_eq!(active_count(&after_first), 2);
    let waiting_job = wait_for_terminal(harness.engine(), &result.added[2].job_id).await;
    assert_eq!(
        waiting_job.status,
        JobStatus::Completed,
        "the next job must start and finish even though its claim row could not be written: {:?}",
        waiting_job.error
    );
    let history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(
        history
            .iter()
            .map(|record| record.article_id)
            .collect::<Vec<_>>(),
        vec![first, waiting],
        "the first job's history was committed with its terminal row"
    );
    gate.release();
    let gated_job = wait_for_terminal(harness.engine(), &result.added[1].job_id).await;
    assert_eq!(
        gated_job.status,
        JobStatus::Completed,
        "{:?}",
        gated_job.error
    );
    let final_snapshot =
        wait_until_all_terminal(harness.engine(), 3, "all jobs after claim-write failure").await;
    assert_eq!(
        statuses(&final_snapshot),
        vec![
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed
        ]
    );
    harness.close().await;
}

#[tokio::test]
async fn shutdown_does_not_start_waiting_jobs_and_recovers_every_unfinished_job() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_ids = [9_700_060u64, 9_700_061, 9_700_062, 9_700_063];
    for article_id in article_ids {
        publish_article(&harness, article_id, 1);
    }
    let paths = article_ids
        .iter()
        .map(|article_id| format!("/articles/{article_id}"))
        .collect::<Vec<_>>();
    let mut gates = paths
        .iter()
        .map(|path| Some(harness.site.hold_response(path)))
        .collect::<Vec<Option<ResponseGate>>>();
    let input = article_ids
        .iter()
        .map(|article_id| article_url(&harness, *article_id))
        .collect::<Vec<_>>()
        .join("\n");
    let result = submit(&harness, &input).await;
    assert_eq!(
        statuses(&result.snapshot),
        vec![
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued,
            JobStatus::Queued
        ]
    );
    for path in &paths[..2] {
        wait_for_request_count(&harness.site, path, 1).await;
    }

    let engine = harness.engine().clone();
    engine.shutdown().await;
    let after_shutdown = engine.snapshot();
    drop(engine);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        harness.engine().snapshot(),
        after_shutdown,
        "shutdown must not publish another snapshot or claim waiting jobs"
    );
    assert_eq!(
        statuses(&after_shutdown),
        vec![
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued,
            JobStatus::Queued
        ],
        "aborted active jobs remain unfinished and waiting jobs stay queued"
    );
    assert_eq!(request_count(&harness.site, &paths[2]), 0);
    assert_eq!(request_count(&harness.site, &paths[3]), 0);

    harness.close().await;
    for gate in gates[..2].iter_mut() {
        gate.take().expect("old gate").release();
    }
    gates[0] = Some(harness.site.hold_response(&paths[0]));
    gates[1] = Some(harness.site.hold_response(&paths[1]));

    harness.open().await;
    let recovered = harness.engine().snapshot();
    assert_eq!(recovered.jobs.len(), 4);
    for job in &recovered.jobs {
        assert_eq!(job.status, JobStatus::Queued);
        assert_eq!(job.progress, JobProgress::default());
    }
    let (seen, recorder) = start_snapshot_recorder(harness.engine());
    let two_active = wait_for_snapshot(
        harness.engine(),
        "two recovered jobs to start after shutdown",
        |snapshot| {
            snapshot.jobs.len() == 4
                && statuses(snapshot)
                    == vec![
                        JobStatus::Resolving,
                        JobStatus::Resolving,
                        JobStatus::Queued,
                        JobStatus::Queued,
                    ]
        },
    )
    .await;
    assert_eq!(active_count(&two_active), 2);
    for path in &paths[..2] {
        wait_for_request_count(&harness.site, path, 2).await;
    }
    assert_eq!(request_count(&harness.site, &paths[2]), 0);
    assert_eq!(request_count(&harness.site, &paths[3]), 0);

    gates[0].take().expect("recovery A gate").release();
    gates[1].take().expect("recovery B gate").release();
    let next_two = wait_for_snapshot(
        harness.engine(),
        "the two waiting jobs to start after the recovered active jobs finish",
        |snapshot| {
            snapshot.jobs.len() == 4
                && snapshot.jobs[0].status == JobStatus::Completed
                && snapshot.jobs[1].status == JobStatus::Completed
                && snapshot.jobs[2].status != JobStatus::Queued
                && snapshot.jobs[3].status != JobStatus::Queued
        },
    )
    .await;
    assert_eq!(active_count(&next_two), 2);
    for path in &paths[2..] {
        wait_for_request_count(&harness.site, path, 1).await;
    }
    gates[2].take().expect("C gate").release();
    gates[3].take().expect("D gate").release();
    let final_snapshot =
        wait_until_all_terminal(harness.engine(), 4, "all jobs after shutdown recovery").await;
    assert_eq!(
        statuses(&final_snapshot),
        vec![
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed
        ]
    );
    let seen = stop_snapshot_recorder(&seen, recorder).await;
    for snapshot in &seen {
        assert_slot_and_active_article_invariants(snapshot);
    }
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shutdown_during_a_job_ending_does_not_start_the_waiting_job() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let first = 9_700_090u64;
    let gated = 9_700_091u64;
    let waiting = 9_700_092u64;
    publish_article(&harness, first, 2);
    publish_article(&harness, gated, 1);
    publish_article(&harness, waiting, 1);
    let first_slide_path = format!("/cdn/{first}/1.webp");
    let first_second_slide = format!("/cdn/{first}/2.webp");
    let gated_path = format!("/articles/{gated}");
    let waiting_path = format!("/articles/{waiting}");
    let first_gate = harness.site.hold_response(&first_second_slide);
    let gated_gate = harness.site.hold_response(&gated_path);
    let input = format!(
        "{} {} {}",
        article_url(&harness, first),
        article_url(&harness, gated),
        article_url(&harness, waiting)
    );
    let result = submit(&harness, &input).await;
    assert_eq!(result.added.len(), 3);
    let first_job_id = result.added[0].job_id.clone();
    wait_for_request_count(&harness.site, &first_slide_path, 1).await;
    wait_for_request_count(&harness.site, &first_second_slide, 1).await;
    wait_for_request_count(&harness.site, &gated_path, 1).await;
    let partial = wait_for_snapshot(
        harness.engine(),
        "첫 작업이 Slide 1을 검증하고 Slide 2를 기다리는 상태",
        |snapshot| {
            snapshot.jobs.len() == 3
                && snapshot.jobs[0].status == JobStatus::Downloading
                && snapshot.jobs[0].progress.completed == 1
                && snapshot.jobs[0].progress.total == Some(2)
            // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
        },
    )
    .await;
    assert_eq!(
        partial.jobs[0].output_folder, None,
        "내려받는 중인 Download Job의 outputFolder는 null이어야 한다"
    );

    // staging의 검증된 Slide 파일 핸들을 쥐어 최종 폴더 이동을 막는다.
    let staging = staging_folder(&harness.database_path(), &first_job_id);
    let blocked_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    first_gate.release();
    // 최종 경로 기록은 끝났지만 이동은 막혀 있는 상태를 기다린다.
    wait_for_condition("첫 작업의 최종 경로 기록", || {
        stored_paths(&harness.database_path(), &first_job_id)
            .1
            .is_some()
    })
    .await;
    // 이제 SQLite writer lock을 쥐어 완료 기록을 막는다.
    let blocker = Connection::open(harness.database_path()).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    drop(blocked_handle);
    let first_final = harness.default_download_root.join(first.to_string());
    wait_for_condition("첫 작업의 최종 폴더 공개", || {
        first_final.join("001.webp").is_file() && first_final.join("002.webp").is_file()
    })
    .await;

    let engine = harness.engine().clone();
    let (shutdown_started_tx, shutdown_started_rx) = tokio::sync::oneshot::channel::<()>();
    let shutdown_task = tokio::spawn(async move {
        let shutdown = engine.shutdown();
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
    // shutdown 요청이 관찰된 뒤 writer lock을 풀어 완료 트랜잭션이 진행되게 한다.
    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);
    tokio::time::timeout(Duration::from_secs(10), shutdown_task)
        .await
        .expect("shutdown timed out")
        .expect("join shutdown");

    // shutdown은 시작된 worker task를 모두 abort하고 기다린 뒤 반환하므로,
    // 고정 sleep 없이도 대기 작업이 요청을 보내지 않았음을 관찰할 수 있다.
    assert_eq!(
        request_count(&harness.site, &waiting_path),
        0,
        "shutdown must not launch a waiting job even while a job ending was in flight"
    );
    let after = harness.engine().snapshot();
    assert_eq!(
        after.jobs.len(),
        3,
        "shutdown must keep all three jobs in the snapshot; failed jobs: {}",
        failed_job_details(&after)
    );
    assert!(
        matches!(
            after.jobs[0].status,
            JobStatus::Completed | JobStatus::Resolving | JobStatus::Downloading
        ),
        "the in-flight completion either settled or was aborted by shutdown: {:?}; failed jobs: {}",
        after.jobs[0].status,
        failed_job_details(&after)
    );
    assert_eq!(
        after.jobs[1].status,
        JobStatus::Resolving,
        "the gated job must remain resolving after shutdown; failed jobs: {}",
        failed_job_details(&after)
    );
    assert!(
        matches!(
            after.jobs[2].status,
            JobStatus::Queued | JobStatus::Resolving
        ),
        "the waiting job stays unfinished without a worker: {:?}; failed jobs: {}",
        after.jobs[2].status,
        failed_job_details(&after)
    );
    assert_slot_and_active_article_invariants(&after);

    gated_gate.release();
    harness.close().await;
    harness.open().await;
    let final_snapshot = wait_until_all_terminal(
        harness.engine(),
        3,
        "all jobs after shutdown during a job ending",
    )
    .await;
    assert_eq!(
        statuses(&final_snapshot),
        vec![
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed
        ],
        "all jobs must complete after shutdown during a job ending; failed jobs: {}",
        failed_job_details(&final_snapshot)
    );
    harness.close().await;
}

#[tokio::test]
async fn recovery_does_not_run_two_unfinished_rows_for_one_article_together() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let first = 9_700_095u64;
    let gated = 9_700_096u64;
    let completed = 9_700_097u64;
    for article_id in [first, gated, completed] {
        publish_article(&harness, article_id, 1);
    }
    install_trigger(
        &harness,
        "CREATE TRIGGER refuse_job1_terminal BEFORE UPDATE ON jobs
         WHEN OLD.id = 'job-1' AND NEW.status IN ('completed', 'failed')
         BEGIN SELECT RAISE(ABORT, 'final state blocked'); END;",
    );
    let gated_path = format!("/articles/{gated}");
    let gate = harness.site.hold_response(&gated_path);
    let input = format!(
        "{} {} {}",
        article_url(&harness, first),
        article_url(&harness, gated),
        article_url(&harness, completed)
    );
    let result = submit(&harness, &input).await;
    assert_eq!(result.added.len(), 3);
    wait_for_request_count(&harness.site, &gated_path, 1).await;
    let first_failed_in_memory = wait_for_snapshot(
        harness.engine(),
        "job-1 to fail in memory while its DB row stays unfinished",
        |snapshot| {
            snapshot.jobs.len() == 3
                && snapshot.jobs[0].status == JobStatus::Failed
                && snapshot.jobs[1].status == JobStatus::Resolving
                && snapshot.jobs[2].status == JobStatus::Completed
        },
    )
    .await;
    assert_eq!(
        first_failed_in_memory.jobs[0]
            .error
            .as_ref()
            .map(|error| error.code),
        Some(ErrorCode::StorageError)
    );
    gate.release();
    let gated_job = wait_for_terminal(harness.engine(), &result.added[1].job_id).await;
    assert_eq!(gated_job.status, JobStatus::Completed);

    // 실패 상태가 메모리에만 남아 있으므로 같은 Article을 다시 제출할 수 있다.
    // viewer 요청을 잠가 두어 종료 시점까지 새 작업을 미완료로 유지한다.
    let viewer_path = format!("/viewer?articleId={first}&page=1");
    let old_viewer_gate = harness.site.hold_response(&viewer_path);
    let resubmitted = submit(&harness, &article_url(&harness, first)).await;
    assert_eq!(resubmitted.added.len(), 1);
    assert_eq!(resubmitted.snapshot.jobs.len(), 4);
    wait_for_request_count(&harness.site, &viewer_path, 1).await;

    let engine = harness.engine().clone();
    engine.shutdown().await;
    drop(engine);
    old_viewer_gate.release();
    harness.close().await;
    drop_trigger(&harness, "refuse_job1_terminal");

    // SQLite에는 같은 Article의 미완료 행이 둘 남아 있다. job-1은 Failed 상태가
    // 저장되지 못한 오래된 시도이고 job-4는 viewer에서 막힌 최신 시도다.
    // 복구는 오래된 행을 failed(storage_error)로 기록하고 최신 행만 실행해야 한다.
    let viewer_before_recovery = request_count(&harness.site, &viewer_path);
    assert_eq!(
        viewer_before_recovery, 1,
        "the first attempt should have reached the viewer once before shutdown"
    );
    let new_viewer_gate = harness.site.hold_response(&viewer_path);
    harness.open().await;
    // 첫 시도는 기준값에 포함하므로 복구 후 새 요청 한 건만 더 기다린다.
    wait_for_request_count(&harness.site, &viewer_path, viewer_before_recovery + 1).await;
    let after_recovery = wait_for_snapshot(
        harness.engine(),
        "the older duplicate row to be failed while the newest row runs",
        |snapshot| {
            snapshot.jobs.len() == 4
                && snapshot.jobs[0].status == JobStatus::Failed
                && snapshot.jobs[0].error.as_ref().map(|error| error.code)
                    == Some(ErrorCode::StorageError)
                && snapshot.jobs[1].status == JobStatus::Completed
                && snapshot.jobs[2].status == JobStatus::Completed
                && snapshot.jobs[3].status == JobStatus::Resolving
        },
    )
    .await;
    assert_eq!(active_count(&after_recovery), 1);
    assert_eq!(
        request_count(&harness.site, &viewer_path),
        viewer_before_recovery + 1,
        "the older unfinished row must not run again"
    );
    new_viewer_gate.release();

    let final_snapshot = wait_until_all_terminal(
        harness.engine(),
        4,
        "the newest recovered row to finish while the older row stays failed",
    )
    .await;
    assert_eq!(
        statuses(&final_snapshot),
        vec![
            JobStatus::Failed,
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed
        ]
    );
    assert_eq!(
        request_count(&harness.site, &viewer_path),
        viewer_before_recovery + 1,
        "only the newest recovered row may have reached the viewer"
    );

    // 다시 열어도 오래된 행은 Failed로 남아 있고 새로 실행되지 않는다.
    harness.reopen().await;
    let reopened = harness.engine().snapshot();
    assert_eq!(
        statuses(&reopened),
        vec![
            JobStatus::Failed,
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed
        ]
    );
    assert_eq!(
        request_count(&harness.site, &viewer_path),
        viewer_before_recovery + 1,
        "reopening again must not rerun the superseded row"
    );
    harness.close().await;
}

#[tokio::test]
async fn a_restart_does_not_rerun_an_older_attempt_over_newer_completed_history() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_id = 9_700_100u64;
    publish_article(&harness, article_id, 1);
    install_trigger(
        &harness,
        "CREATE TRIGGER refuse_job1_terminal BEFORE UPDATE ON jobs
         WHEN OLD.id = 'job-1' AND NEW.status IN ('completed', 'failed')
         BEGIN SELECT RAISE(ABORT, 'final state blocked'); END;",
    );
    let old_root = harness.default_download_root.clone();
    let newer_root = harness
        .data_root
        .parent()
        .expect("data root under temp")
        .join("newer-downloads");
    let first = submit(&harness, &article_url(&harness, article_id)).await;
    assert_eq!(first.added.len(), 1);
    let first_failed = wait_for_snapshot(
        harness.engine(),
        "the first attempt to fail in memory with its closing write blocked",
        |snapshot| {
            snapshot.jobs.len() == 1
                && snapshot.jobs[0].status == JobStatus::Failed
                && snapshot.jobs[0].error.as_ref().map(|error| error.code)
                    == Some(ErrorCode::StorageError)
                && snapshot.jobs[0].output_folder.is_none()
        },
    )
    .await;
    assert_eq!(first_failed.jobs.len(), 1);
    assert!(
        old_root
            .join(article_id.to_string())
            .join("001.webp")
            .is_file(),
        "첫 시도가 공개한 최종 폴더는 그대로 남아 있어야 한다"
    );

    // 같은 Article을 새 다운로드 루트로 다시 제출한다. 사용자는 이미 첫 시도를
    // 실패로 보았고, 이번 시도는 새 루트와 새 Completed History를 만든다.
    harness
        .engine()
        .update_settings(hentaipaw_engine::Settings {
            download_root: newer_root.clone(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
            output_mode: Default::default(),
        })
        .await
        .expect("save the newer download root");
    let second = submit(&harness, &article_url(&harness, article_id)).await;
    assert_eq!(second.added.len(), 1);
    let second_job = wait_for_terminal(harness.engine(), &second.added[0].job_id).await;
    assert_eq!(
        second_job.status,
        JobStatus::Completed,
        "{:?}",
        second_job.error
    );
    assert_eq!(
        second_job.output_folder,
        Some(newer_root.join(article_id.to_string()))
    );
    let expected_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(expected_history.len(), 1);
    assert_eq!(
        expected_history[0].output_folder,
        Some(newer_root.join(article_id.to_string()))
    );

    drop_trigger(&harness, "refuse_job1_terminal");
    let requests_before_restart = harness.site.request_paths().len();
    harness.close().await;
    harness.open().await;
    let restored = harness.engine().snapshot();
    assert_eq!(restored.jobs.len(), 2);
    assert_eq!(restored.jobs[0].status, JobStatus::Failed);
    assert_eq!(
        restored.jobs[0].error.as_ref().map(|error| error.code),
        Some(ErrorCode::StorageError)
    );
    assert_eq!(restored.jobs[1].status, JobStatus::Completed);
    assert_eq!(
        restored.jobs[1].output_folder,
        Some(newer_root.join(article_id.to_string()))
    );
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read Completed History after restart"),
        expected_history,
        "the older attempt must not rerun and overwrite the newer Completed History"
    );
    assert_eq!(
        harness.site.request_paths().len(),
        requests_before_restart,
        "recovery must not send any request for the superseded attempt"
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_submission_and_job_ending_preserve_slot_and_queue_order() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    let article_ids = [9_700_070u64, 9_700_071, 9_700_072, 9_700_073];
    for article_id in article_ids {
        publish_article(&harness, article_id, 1);
    }
    let paths = article_ids
        .iter()
        .map(|article_id| format!("/articles/{article_id}"))
        .collect::<Vec<_>>();
    let gate_a = harness.site.hold_response(&paths[0]);
    let gate_b = harness.site.hold_response(&paths[1]);
    let initial = format!(
        "{} {} {}",
        harness.site.url(&paths[0]),
        harness.site.url(&paths[1]),
        harness.site.url(&paths[2])
    );
    let result = submit(&harness, &initial).await;
    assert_eq!(result.added.len(), 3);
    wait_for_request_count(&harness.site, &paths[0], 1).await;
    wait_for_request_count(&harness.site, &paths[1], 1).await;
    let (seen, recorder) = start_snapshot_recorder(harness.engine());

    let engine = harness.engine().clone();
    let fourth = harness.site.url(&paths[3]);
    let submit_task = tokio::spawn(async move { engine.submit_text(&fourth).await });
    tokio::task::yield_now().await;
    gate_a.release();
    let fourth_result = submit_task
        .await
        .expect("join the concurrent submission")
        .expect("submit the fourth Article");
    // Keep B's gate closed until the earlier queued job C has actually
    // started. Once both slots free at the same time, C and D are both active
    // and their HTTP requests may arrive in either order; the queue-order
    // guarantee is that C is claimed before D, which is visible in snapshots
    // and deterministic when only one slot frees.
    wait_for_request_count(&harness.site, &paths[2], 1).await;
    gate_b.release();

    let final_snapshot = wait_until_all_terminal(
        harness.engine(),
        4,
        "all four jobs after the concurrent ending",
    )
    .await;
    assert_eq!(
        statuses(&final_snapshot),
        vec![
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed
        ]
    );
    assert_eq!(fourth_result.added.len(), 1);
    assert_eq!(fourth_result.added[0].article_id, article_ids[3]);
    assert!(fourth_result.duplicates.is_empty());
    assert_eq!(
        final_snapshot
            .jobs
            .iter()
            .map(|job| job.article_id)
            .collect::<Vec<_>>(),
        article_ids,
        "the concurrent submission appends after the existing queue"
    );
    let seen = stop_snapshot_recorder(&seen, recorder).await;
    assert!(
        seen.windows(2)
            .all(|pair| pair[0].revision < pair[1].revision),
        "snapshots must remain strictly ordered"
    );
    for snapshot in std::iter::once(&fourth_result.snapshot)
        .chain(seen.iter())
        .chain(std::iter::once(&final_snapshot))
    {
        assert_slot_and_active_article_invariants(snapshot);
        if snapshot.jobs.len() == 4 && snapshot.jobs[3].status != JobStatus::Queued {
            assert!(
                snapshot.jobs[2].status != JobStatus::Queued,
                "the fourth job must not start before the earlier queued job: {:?}",
                statuses(snapshot)
            );
        }
    }
    let requests = harness.site.request_paths();
    let position = |path: &str| {
        requests
            .iter()
            .position(|requested| requested == path)
            .unwrap_or_else(|| panic!("missing request for {path}"))
    };
    assert!(
        position(&paths[2]) < position(&paths[3]),
        "the queued job C must start before the concurrently added job D: {requests:?}"
    );
    harness.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_duplicate_checks_and_job_endings_stay_consistent() {
    for round in 0..6u64 {
        let mut harness = DurableHarness::start().await;
        harness.open().await;
        let article_ids = [9_700_080u64, 9_700_081, 9_700_082];
        for article_id in article_ids {
            publish_article(&harness, article_id, 1);
        }
        let paths = article_ids
            .iter()
            .map(|article_id| format!("/articles/{article_id}"))
            .collect::<Vec<_>>();
        let gate_a = harness.site.hold_response(&paths[0]);
        let gate_b = harness.site.hold_response(&paths[1]);
        let input = format!(
            "{} {} {}",
            harness.site.url(&paths[0]),
            harness.site.url(&paths[1]),
            harness.site.url(&paths[2])
        );
        let initial = submit(&harness, &input).await;
        assert_eq!(initial.added.len(), 3);
        wait_for_request_count(&harness.site, &paths[0], 1).await;
        wait_for_request_count(&harness.site, &paths[1], 1).await;
        let (seen, recorder) = start_snapshot_recorder(harness.engine());

        let engine = harness.engine().clone();
        let contest = harness.site.url(&paths[0]);
        let submit_task = tokio::spawn(async move { engine.submit_text(&contest).await });
        if round % 2 == 1 {
            tokio::task::yield_now().await;
        }
        gate_a.release();
        let contested = submit_task
            .await
            .expect("join the racing submission")
            .expect("submit the contested Article");
        gate_b.release();
        let expected_jobs = 3 + contested.added.len();
        let final_snapshot = wait_until_all_terminal(
            harness.engine(),
            expected_jobs,
            "all jobs after the duplicate race",
        )
        .await;

        if contested.added.is_empty() {
            assert_eq!(
                contested.duplicates,
                vec![DuplicateArticle {
                    article_id: article_ids[0],
                    reason: DuplicateReason::AlreadyActive,
                }],
                "round {round}: an active Article is reported once as already_active"
            );
            assert_eq!(final_snapshot.jobs.len(), 3);
        } else {
            assert_eq!(
                contested.added.len(),
                1,
                "round {round}: only one new job may be added for the contested Article"
            );
            assert_eq!(contested.added[0].article_id, article_ids[0]);
            assert_ne!(contested.added[0].job_id, "job-1");
            assert!(
                contested.duplicates.is_empty(),
                "round {round}: adding the Article after the old job ended is not a duplicate"
            );
            assert_eq!(final_snapshot.jobs.len(), 4);
        }
        let seen = stop_snapshot_recorder(&seen, recorder).await;
        for snapshot in std::iter::once(&contested.snapshot)
            .chain(seen.iter())
            .chain(std::iter::once(&final_snapshot))
        {
            assert_slot_and_active_article_invariants(snapshot);
        }
        if let Some(added) = contested.added.first() {
            for snapshot in &seen {
                let Some(new_job) = snapshot.jobs.iter().find(|job| job.id == added.job_id) else {
                    continue;
                };
                if new_job.status.is_terminal() {
                    continue;
                }
                let old_job = snapshot
                    .jobs
                    .iter()
                    .find(|job| job.id == "job-1")
                    .expect("the original job is present");
                assert!(
                    old_job.status.is_terminal(),
                    "round {round}: the replacement job became non-terminal while the original was still active: {:?}",
                    snapshot
                );
            }
        }
        harness.close().await;
    }
}
