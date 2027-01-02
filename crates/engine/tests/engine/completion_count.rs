use hentaipaw_engine::{DownloadJob, JobStatus, OutputMode};

use crate::redownload::{complete_article, force_redownload_job, settings_for};
use crate::support::{
    article_url, publish_slides, submit_one_article, wait_for_job, wait_for_terminal,
    DurableHarness, TestArticle, TestResponse, VALID_PNG, VALID_WEBP,
};

async fn failed_job(harness: &DurableHarness, article_id: u64) -> DownloadJob {
    let site = &harness.site;
    let first = format!("/cdn/{article_id}/1.webp");
    let second = format!("/cdn/{article_id}/2.webp");
    site.serve(&first, TestResponse::bytes(VALID_WEBP.to_vec()));
    site.serve(&second, TestResponse::status(500));
    let mut article = TestArticle::new(article_id);
    article.title = format!("Failed {article_id}");
    article.slide_urls = vec![site.url(&first), site.url(&second)];
    site.publish(&article);
    let submitted = submit_one_article(harness.engine(), &article_url(site, article_id)).await;
    let failed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        failed.status,
        JobStatus::Failed,
        "error: {:?}",
        failed.error
    );
    failed
}

async fn cancelled_job(harness: &DurableHarness, article_id: u64) -> DownloadJob {
    let paths = publish_slides(&harness.site, article_id, &[VALID_PNG]);
    let gate = harness.site.hold_response(&paths[0]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    wait_for_job(harness.engine(), &submitted.id, |job| {
        job.status == JobStatus::Downloading
    })
    .await;
    let snapshot = harness
        .engine()
        .cancel_job(&submitted.id)
        .await
        .expect("cancel downloading job");
    let cancelled = snapshot
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .cloned()
        .expect("cancelled job in snapshot");
    assert_eq!(cancelled.status, JobStatus::Cancelled);
    gate.release();
    cancelled
}

#[tokio::test]
async fn completion_count_counts_applied_completions_and_ignores_other_endings_and_deletions() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let article_id = 9_710_001u64;

    assert_eq!(harness.engine().completed_count(), 0);
    let completed = complete_article(&harness, article_id, &[VALID_WEBP]).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(harness.engine().completed_count(), 1);

    let failed = failed_job(&harness, 9_710_002).await;
    assert_eq!(failed.status, JobStatus::Failed);
    assert_eq!(
        harness.engine().completed_count(),
        1,
        "실패한 작업은 세지 않는다"
    );

    let cancelled = cancelled_job(&harness, 9_710_003).await;
    assert_eq!(cancelled.status, JobStatus::Cancelled);
    assert_eq!(
        harness.engine().completed_count(),
        1,
        "취소한 작업은 세지 않는다"
    );

    let replacement_id = force_redownload_job(harness.engine(), article_id).await;
    let replacement = wait_for_terminal(harness.engine(), &replacement_id).await;
    assert_eq!(
        replacement.status,
        JobStatus::Completed,
        "{:?}",
        replacement.error
    );
    assert_eq!(
        harness.engine().completed_count(),
        2,
        "교체 작업의 완료도 한 번 센다"
    );

    harness
        .engine()
        .reset_completed_history()
        .await
        .expect("reset Completed History");
    assert_eq!(
        harness.engine().completed_count(),
        2,
        "완료 직후 기록을 지워도 카운터는 그대로다"
    );

    let removed = harness
        .engine()
        .remove_job(&replacement_id)
        .await
        .expect("remove completed job");
    assert!(removed.jobs.iter().all(|job| job.id != replacement_id));
    assert_eq!(
        harness.engine().completed_count(),
        2,
        "완료 작업을 지워도 카운터는 그대로다"
    );

    let another = complete_article(&harness, 9_710_004, &[VALID_PNG]).await;
    assert_eq!(another.status, JobStatus::Completed, "{:?}", another.error);
    assert_eq!(harness.engine().completed_count(), 3);
    harness
        .engine()
        .clear_completed_jobs()
        .await
        .expect("clear completed jobs");
    assert_eq!(
        harness.engine().completed_count(),
        3,
        "완료 목록을 비워도 카운터는 그대로다"
    );
    harness.close().await;
}

#[tokio::test]
async fn completion_count_starts_from_zero_for_jobs_already_completed_at_open() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    settings_for(&harness, "{id}", OutputMode::Folder, true).await;
    let completed = complete_article(&harness, 9_710_010, &[VALID_WEBP]).await;
    assert_eq!(completed.status, JobStatus::Completed);
    assert_eq!(harness.engine().completed_count(), 1);

    harness.close().await;
    harness.open().await;
    assert_eq!(
        harness.engine().completed_count(),
        0,
        "앱을 시작할 때 이미 완료돼 있던 작업은 세지 않는다"
    );
    assert!(harness
        .engine()
        .snapshot()
        .jobs
        .iter()
        .any(|job| { job.id == completed.id && job.status == JobStatus::Completed }));

    let next = complete_article(&harness, 9_710_011, &[VALID_PNG]).await;
    assert_eq!(next.status, JobStatus::Completed, "{:?}", next.error);
    assert_eq!(harness.engine().completed_count(), 1);
    harness.close().await;
}
