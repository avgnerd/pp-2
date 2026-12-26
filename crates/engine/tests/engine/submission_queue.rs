use std::sync::Arc;
use std::time::Duration;

use crate::support::{wait_for_terminal, EngineHarness, TestArticle, TestResponse, VALID_WEBP};
use hentaipaw_engine::{
    ClearanceOutcome, DownloaderEngine, DuplicateArticle, DuplicateReason, EngineSnapshot,
    JobStatus,
};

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
                .map(|job| (job.article_id, job.status))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn collect_snapshots(
    mut rx: tokio::sync::watch::Receiver<EngineSnapshot>,
    expected_jobs: usize,
) -> Vec<EngineSnapshot> {
    let mut seen = Vec::new();
    loop {
        let snapshot = rx.borrow_and_update().clone();
        seen.push(snapshot.clone());
        if snapshot.jobs.len() == expected_jobs
            && snapshot.jobs.iter().all(|job| job.status.is_terminal())
        {
            return seen;
        }
        tokio::time::timeout(Duration::from_secs(15), rx.changed())
            .await
            .expect("timed out waiting for the next snapshot")
            .expect("engine snapshot channel closed before every job finished");
    }
}

#[tokio::test]
async fn keeps_at_most_two_jobs_active_and_starts_queued_jobs_in_order() {
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let site = &harness.site;
    let article_ids = [9_300_101u64, 9_300_102, 9_300_103, 9_300_104];
    let mut slide_paths = Vec::new();
    for (index, &article_id) in article_ids.iter().enumerate() {
        let slide_path = format!("/cdn/{article_id}/1.webp");
        // Job A fails at its Slide so the failure path must free a slot too.
        let response = if index == 0 {
            TestResponse::status(500)
        } else {
            TestResponse::bytes(VALID_WEBP.to_vec())
        };
        site.serve(&slide_path, response);
        let mut article = TestArticle::new(article_id);
        article.slide_urls = vec![site.url(&slide_path)];
        site.publish(&article);
        slide_paths.push(slide_path);
    }
    let mut gates = slide_paths
        .iter()
        .map(|path| Some(site.hold_response(path)))
        .collect::<Vec<_>>();

    let input = article_ids
        .iter()
        .map(|article_id| site.url(&format!("/articles/{article_id}")))
        .collect::<Vec<_>>()
        .join("\n");

    let rx = harness.engine.subscribe();
    let collector = tokio::spawn(collect_snapshots(rx, article_ids.len()));
    // Let the collector observe the pre-submission snapshot before anything moves.
    tokio::task::yield_now().await;
    let before = harness.engine.snapshot();
    let result = harness
        .engine
        .submit_text(&input)
        .await
        .expect("text is always accepted");

    assert_eq!(
        result
            .added
            .iter()
            .map(|added| added.article_id)
            .collect::<Vec<_>>(),
        article_ids,
        "Download Jobs are created in the order the Articles appear"
    );
    assert_eq!(
        statuses(&result.snapshot),
        vec![
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued,
            JobStatus::Queued,
        ],
        "the initial two slots are claimed and the rest stay queued in the one submission snapshot"
    );
    assert_eq!(
        result.snapshot.revision,
        before.revision + 1,
        "adding the batch and claiming the initial two starts is one snapshot"
    );

    // Freeze the first two jobs at their gated Slide responses.
    let checkpoint = wait_for_snapshot(
        &harness.engine,
        "the first two jobs to reach Slides",
        |snapshot| {
            statuses(snapshot)
                == vec![
                    JobStatus::Downloading,
                    JobStatus::Downloading,
                    JobStatus::Queued,
                    JobStatus::Queued,
                ]
        },
    )
    .await;
    assert_eq!(active_count(&checkpoint), 2);
    for article_id in &article_ids[2..] {
        let path = format!("/articles/{article_id}");
        assert!(
            !site
                .request_paths()
                .iter()
                .any(|requested| requested == &path),
            "a queued job must not be requested before a slot is free: {path} was fetched"
        );
    }

    // A job that is still queued is not finished, so it already blocks duplicates.
    let stable = harness.engine.snapshot();
    let queued_duplicate = harness
        .engine
        .submit_text(&site.url(&format!("/articles/{}", article_ids[2])))
        .await
        .expect("text is always accepted");
    assert!(queued_duplicate.added.is_empty());
    assert_eq!(
        queued_duplicate.duplicates,
        vec![DuplicateArticle {
            article_id: article_ids[2],
            reason: DuplicateReason::AlreadyActive,
        }],
        "a queued Download Job counts as already active"
    );
    assert_eq!(
        queued_duplicate.snapshot, stable,
        "an all-duplicate submission does not publish a snapshot"
    );

    // Job A (index 0) fails and frees its slot; the first queued job C starts.
    gates[0].take().expect("gate for job A").release();
    let after_a = wait_for_snapshot(
        &harness.engine,
        "job C to start after job A fails",
        |snapshot| {
            statuses(snapshot)
                == vec![
                    JobStatus::Failed,
                    JobStatus::Downloading,
                    JobStatus::Downloading,
                    JobStatus::Queued,
                ]
        },
    )
    .await;
    assert_eq!(active_count(&after_a), 2);
    assert!(
        site.request_paths()
            .iter()
            .any(|path| path == &format!("/articles/{}", article_ids[2])),
        "the next queued job starts once a slot is freed"
    );
    assert!(
        !site
            .request_paths()
            .iter()
            .any(|path| path == &format!("/articles/{}", article_ids[3])),
        "the fourth job must wait while two other jobs are active"
    );

    // Job B (index 1) completes and frees its slot; the last queued job D starts.
    gates[1].take().expect("gate for job B").release();
    let after_b = wait_for_snapshot(
        &harness.engine,
        "job D to start after job B completes",
        |snapshot| {
            statuses(snapshot)
                == vec![
                    JobStatus::Failed,
                    JobStatus::Completed,
                    JobStatus::Downloading,
                    JobStatus::Downloading,
                ]
        },
    )
    .await;
    assert_eq!(active_count(&after_b), 2);
    let requests = site.request_paths();
    let position = |article_id: u64| {
        let path = format!("/articles/{article_id}");
        requests
            .iter()
            .position(|requested| requested == &path)
            .unwrap_or_else(|| panic!("missing Article request {path}: {requests:?}"))
    };
    assert!(
        position(article_ids[2]) < position(article_ids[3]),
        "queued jobs start in submission order: {requests:?}"
    );

    gates[2].take().expect("gate for job C").release();
    gates[3].take().expect("gate for job D").release();
    let final_snapshot = wait_for_snapshot(&harness.engine, "every job to finish", |snapshot| {
        snapshot.jobs.len() == 4 && snapshot.jobs.iter().all(|job| job.status.is_terminal())
    })
    .await;
    assert_eq!(
        statuses(&final_snapshot),
        vec![
            JobStatus::Failed,
            JobStatus::Completed,
            JobStatus::Completed,
            JobStatus::Completed,
        ],
        "failure and completion both free a slot for the queued jobs"
    );

    let seen = tokio::time::timeout(Duration::from_secs(10), collector)
        .await
        .expect("snapshot collector timed out")
        .expect("snapshot collector task panicked");
    assert!(
        seen.windows(2)
            .all(|pair| pair[0].revision < pair[1].revision),
        "observed snapshot revisions must strictly increase"
    );
    for snapshot in &seen {
        assert!(
            active_count(snapshot) <= 2,
            "no observed snapshot may have more than two active jobs: revision {} has statuses {:?}",
            snapshot.revision,
            statuses(snapshot)
        );
        if snapshot
            .jobs
            .get(2)
            .is_some_and(|job| job.status != JobStatus::Queued)
        {
            assert!(
                snapshot.jobs[0].status.is_terminal(),
                "job C must not start while job A is still active: {:?}",
                snapshot
            );
        }
        if snapshot
            .jobs
            .get(3)
            .is_some_and(|job| job.status != JobStatus::Queued)
        {
            assert!(
                snapshot.jobs[1].status.is_terminal(),
                "job D must not start while job B is still active: {:?}",
                snapshot
            );
        }
    }
    let first_started = |index: usize| {
        seen.iter()
            .find(|snapshot| {
                snapshot
                    .jobs
                    .get(index)
                    .is_some_and(|job| job.status != JobStatus::Queued)
            })
            .map(|snapshot| snapshot.revision)
            .expect("job was never started")
    };
    let first_terminal = |index: usize| {
        seen.iter()
            .find(|snapshot| {
                snapshot
                    .jobs
                    .get(index)
                    .is_some_and(|job| job.status.is_terminal())
            })
            .map(|snapshot| snapshot.revision)
            .expect("job never became terminal")
    };
    assert_eq!(
        first_started(0),
        first_started(1),
        "both initial slots are claimed in the submission snapshot"
    );
    assert!(
        first_started(2) >= first_terminal(0),
        "job C cannot start before job A's terminal state"
    );
    assert!(
        first_started(3) >= first_terminal(1),
        "job D cannot start before job B's terminal state"
    );
    assert!(
        first_started(2) <= first_started(3),
        "job C starts before job D"
    );
    harness.engine.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn simultaneous_submissions_of_the_same_article_create_one_job() {
    const TASKS: usize = 8;
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let article_id = 9_300_201u64;
    let article_path = format!("/articles/{article_id}");
    let base = harness
        .site
        .base_url()
        .as_str()
        .trim_end_matches('/')
        .to_string();
    // Hold the Article response so whichever submission wins stays active while
    // every other submission checks and creates under the same state lock.
    let gate = harness.site.hold_response(&article_path);
    let barrier = Arc::new(tokio::sync::Barrier::new(TASKS));
    let mut handles = Vec::new();
    for index in 0..TASKS {
        let engine = harness.engine.clone();
        let barrier = Arc::clone(&barrier);
        let input = if index % 2 == 0 {
            format!("{base}/articles/{article_id}")
        } else {
            format!("{base}/viewer?articleId={article_id}&page=2")
        };
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            engine
                .submit_text(&input)
                .await
                .expect("text is always accepted")
        }));
    }

    let mut results = Vec::new();
    for handle in handles {
        results.push(handle.await.expect("submission task panicked"));
    }

    let mut added = Vec::new();
    let mut duplicates = Vec::new();
    for result in &results {
        assert_eq!(
            result.snapshot.jobs.len(),
            1,
            "every simultaneous submission must observe the same single Download Job"
        );
        for entry in &result.added {
            assert_eq!(entry.article_id, article_id);
            added.push(entry.job_id.clone());
        }
        for entry in &result.duplicates {
            assert_eq!(entry.article_id, article_id);
            assert_eq!(entry.reason, DuplicateReason::AlreadyActive);
            duplicates.push(entry.clone());
        }
    }
    assert_eq!(
        added.len(),
        1,
        "exactly one simultaneous submission may add the Article: {added:?}"
    );
    assert_eq!(
        duplicates.len(),
        TASKS - 1,
        "every other simultaneous submission reports already_active"
    );
    let job_id = added[0].clone();
    let snapshot = harness.engine.snapshot();
    assert_eq!(
        snapshot.jobs.len(),
        1,
        "the engine must hold exactly one job for the contested Article"
    );
    assert_eq!(snapshot.jobs[0].id, job_id);
    assert_eq!(snapshot.jobs[0].article_id, article_id);
    assert_eq!(
        snapshot.jobs[0].source_url.as_str(),
        harness.site.url(&article_path),
        "both URL forms resolve to the same canonical Article URL"
    );

    gate.release();
    let job = wait_for_terminal(&harness.engine, &job_id).await;
    assert_eq!(
        job.status,
        JobStatus::Failed,
        "the held Article has no document route, so it fails after the gate is released"
    );
    assert_eq!(
        harness
            .site
            .request_paths()
            .iter()
            .filter(|path| *path == &article_path)
            .count(),
        1,
        "only the single created job may fetch the Article"
    );
    assert_eq!(
        harness.engine.snapshot().jobs.len(),
        1,
        "a completed/failed duplicate check must not have created a second job"
    );
    harness.engine.shutdown().await;
}
