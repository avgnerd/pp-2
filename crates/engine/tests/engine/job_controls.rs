//! 이슈 #7의 **Download Job** 제어, 이어받기 **Slide Sequence** 비교,
//! 처음부터 다시 받기 시험.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;

use crate::support::{
    article_url, list_dir_sorted, open_handle_blocking_rename, publish_article, request_count,
    save_slide_limit, slide_facts, staging_folder, stored_paths, submit_one_article, viewer_path,
    wait_for_condition, wait_for_job, wait_for_terminal, DurableHarness, EngineHarness,
    StoredSlideFact, TestArticle, TestResponse, TestSite, VALID_PNG, VALID_WEBP,
};
use hentaipaw_engine::{
    DownloadJob, DownloaderEngine, EngineSnapshot, ErrorCode, JobProgress, JobStatus, RetryPolicy,
    Settings, Url,
};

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

async fn id_harness() -> EngineHarness {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    harness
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
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
    })
    .await
}

async fn wait_for_article_changed(engine: &DownloaderEngine, job_id: &str) -> DownloadJob {
    wait_for_job(engine, job_id, |job| {
        job.status == JobStatus::Failed
            && job
                .error
                .as_ref()
                .is_some_and(|error| error.code == ErrorCode::ArticleChanged)
    })
    .await
}

async fn retry_expecting_article_changed(
    harness: &DurableHarness,
    job_id: &str,
    article_id: u64,
    staging: &Path,
    facts: &[StoredSlideFact],
    expected_views: usize,
    final_parent: &Path,
) -> DownloadJob {
    harness.engine().retry_job(job_id).await.unwrap();
    let changed = wait_for_article_changed(harness.engine(), job_id).await;
    let error = changed.error.as_ref().expect("article changed error");
    assert!(
        error.message.contains("Slide Sequence"),
        "{}",
        error.message
    );
    assert_eq!(error.slide_index, None);
    assert!(changed.output_folder.is_none());
    assert_eq!(
        changed.progress,
        JobProgress {
            completed: 1,
            total: Some(3),
            bytes_per_second: None,
        }
    );
    assert_eq!(slide_facts(&harness.database_path(), job_id), facts);
    assert!(staging.join("001.webp").is_file());
    assert!(!final_parent.exists(), "최종 폴더를 만들지 않는다");
    assert_eq!(
        request_count(&harness.site, &viewer_path(article_id)),
        expected_views
    );
    changed
}

#[tokio::test]
async fn control_commands_only_apply_in_their_states_and_unknown_jobs_are_noops() {
    let harness = id_harness().await;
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
    wait_for_downloading(engine, &a_id, 0, 1).await;
    wait_for_downloading(engine, &b_id, 0, 1).await;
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
    let harness = id_harness().await;
    // 앞 Slide 하나만 검증한 채 일시정지·재개하는 시험이라 한 번에 한 Slide만 받는다.
    save_slide_limit(&harness.engine, 1).await;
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
    wait_for_downloading(engine, &a_id, 1, 3).await;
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
            bytes_per_second: None,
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
            && job.progress.completed == 1
            && job.progress.total == Some(3)
        // Downloading 중 속도는 타이밍에 따라 Some/None이므로 여기서 단언하지 않는다.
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
            bytes_per_second: None,
        }
    );
    assert_resumed_three_slide_requests(site, a, &a_paths);
    let folder = completed.output_folder.expect("output folder");
    assert_complete_folder(&folder, &["001.webp", "002.webp", "003.webp"]);
    // 작업 B와 C도 정상 완료된다.
    let completed_b = wait_for_terminal(engine, &b_id).await;
    assert_eq!(completed_b.status, JobStatus::Completed);
    assert_eq!(request_count(site, &b_paths[0]), 1);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn paused_job_stays_paused_across_restart_and_resumes_with_progress() {
    let mut harness = DurableHarness::start().await;
    harness.open().await;
    // Slide 1만 검증된 진행률을 확인하는 시험이라 한 번에 한 Slide만 받는다.
    save_slide_limit(harness.engine(), 1).await;
    let article_id = 9_800_201u64;
    let paths = publish_article(&harness.site, article_id, 3);
    let gate = harness.site.hold_response(&paths[1]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    wait_for_downloading(harness.engine(), &submitted.id, 1, 3).await;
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
                    bytes_per_second: None,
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
            bytes_per_second: None,
        }
    );
    assert_resumed_three_slide_requests(&harness.site, article_id, &paths);
    assert_complete_folder(
        completed.output_folder.as_ref().expect("output folder"),
        &["001.webp", "002.webp", "003.webp"],
    );
    harness.close().await;
}

#[tokio::test]
async fn cancel_deletes_only_its_temp_files_and_it_can_be_added_again_after_restart() {
    let mut harness = DurableHarness::start().await;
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
        wait_for_downloading(harness.engine(), id, 1, 2).await;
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
    assert_complete_folder(&folder, &["001.webp", "002.webp"]);
    assert_eq!(request_count(&harness.site, &a_paths[0]), 2);
    assert_eq!(request_count(&harness.site, &a_paths[1]), 2);
    assert_eq!(std::fs::read(&keep).expect("read user file"), b"user file");
    harness.close().await;
}

#[derive(Clone, Copy, Debug)]
enum MoveControl {
    Pause,
    Cancel,
}

impl MoveControl {
    async fn send(self, engine: &DownloaderEngine, job_id: &str) -> EngineSnapshot {
        match self {
            Self::Pause => engine.pause_job(job_id).await,
            Self::Cancel => engine.cancel_job(job_id).await,
        }
        .expect("control command succeeds")
    }
}

/// 최종 폴더로 옮기기가 시작됐지만 staging 파일의 공유 잠금 때문에 멈춰 있는
/// 작업. `nested/{id}` 템플릿을 써서 옮기기 시작 전에 만드는 `nested` 부모
/// 폴더가 생기는 것으로 공개 시작을 확실히 관찰한다.
struct BlockedFinalMove {
    harness: EngineHarness,
    job_id: String,
    paths: Vec<String>,
    staging: PathBuf,
    final_folder: PathBuf,
    handle: Option<File>,
}

impl BlockedFinalMove {
    async fn start(article_id: u64) -> Self {
        let harness = EngineHarness::start().await;
        harness
            .engine
            .update_settings(Settings {
                download_root: harness.download_root(),
                metadata_sidecars: true,
                output_template: "nested/{id}".to_string(),
                output_mode: Default::default(),
                max_concurrent_jobs: 2,
                max_concurrent_slides_per_job: 4,
                max_concurrent_requests: 8,
                listing_batch_pages: 10,
                proxy: Default::default(),
            })
            .await
            .expect("save the nested output template");
        let paths = publish_article(&harness.site, article_id, 2);
        let gate = harness.site.hold_response(&paths[1]);
        let submitted =
            submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
        wait_for_downloading(&harness.engine, &submitted.id, 1, 2).await;
        let staging = staging_folder(&harness.database_path(), &submitted.id);
        let handle = open_handle_blocking_rename(&staging.join("001.webp"));
        gate.release();
        let final_folder = harness
            .download_root()
            .join("nested")
            .join(article_id.to_string());
        wait_for_condition("final move started", || {
            final_folder.parent().is_some_and(Path::exists)
        })
        .await;
        Self {
            harness,
            job_id: submitted.id,
            paths,
            staging,
            final_folder,
            handle: Some(handle),
        }
    }

    fn release_move(&mut self) {
        drop(self.handle.take().expect("blocking move handle"));
    }

    fn job<'a>(&self, snapshot: &'a EngineSnapshot) -> &'a hentaipaw_engine::DownloadJob {
        snapshot
            .jobs
            .iter()
            .find(|job| job.id == self.job_id)
            .expect("controlled job in snapshot")
    }
}

fn assert_complete_folder(folder: &Path, slides: &[&str]) {
    let mut expected = slides
        .iter()
        .map(|name| name.to_string())
        .collect::<Vec<_>>();
    expected.extend(["ComicInfo.xml".to_string(), "info.json".to_string()]);
    assert_eq!(list_dir_sorted(folder), expected);
}

fn assert_resumed_three_slide_requests(site: &TestSite, article_id: u64, paths: &[String]) {
    assert_eq!(request_count(site, &paths[0]), 1);
    assert_eq!(request_count(site, &paths[1]), 2);
    assert_eq!(request_count(site, &paths[2]), 1);
    assert_eq!(request_count(site, &format!("/articles/{article_id}")), 1);
    assert_eq!(
        request_count(site, &viewer_path(article_id)),
        2,
        "재개한 작업은 viewer를 다시 읽어 저장된 Slide Sequence와 비교한다"
    );
}

#[tokio::test]
async fn pause_and_cancel_after_the_final_move_starts_wait_for_an_intact_completion() {
    for (offset, control) in [MoveControl::Pause, MoveControl::Cancel]
        .into_iter()
        .enumerate()
    {
        let mut blocked = BlockedFinalMove::start(9_800_401 + offset as u64).await;
        let engine = blocked.harness.engine.clone();
        let job_id = blocked.job_id.clone();
        let mut task = tokio::spawn(async move { control.send(&engine, &job_id).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(150), &mut task)
                .await
                .is_err(),
            "{control:?}는 옮기기가 끝날 때까지 기다려야 한다"
        );
        blocked.release_move();
        let snapshot = tokio::time::timeout(Duration::from_secs(5), &mut task)
            .await
            .expect("옮기가 끝나면 제어 명령이 돌아온다")
            .expect("join control task");
        let job = blocked.job(&snapshot);
        assert_eq!(
            job.status,
            JobStatus::Completed,
            "{control:?}: {:?}",
            job.error
        );
        assert_eq!(
            job.output_folder.as_deref(),
            Some(blocked.final_folder.as_path())
        );
        assert_complete_folder(&blocked.final_folder, &["001.webp", "002.webp"]);
        assert!(!blocked.staging.exists());
        assert_eq!(request_count(&blocked.harness.site, &blocked.paths[0]), 1);
        assert_eq!(request_count(&blocked.harness.site, &blocked.paths[1]), 1);
        assert_eq!(
            request_count(
                &blocked.harness.site,
                &format!("/articles/{}", job.article_id)
            ),
            1
        );
        assert_eq!(
            request_count(&blocked.harness.site, &viewer_path(job.article_id)),
            1
        );
        let history = blocked
            .harness
            .engine
            .completed_history()
            .await
            .expect("read history");
        assert_eq!(history.len(), 1);
        blocked.harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn pause_and_cancel_during_a_failed_final_move_keep_the_failure_and_retry_succeeds() {
    for (offset, control) in [MoveControl::Pause, MoveControl::Cancel]
        .into_iter()
        .enumerate()
    {
        let article_id = 9_800_451 + offset as u64;
        let mut blocked = BlockedFinalMove::start(article_id).await;
        let engine = blocked.harness.engine.clone();
        let job_id = blocked.job_id.clone();
        let mut task = tokio::spawn(async move { control.send(&engine, &job_id).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(150), &mut task)
                .await
                .is_err(),
            "{control:?}는 옮기기 결과를 기다려야 한다"
        );
        let snapshot = tokio::time::timeout(Duration::from_secs(8), &mut task)
            .await
            .expect("옮기기가 실패로 끝나면 제어 명령이 돌아온다")
            .expect("join control task");
        let job = blocked.job(&snapshot);
        assert_eq!(job.status, JobStatus::Failed, "{control:?}");
        let error = job.error.as_ref().expect("move failure");
        assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
        assert!(job.output_folder.is_none());
        assert!(!blocked.final_folder.exists());
        assert_complete_folder(&blocked.staging, &["001.webp", "002.webp"]);

        blocked.release_move();
        blocked
            .harness
            .engine
            .retry_job(&blocked.job_id)
            .await
            .unwrap();
        let completed = wait_for_terminal(&blocked.harness.engine, &blocked.job_id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{control:?}: {:?}",
            completed.error
        );
        assert_eq!(
            completed.output_folder.as_deref(),
            Some(blocked.final_folder.as_path())
        );
        assert_complete_folder(&blocked.final_folder, &["001.webp", "002.webp"]);
        assert!(!blocked.staging.exists());
        assert_eq!(
            request_count(&blocked.harness.site, &format!("/articles/{article_id}")),
            1,
            "재시도는 Article을 다시 읽지 않는다"
        );
        assert_eq!(
            request_count(&blocked.harness.site, &viewer_path(article_id)),
            1,
            "모든 Slide가 검증돼 재시도는 viewer를 다시 읽지 않는다"
        );
        blocked.harness.engine.shutdown().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_and_cancel_waiting_for_the_final_move_do_not_block_shutdown() {
    for (offset, control) in [MoveControl::Pause, MoveControl::Cancel]
        .into_iter()
        .enumerate()
    {
        let mut blocked = BlockedFinalMove::start(9_800_501 + offset as u64).await;
        let engine = blocked.harness.engine.clone();
        let job_id = blocked.job_id.clone();
        let mut control_task = tokio::spawn(async move { control.send(&engine, &job_id).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(150), &mut control_task)
                .await
                .is_err(),
            "{control:?}가 옮기기 끝을 기다리고 있어야 한다"
        );
        let shutdown_engine = blocked.harness.engine.clone();
        let mut shutdown_task = tokio::spawn(async move { shutdown_engine.shutdown().await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        blocked.release_move();
        tokio::time::timeout(Duration::from_secs(4), &mut shutdown_task)
            .await
            .expect("옮기를 기다리는 제어 명령이 종료를 막으면 안 된다")
            .expect("join shutdown task");
        tokio::time::timeout(Duration::from_secs(2), &mut control_task)
            .await
            .expect("종료가 시도를 중단하면 기다리던 제어 명령도 풀려야 한다")
            .expect("join control task");
        assert_complete_folder(&blocked.final_folder, &["001.webp", "002.webp"]);
    }
}

#[tokio::test]
async fn pause_then_immediate_resume_never_runs_the_same_job_twice() {
    let harness = id_harness().await;
    // 첫 Slide 쓰기 중에 일시정지하므로 두 번째 Slide가 함께 요청되지 않게 한 번에 한 Slide만 받는다.
    save_slide_limit(&harness.engine, 1).await;
    let article_id = 9_800_601u64;
    let paths = publish_article(&harness.site, article_id, 2);
    let gate = harness.site.hold_response(&paths[0]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    wait_for_downloading(&harness.engine, &submitted.id, 0, 2).await;
    let staging = staging_folder(&harness.database_path(), &submitted.id);
    wait_for_condition("staging folder created", || staging.is_dir()).await;
    std::fs::write(staging.join("001.webp"), VALID_WEBP).expect("create a slide being written");
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("Slide 1 write blocked at rename", || {
        staging.join("001.webp.part").exists()
    })
    .await;

    let pause_engine = harness.engine.clone();
    let pause_job_id = submitted.id.clone();
    let mut pause_task = tokio::spawn(async move { pause_engine.pause_job(&pause_job_id).await });
    wait_for_job(&harness.engine, &submitted.id, |job| {
        job.status == JobStatus::Paused
    })
    .await;
    assert!(
        tokio::time::timeout(Duration::from_millis(100), &mut pause_task)
            .await
            .is_err(),
        "일시정지 명령은 이전 시도가 파일 쓰기를 끝내고 멈출 때까지 기다린다"
    );
    // 이전 시도가 아직 파일 쓰기에서 멈춰 있다. 이때 재개하면 새 시도는
    // 이전 시도가 완전히 끝난 뒤에만 시작해야 한다.
    let resumed = harness.engine.resume_job(&submitted.id).await.unwrap();
    assert_eq!(status_of(&resumed, &submitted.id), JobStatus::Queued);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(
        status_of(&harness.engine.snapshot(), &submitted.id),
        JobStatus::Queued,
        "이전 시도가 끝나기 전에 새 시도가 시작되면 안 된다"
    );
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
    assert_complete_folder(&folder, &["001.webp", "002.webp"]);
    assert_eq!(request_count(&harness.site, &paths[0]), 2);
    assert_eq!(request_count(&harness.site, &paths[1]), 1);
    assert_eq!(request_count(&harness.site, &viewer_path(article_id)), 2);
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
    let harness = id_harness().await;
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
            bytes_per_second: None,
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
            bytes_per_second: None,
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
    let mut harness = DurableHarness::start_pristine().await;
    harness.open().await;
    let root = harness.default_download_root.clone();
    let captured_template = "captured/{artist}/{title} ({id})";
    harness
        .engine()
        .update_settings(Settings {
            download_root: root.clone(),
            metadata_sidecars: true,
            output_template: captured_template.to_string(),
            output_mode: Default::default(),
            max_concurrent_jobs: 2,
            // Slide 순서 변경과 이어받기만 보는 시험이라 한 번에 한 Slide만 받는다.
            max_concurrent_slides_per_job: 1,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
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
            bytes_per_second: None,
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
    let final_parent = root.join("captured");

    // 같은 Slide 수와 경로지만 순서가 다르면 article_changed.
    let mut reordered = TestArticle::new(article_id);
    reordered.slide_urls = vec![
        harness.site.url(&old_paths[0]),
        harness.site.url(&old_paths[2]),
        harness.site.url(&old_paths[1]),
    ];
    harness.site.publish(&reordered);
    retry_expecting_article_changed(
        &harness,
        &submitted.id,
        article_id,
        &old_staging,
        &facts_before,
        views_before + 1,
        &final_parent,
    )
    .await;

    // 같은 수와 순서지만 경로 하나가 다르면 article_changed.
    let moved_path = format!("/cdn/{article_id}/moved/2.webp");
    let mut moved = TestArticle::new(article_id);
    moved.slide_urls = vec![
        harness.site.url(&old_paths[0]),
        harness.site.url(&moved_path),
        harness.site.url(&old_paths[2]),
    ];
    harness.site.publish(&moved);
    retry_expecting_article_changed(
        &harness,
        &submitted.id,
        article_id,
        &old_staging,
        &facts_before,
        views_before + 2,
        &final_parent,
    )
    .await;
    assert_eq!(request_count(&harness.site, &moved_path), 0);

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
    retry_expecting_article_changed(
        &harness,
        &submitted.id,
        article_id,
        &old_staging,
        &facts_before,
        views_before + 3,
        &final_parent,
    )
    .await;
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        1,
        "재시도는 Article을 다시 읽지 않는다"
    );
    assert_eq!(
        stored_paths(&harness.database_path(), &submitted.id).0,
        Some(old_staging.clone()),
        "받아 둔 기록은 그대로 남는다"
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
            output_mode: Default::default(),
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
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
            bytes_per_second: None,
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
        views_before + 4,
        "처음부터 다시 받기는 viewer의 Slide Sequence를 새로 읽는다"
    );
    assert_eq!(request_count(&harness.site, &old_paths[0]), 1);
    assert_eq!(request_count(&harness.site, &old_paths[1]), 4);
    assert_eq!(request_count(&harness.site, &old_paths[2]), 0);
    assert_eq!(request_count(&harness.site, &new_paths[0]), 1);
    assert_eq!(request_count(&harness.site, &new_paths[1]), 1);
    harness.close().await;
}

#[tokio::test]
async fn viewer_read_failure_keeps_progress_and_a_later_retry_recovers() {
    let harness = id_harness().await;
    // Slide 1만 검증된 진행률을 확인하는 시험이라 한 번에 한 Slide만 받는다.
    save_slide_limit(&harness.engine, 1).await;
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
            bytes_per_second: None,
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
            bytes_per_second: None,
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
    let harness = id_harness().await;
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
    // `downloading`은 첫 Slide 요청보다 먼저 보인다. 요청 전에 일시정지하면 아래에서
    // 세는 요청 수가 달라지므로 요청이 온 것까지 기다린다.
    for (job_id, path) in job_ids.iter().zip(&paths).take(2) {
        wait_for_downloading(engine, job_id, 0, 1).await;
        wait_for_condition("the first Slide request before pausing", || {
            request_count(site, &path[0]) == 1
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
    wait_for_downloading(engine, &job_ids[2], 0, 1).await;
    assert_eq!(
        status_of(&engine.snapshot(), &job_ids[3]),
        JobStatus::Queued
    );
    gates[0].take().expect("A gate").release();

    engine.pause_job(&job_ids[1]).await.unwrap();
    wait_for_downloading(engine, &job_ids[3], 0, 1).await;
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
    wait_for_downloading(engine, &job_ids[0], 0, 1).await;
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
    wait_for_downloading(engine, &job_ids[1], 0, 1).await;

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
        assert_eq!(request_count(site, &format!("/articles/{id}")), 1);
        let expected_viewer = if index < 2 { 2 } else { 1 };
        assert_eq!(request_count(site, &viewer_path(*id)), expected_viewer);
        let slide_count = if index < 2 { 2 } else { 1 };
        assert_eq!(request_count(site, &paths[index][0]), slide_count);
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn transition_storage_failure_keeps_the_original_state_and_a_later_attempt_succeeds() {
    // 일시정지 상태 저장 실패.
    let harness = id_harness().await;
    let site = &harness.site;
    let article_id = 9_801_101u64;
    let paths = publish_article(site, article_id, 2);
    let gate = site.hold_response(&paths[1]);
    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_for_downloading(&harness.engine, &submitted.id, 1, 2).await;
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
    let harness = id_harness().await;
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
            bytes_per_second: None,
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

/// 첫 재시도까지의 지연. "바로 통한다"는 상한보다 충분히 길어, 제어가 재시도
/// 지연을 기다린 뒤에야 통한 경우와 구분된다.
const RETRY_WAIT_INITIAL_DELAY: Duration = Duration::from_secs(5);
/// 재시도 예정 시각이 지났는지 확인할 때 두는 여유.
const RETRY_WAIT_MARGIN: Duration = Duration::from_millis(500);
/// 재시도 대기 중 제어가 "바로" 통했다고 보는 상한.
const IMMEDIATE_INTERRUPT_LIMIT: Duration = Duration::from_secs(3);

fn retry_wait_policy() -> RetryPolicy {
    RetryPolicy {
        response_retry_initial_delay: RETRY_WAIT_INITIAL_DELAY,
        ..RetryPolicy::default()
    }
}

async fn start_waiting_on_retry(article_id: u64) -> (EngineHarness, DownloadJob, Instant) {
    let harness =
        EngineHarness::start_with_policy(Duration::from_secs(5), retry_wait_policy()).await;
    harness.use_id_template().await;
    publish_article(&harness.site, article_id, 1);
    harness.site.serve_sequence(
        &format!("/articles/{article_id}"),
        vec![TestResponse::status(503)],
    );
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    wait_for_condition("first attempt before retry wait", || {
        request_count(&harness.site, &format!("/articles/{article_id}")) == 1
    })
    .await;
    let first_request_at = Instant::now();
    tokio::time::sleep(Duration::from_millis(80)).await;
    (harness, submitted, first_request_at)
}

/// 첫 재시도 예정 시각(최대 `RETRY_WAIT_INITIAL_DELAY`)이 지난 뒤에도 요청이
/// 없어야 한다. 느린 환경에서 예정 시각 전에 확인하지 않도록 여유를 둔다.
async fn assert_no_retry(
    site: &TestSite,
    article_id: u64,
    first_request_at: Instant,
    message: &str,
) {
    let retry_due = first_request_at + RETRY_WAIT_INITIAL_DELAY + RETRY_WAIT_MARGIN;
    let remaining = retry_due.saturating_duration_since(Instant::now());
    if !remaining.is_zero() {
        tokio::time::sleep(remaining).await;
    }
    assert_eq!(
        request_count(site, &format!("/articles/{article_id}")),
        1,
        "{message}"
    );
}

#[tokio::test]
async fn pause_cancel_and_shutdown_interrupt_a_retry_wait_immediately() {
    // 세 경우를 동시에 돌려, 첫 재시도 지연을 늘려도 전체 시간은 한 번의 대기만큼만
    // 걸리게 한다.
    let pause = async {
        // 일시정지 뒤 재개.
        let article_id = 9_802_301u64;
        let (harness, submitted, first_request_at) = start_waiting_on_retry(article_id).await;
        let site = &harness.site;
        let engine = &harness.engine;
        let started = Instant::now();
        let paused = engine.pause_job(&submitted.id).await.unwrap();
        assert_eq!(status_of(&paused, &submitted.id), JobStatus::Paused);
        assert!(
            started.elapsed() < IMMEDIATE_INTERRUPT_LIMIT,
            "재시도 대기 중 일시정지는 바로 통한다: {:?}",
            started.elapsed()
        );
        assert_no_retry(
            site,
            article_id,
            first_request_at,
            "일시정지 뒤 자동 재시도를 보내지 않는다",
        )
        .await;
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
    };

    let cancel = async {
        // 취소.
        let article_id = 9_802_302u64;
        let (harness, submitted, first_request_at) = start_waiting_on_retry(article_id).await;
        let site = &harness.site;
        let engine = &harness.engine;
        let started = Instant::now();
        let cancelled = engine.cancel_job(&submitted.id).await.unwrap();
        assert_eq!(status_of(&cancelled, &submitted.id), JobStatus::Cancelled);
        assert!(
            started.elapsed() < IMMEDIATE_INTERRUPT_LIMIT,
            "재시도 대기 중 취소는 바로 통한다: {:?}",
            started.elapsed()
        );
        assert_no_retry(
            site,
            article_id,
            first_request_at,
            "취소 뒤 자동 재시도를 보내지 않는다",
        )
        .await;
        assert_eq!(
            status_of(&engine.snapshot(), &submitted.id),
            JobStatus::Cancelled
        );
        engine.shutdown().await;
    };

    let shutdown = async {
        // 앱 종료.
        let article_id = 9_802_303u64;
        let (harness, _submitted, first_request_at) = start_waiting_on_retry(article_id).await;
        let site = &harness.site;
        let started = Instant::now();
        tokio::time::timeout(IMMEDIATE_INTERRUPT_LIMIT, harness.engine.shutdown())
            .await
            .expect("재시도 대기 중 종료는 바로 통한다");
        assert!(
            started.elapsed() < IMMEDIATE_INTERRUPT_LIMIT,
            "shutdown waited for the retry backoff: {:?}",
            started.elapsed()
        );
        assert_no_retry(
            site,
            article_id,
            first_request_at,
            "종료 뒤 자동 재시도를 보내지 않는다",
        )
        .await;
    };

    tokio::join!(pause, cancel, shutdown);
}
