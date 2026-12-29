//! 이슈 #14 구현 계약 10~11: 완료 **Download Job**의 결과물 열기
//! (`open_job_output`) 시험.
//!
//! 실제 임시 폴더·SQLite·로컬 HTTP 서버로 완료 작업을 만들고, 실제 탐색기나
//! 다른 프로그램을 띄우지 않는 [`OutputOpener`] 대역을 주입한다. 휴지통 기록을
//! 비우는 경우에도 가짜 [`TrashBin`]을 주입한 [`DurableHarness`]만 쓴다.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use hentaipaw_engine::{
    CompletedHistoryRecord, DownloadJob, DownloaderEngine, EngineError, EngineSnapshot, ErrorCode,
    JobStatus, OutputMode, OutputOpener, Settings, TrashBin,
};

use crate::support::{
    article_url, publish_slides, staging_folder, submit_one_article, wait_for_condition,
    wait_for_job, wait_for_terminal, DurableHarness, EngineHarness, TestResponse, VALID_PNG,
    VALID_WEBP,
};

/// `{id}` 템플릿과 지정한 **Output Mode**를 저장한다.
fn settings_for(root: &Path, template: &str, mode: OutputMode) -> Settings {
    Settings {
        download_root: root.to_path_buf(),
        metadata_sidecars: true,
        output_template: template.to_string(),
        output_mode: mode,
    }
}

async fn use_settings(engine: &DownloaderEngine, root: &Path, template: &str, mode: OutputMode) {
    engine
        .update_settings(settings_for(root, template, mode))
        .await
        .unwrap_or_else(|error| panic!("save test Settings ({mode:?}): {error:?}"));
}

/// `{id}` 템플릿과 주어진 **Output Mode**로 **Download Job** 하나를 완료하고
/// staging 정리까지 기다린 뒤 완료 작업을 돌려준다.
async fn complete_job(harness: &EngineHarness, article_id: u64, mode: OutputMode) -> DownloadJob {
    use_settings(&harness.engine, &harness.download_root(), "{id}", mode).await;
    publish_slides(&harness.site, article_id, &[VALID_WEBP, VALID_PNG]);
    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{mode:?} job {} did not complete: {:?}",
        completed.id,
        completed.error
    );
    let root = harness.download_root();
    wait_for_condition("완료 작업 staging 정리", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    completed
}

fn job_by_id<'a>(snapshot: &'a EngineSnapshot, job_id: &str) -> &'a DownloadJob {
    snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .unwrap_or_else(|| panic!("job {job_id} missing from snapshot: {snapshot:?}"))
}

/// 상태를 바꾸지 않는지 비교하려고 작업 목록 스냅샷과 **Completed History**를
/// 함께 읽는다.
async fn observe(
    engine: &DownloaderEngine,
    context: &str,
) -> (EngineSnapshot, Vec<CompletedHistoryRecord>) {
    let snapshot = engine.snapshot();
    let history = engine
        .completed_history()
        .await
        .unwrap_or_else(|error| panic!("{context}: read Completed History: {error:?}"));
    (snapshot, history)
}

async fn assert_observed_unchanged(
    engine: &DownloaderEngine,
    before: &(EngineSnapshot, Vec<CompletedHistoryRecord>),
    context: &str,
) {
    assert_eq!(
        engine.snapshot(),
        before.0,
        "{context}: the Download Job list, status, and recorded output locations must not change"
    );
    let history = engine
        .completed_history()
        .await
        .unwrap_or_else(|error| panic!("{context}: read Completed History after open: {error:?}"));
    assert_eq!(
        history, before.1,
        "{context}: Completed History must not change"
    );
}

fn assert_output_missing(error: EngineError, expected_path: Option<&Path>, context: &str) {
    assert_eq!(
        error.code,
        ErrorCode::OutputMissing,
        "{context}: expected output_missing, got {error:?}"
    );
    let expected_path = expected_path.map(|path| path.to_string_lossy().into_owned());
    assert_eq!(
        error.path, expected_path,
        "{context}: error.path must be the recorded path (None when no output was recorded)"
    );
    assert!(
        !error.message.is_empty(),
        "{context}: error message must not be empty"
    );
}

fn assert_io_error(error: EngineError, expected_path: &Path, context: &str) {
    assert_eq!(
        error.code,
        ErrorCode::IoError,
        "{context}: expected io_error, got {error:?}"
    );
    let expected = expected_path.to_string_lossy().into_owned();
    assert_eq!(
        error.path.as_deref(),
        Some(expected.as_str()),
        "{context}: error.path must be the recorded path"
    );
    assert!(
        !error.message.is_empty(),
        "{context}: error message must not be empty"
    );
}

type FakeOpenAction = Box<dyn Fn(&Path) -> io::Result<()> + Send + Sync>;

/// 실제 탐색기나 다른 프로그램을 띄우지 않고 받은 경로와 결과만 기록하는
/// [`OutputOpener`] 대역.
struct FakeOpener {
    calls: Mutex<Vec<PathBuf>>,
    action: FakeOpenAction,
}

impl FakeOpener {
    fn succeeding() -> Arc<Self> {
        Self::with_action(|_| Ok(()))
    }

    fn failing(kind: io::ErrorKind, message: &'static str) -> Arc<Self> {
        Self::with_action(move |_| Err(io::Error::new(kind, message)))
    }

    fn with_action(action: impl Fn(&Path) -> io::Result<()> + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            action: Box::new(action),
        })
    }

    fn calls(&self) -> Vec<PathBuf> {
        self.calls.lock().expect("fake opener calls lock").clone()
    }
}

impl OutputOpener for FakeOpener {
    fn open(&self, path: &Path) -> io::Result<()> {
        self.calls
            .lock()
            .expect("fake opener calls lock")
            .push(path.to_path_buf());
        (self.action)(path)
    }
}

/// **Download Job** 목록과 **Completed History**를 바꾸지 않고 완료 작업의 폴더를
/// 연다. opener는 기록된 `output_folder`와 정확히 같은 경로를 한 번만 받는다.
#[tokio::test]
async fn opening_a_completed_folder_passes_the_recorded_folder_and_keeps_state_unchanged() {
    let harness = EngineHarness::start().await;
    let article_id = 9_950_001u64;
    let completed = complete_job(&harness, article_id, OutputMode::Folder).await;
    let folder = completed
        .output_folder
        .clone()
        .expect("folder mode must record output_folder");
    assert_eq!(folder, harness.download_root().join(article_id.to_string()));
    assert_eq!(completed.output_archive, None);
    assert!(folder.join("001.webp").is_file());

    let before = observe(&harness.engine, "before folder open").await;
    let opener = FakeOpener::succeeding();
    harness
        .engine
        .open_job_output(&completed.id, opener.clone())
        .await
        .unwrap_or_else(|error| {
            panic!(
                "open_job_output must succeed for recorded folder {}: {error:?}",
                folder.display()
            )
        });

    assert_eq!(
        opener.calls(),
        vec![folder.clone()],
        "opener must receive exactly the recorded output_folder once"
    );
    assert_observed_unchanged(&harness.engine, &before, "after folder open").await;
    harness.engine.shutdown().await;
}

/// `.cbz`만 기록한 완료 작업은 기록된 `.cbz` 파일을 연다.
#[tokio::test]
async fn opening_a_completed_cbz_passes_the_recorded_archive_and_keeps_state_unchanged() {
    let harness = EngineHarness::start().await;
    let article_id = 9_950_011u64;
    let completed = complete_job(&harness, article_id, OutputMode::Cbz).await;
    assert_eq!(
        completed.output_folder, None,
        "cbz mode must not record an output folder"
    );
    let archive = completed
        .output_archive
        .clone()
        .expect("cbz mode must record output_archive");
    assert_eq!(
        archive,
        harness.download_root().join(format!("{article_id}.cbz"))
    );
    assert!(archive.is_file());

    let before = observe(&harness.engine, "before cbz open").await;
    let opener = FakeOpener::succeeding();
    harness
        .engine
        .open_job_output(&completed.id, opener.clone())
        .await
        .unwrap_or_else(|error| {
            panic!(
                "open_job_output must succeed for recorded archive {}: {error:?}",
                archive.display()
            )
        });

    assert_eq!(
        opener.calls(),
        vec![archive.clone()],
        "opener must receive exactly the recorded output_archive once"
    );
    assert_observed_unchanged(&harness.engine, &before, "after cbz open").await;
    harness.engine.shutdown().await;
}

/// 폴더와 `.cbz`가 모두 기록되면 폴더를 먼저 연다. 폴더만 사라지고 `.cbz`가
/// 남아 있어도 폴더의 `output_missing`으로 실패하며 `.cbz`로 대체하지 않는다.
#[tokio::test]
async fn opening_prefers_the_folder_and_never_falls_back_to_the_archive() {
    let harness = EngineHarness::start().await;
    let article_id = 9_950_021u64;
    let completed = complete_job(&harness, article_id, OutputMode::FolderAndCbz).await;
    let folder = completed
        .output_folder
        .clone()
        .expect("folderAndCbz mode must record output_folder");
    let archive = completed
        .output_archive
        .clone()
        .expect("folderAndCbz mode must record output_archive");
    assert!(folder.is_dir());
    assert!(archive.is_file());

    let before = observe(&harness.engine, "before both-mode open").await;
    let opener = FakeOpener::succeeding();
    harness
        .engine
        .open_job_output(&completed.id, opener.clone())
        .await
        .unwrap_or_else(|error| panic!("open_job_output must open the folder first: {error:?}"));
    assert_eq!(
        opener.calls(),
        vec![folder.clone()],
        "when both deliverables are recorded, the folder takes priority"
    );
    assert_observed_unchanged(&harness.engine, &before, "after both-mode open").await;

    // 폴더만 사라지게 하고 `.cbz`는 그대로 남긴다.
    fs::remove_dir_all(&folder)
        .unwrap_or_else(|error| panic!("remove recorded folder {}: {error}", folder.display()));
    assert!(!folder.exists());
    assert!(
        archive.is_file(),
        "the archive must still exist to prove no fallback"
    );
    let archive_bytes = fs::read(&archive).expect("read archive before failed open");
    let opener_after = FakeOpener::succeeding();
    let error = harness
        .engine
        .open_job_output(&completed.id, opener_after.clone())
        .await
        .expect_err("a missing recorded folder must fail even when the .cbz remains");
    assert_output_missing(error, Some(&folder), "folder removed while archive remains");
    assert!(
        opener_after.calls().is_empty(),
        "the engine must not fall back to the recorded .cbz"
    );
    assert_observed_unchanged(
        &harness.engine,
        &before,
        "after missing folder with archive present",
    )
    .await;
    assert_eq!(
        fs::read(&archive).expect("read archive after failed open"),
        archive_bytes,
        "a failed open must not change the archive"
    );
    harness.engine.shutdown().await;
}

/// 완료 후 기록된 폴더가 그 자리에 없으면 opener를 부르지 않고 기록된 폴더
/// 경로를 싣는 `output_missing`으로 실패한다.
#[tokio::test]
async fn opening_a_missing_folder_reports_output_missing_with_the_recorded_path() {
    let harness = EngineHarness::start().await;
    let article_id = 9_950_031u64;
    let completed = complete_job(&harness, article_id, OutputMode::Folder).await;
    let folder = completed
        .output_folder
        .clone()
        .expect("folder mode must record output_folder");
    fs::remove_dir_all(&folder)
        .unwrap_or_else(|error| panic!("remove recorded folder {}: {error}", folder.display()));
    assert!(!folder.exists());

    let before = observe(&harness.engine, "before missing folder open").await;
    let opener = FakeOpener::succeeding();
    let error = harness
        .engine
        .open_job_output(&completed.id, opener.clone())
        .await
        .expect_err("a missing recorded folder must report output_missing");
    assert_output_missing(error, Some(&folder), "missing recorded folder");
    assert!(
        opener.calls().is_empty(),
        "opener must not be called when the recorded folder is missing"
    );
    assert_observed_unchanged(&harness.engine, &before, "after missing folder open").await;
    harness.engine.shutdown().await;
}

/// 기록된 폴더 자리에 같은 이름의 파일이 있으면 폴더가 없는 것으로 보고
/// `output_missing`과 기록된 경로를 돌려준다.
#[tokio::test]
async fn opening_reports_output_missing_when_a_file_sits_at_the_recorded_folder_path() {
    let harness = EngineHarness::start().await;
    let article_id = 9_950_041u64;
    let completed = complete_job(&harness, article_id, OutputMode::Folder).await;
    let folder = completed
        .output_folder
        .clone()
        .expect("folder mode must record output_folder");
    fs::remove_dir_all(&folder)
        .unwrap_or_else(|error| panic!("remove recorded folder {}: {error}", folder.display()));
    fs::write(&folder, b"not a folder")
        .unwrap_or_else(|error| panic!("write a file at {}: {error}", folder.display()));
    assert!(folder.is_file(), "the folder slot now holds a file");

    let before = observe(&harness.engine, "before wrong-kind folder open").await;
    let opener = FakeOpener::succeeding();
    let error = harness
        .engine
        .open_job_output(&completed.id, opener.clone())
        .await
        .expect_err("a file at the recorded folder path must report output_missing");
    assert_output_missing(error, Some(&folder), "file at recorded folder path");
    assert!(
        opener.calls().is_empty(),
        "opener must not be called for a wrong-kind folder slot"
    );
    assert_observed_unchanged(&harness.engine, &before, "after wrong-kind folder open").await;
    harness.engine.shutdown().await;
}

/// 기록된 `.cbz` 자리에 같은 이름의 폴더가 있으면 파일이 없는 것으로 보고
/// `output_missing`과 기록된 `.cbz` 경로를 돌려준다.
#[tokio::test]
async fn opening_reports_output_missing_when_a_folder_sits_at_the_recorded_archive_path() {
    let harness = EngineHarness::start().await;
    let article_id = 9_950_051u64;
    let completed = complete_job(&harness, article_id, OutputMode::Cbz).await;
    let archive = completed
        .output_archive
        .clone()
        .expect("cbz mode must record output_archive");
    fs::remove_file(&archive)
        .unwrap_or_else(|error| panic!("remove recorded archive {}: {error}", archive.display()));
    fs::create_dir(&archive)
        .unwrap_or_else(|error| panic!("create a folder at {}: {error}", archive.display()));
    assert!(archive.is_dir(), "the archive slot now holds a folder");

    let before = observe(&harness.engine, "before wrong-kind archive open").await;
    let opener = FakeOpener::succeeding();
    let error = harness
        .engine
        .open_job_output(&completed.id, opener.clone())
        .await
        .expect_err("a folder at the recorded archive path must report output_missing");
    assert_output_missing(error, Some(&archive), "folder at recorded archive path");
    assert!(
        opener.calls().is_empty(),
        "opener must not be called for a wrong-kind archive slot"
    );
    assert_observed_unchanged(&harness.engine, &before, "after wrong-kind archive open").await;
    harness.engine.shutdown().await;
}

/// 저장 위치에 닿을 수 없어 경로 확인(`metadata`)이 실패하면 기록된 경로를 싣는
/// `output_missing`이 된다.
///
/// 실제 네트워크 드라이브 대신 로컬에서 결정적으로 같은 오류 경로를 만든다:
/// 다운로드 루트 폴더를 지우고 그 자리에 같은 이름의 일반 파일을 둔다. 그러면
/// 기록된 하위 경로 `<download_root>/<articleId>`의 상위 경로 탐색이 OS
/// `metadata` 오류로 실패한다.
#[tokio::test]
async fn opening_reports_output_missing_when_the_recorded_path_cannot_be_reached() {
    let harness = EngineHarness::start().await;
    let article_id = 9_950_061u64;
    let completed = complete_job(&harness, article_id, OutputMode::Folder).await;
    let folder = completed
        .output_folder
        .clone()
        .expect("folder mode must record output_folder");
    let root = harness.download_root();
    assert!(folder.is_dir());

    fs::remove_dir_all(&root).unwrap_or_else(|error| {
        panic!(
            "remove download root {} to make the recorded path unreachable: {error}",
            root.display()
        )
    });
    fs::write(&root, b"not a directory").unwrap_or_else(|error| {
        panic!(
            "put a file in place of download root {}: {error}",
            root.display()
        )
    });
    let metadata_error = fs::metadata(&folder)
        .expect_err("the recorded child path must be unreachable below a file download root");
    assert!(
        !metadata_error.to_string().is_empty(),
        "the OS metadata error must explain the unreachable recorded path"
    );
    assert!(
        !folder.exists(),
        "the recorded folder path must not resolve while its ancestor is a file"
    );

    let before = observe(&harness.engine, "before unreachable path open").await;
    let opener = FakeOpener::succeeding();
    let error = harness
        .engine
        .open_job_output(&completed.id, opener.clone())
        .await
        .expect_err("an unreachable recorded path must report output_missing");
    assert_output_missing(error, Some(&folder), "unreachable recorded path");
    assert!(
        opener.calls().is_empty(),
        "opener must not be called when path validation cannot reach the recorded path"
    );
    assert_observed_unchanged(&harness.engine, &before, "after unreachable path open").await;
    harness.engine.shutdown().await;
}

/// 경로 확인은 통과했지만 여는 동작이 실패하면 `io_error`와 기록된 경로를
/// 돌려주고, opener는 그 경로로 한 번 호출된다. 폴더와 `.cbz` 모두 같다.
#[tokio::test]
async fn opening_reports_io_error_with_the_recorded_path_when_the_opener_fails() {
    for (index, mode) in [OutputMode::Folder, OutputMode::Cbz]
        .into_iter()
        .enumerate()
    {
        let harness = EngineHarness::start().await;
        let article_id = 9_950_071u64 + index as u64;
        let completed = complete_job(&harness, article_id, mode).await;
        let recorded = match mode {
            OutputMode::Folder => completed
                .output_folder
                .clone()
                .expect("folder mode must record output_folder"),
            OutputMode::Cbz => completed
                .output_archive
                .clone()
                .expect("cbz mode must record output_archive"),
            OutputMode::FolderAndCbz => {
                unreachable!("this test only runs single-deliverable modes")
            }
        };
        assert!(
            recorded.exists(),
            "{mode:?}: the recorded path must exist so validation passes"
        );

        let before = observe(&harness.engine, "before failing opener").await;
        let opener =
            FakeOpener::failing(io::ErrorKind::PermissionDenied, "simulated opener failure");
        let error = harness
            .engine
            .open_job_output(&completed.id, opener.clone())
            .await
            .expect_err("an opener error after path validation must fail");
        assert_io_error(error, &recorded, &format!("{mode:?}: opener failure"));
        assert_eq!(
            opener.calls(),
            vec![recorded.clone()],
            "{mode:?}: opener must be called once with the validated recorded path"
        );
        assert_observed_unchanged(
            &harness.engine,
            &before,
            &format!("{mode:?}: after opener failure"),
        )
        .await;
        harness.engine.shutdown().await;
    }
}

/// 없는 `job_id`는 기록된 경로가 없으므로 `path == None`인 `output_missing`이고
/// opener를 부르지 않는다. 목록에 있는 다른 완료 작업의 결과물도 열지 않는다.
#[tokio::test]
async fn opening_a_missing_job_reports_output_missing_without_a_path() {
    let harness = EngineHarness::start().await;
    let article_id = 9_950_111u64;
    let completed = complete_job(&harness, article_id, OutputMode::Folder).await;

    let before = observe(&harness.engine, "before missing job open").await;
    let opener = FakeOpener::succeeding();
    let error = harness
        .engine
        .open_job_output("missing-job-id", opener.clone())
        .await
        .expect_err("a missing job id must report output_missing");
    assert_output_missing(error, None, "missing job id");
    assert!(
        opener.calls().is_empty(),
        "a missing job id must not open any other job's output"
    );
    assert_observed_unchanged(&harness.engine, &before, "after missing job open").await;
    assert_eq!(
        job_by_id(&harness.engine.snapshot(), &completed.id).status,
        JobStatus::Completed,
        "the existing completed job must remain listed and completed"
    );
    harness.engine.shutdown().await;
}

/// 완료 전 작업(실패·취소)은 결과물 기록이 없으므로 `path == None`인
/// `output_missing`이고 opener를 부르지 않는다.
#[tokio::test]
async fn opening_unfinished_jobs_reports_output_missing_without_a_path() {
    let harness = EngineHarness::start().await;
    use_settings(
        &harness.engine,
        &harness.download_root(),
        "{id}",
        OutputMode::Folder,
    )
    .await;

    // 실패 작업: 두 번째 Slide가 HTTP 500으로 끝난다.
    let failed_article = 9_950_121u64;
    let failed_paths = publish_slides(&harness.site, failed_article, &[VALID_WEBP, VALID_PNG]);
    harness
        .site
        .serve(&failed_paths[1], TestResponse::status(500));
    let failed_submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, failed_article)).await;
    let failed = wait_for_terminal(&harness.engine, &failed_submitted.id).await;
    assert_eq!(
        failed.status,
        JobStatus::Failed,
        "failed job error: {:?}",
        failed.error
    );
    assert_eq!(failed.output_folder, None);
    assert_eq!(failed.output_archive, None);

    let before_failed = observe(&harness.engine, "before failed job open").await;
    let opener = FakeOpener::succeeding();
    let error = harness
        .engine
        .open_job_output(&failed.id, opener.clone())
        .await
        .expect_err("a failed job has no completed output to open");
    assert_output_missing(error, None, "failed job");
    assert!(
        opener.calls().is_empty(),
        "opener must not be called for a failed job"
    );
    assert_observed_unchanged(&harness.engine, &before_failed, "after failed job open").await;

    // 취소 작업: Slide 응답을 붙잡아 두었다가 Downloading 중 취소한다.
    let cancelled_article = 9_950_122u64;
    let cancelled_paths = publish_slides(&harness.site, cancelled_article, &[VALID_PNG]);
    let gate = harness.site.hold_response(&cancelled_paths[0]);
    let cancelled_submitted = submit_one_article(
        &harness.engine,
        &article_url(&harness.site, cancelled_article),
    )
    .await;
    wait_for_job(&harness.engine, &cancelled_submitted.id, |job| {
        job.status == JobStatus::Downloading
    })
    .await;
    let snapshot = harness
        .engine
        .cancel_job(&cancelled_submitted.id)
        .await
        .expect("cancel the downloading job");
    let cancelled = job_by_id(&snapshot, &cancelled_submitted.id).clone();
    assert_eq!(cancelled.status, JobStatus::Cancelled);
    assert_eq!(cancelled.output_folder, None);
    assert_eq!(cancelled.output_archive, None);
    gate.release();
    let cancelled_staging = staging_folder(&harness.database_path(), &cancelled.id);
    wait_for_condition("취소 작업 staging 정리", || {
        !cancelled_staging.exists()
    })
    .await;

    let before_cancelled = observe(&harness.engine, "before cancelled job open").await;
    let opener = FakeOpener::succeeding();
    let error = harness
        .engine
        .open_job_output(&cancelled.id, opener.clone())
        .await
        .expect_err("a cancelled job has no completed output to open");
    assert_output_missing(error, None, "cancelled job");
    assert!(
        opener.calls().is_empty(),
        "opener must not be called for a cancelled job"
    );
    assert_observed_unchanged(
        &harness.engine,
        &before_cancelled,
        "after cancelled job open",
    )
    .await;
    harness.engine.shutdown().await;
}

type FakeTrashAction = Box<dyn FnMut(&Path) -> Result<(), EngineError> + Send>;

/// 실제 Windows 휴지통 대신 시험 전용 폴더로 옮기는 [`TrashBin`] 대역.
struct FakeTrash {
    calls: Mutex<Vec<PathBuf>>,
    action: Mutex<FakeTrashAction>,
}

impl FakeTrash {
    fn moving_into(trash_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            action: Mutex::new(Box::new(move |path: &Path| -> Result<(), EngineError> {
                fs::create_dir_all(&trash_dir).expect("create fake trash directory");
                let name = path.file_name().expect("path file name");
                let destination = trash_dir.join(name);
                fs::rename(path, &destination).unwrap_or_else(|error| {
                    panic!("move {} to fake trash: {error}", path.display())
                });
                Ok(())
            })),
        })
    }

    fn calls(&self) -> Vec<PathBuf> {
        self.calls.lock().expect("fake trash calls lock").clone()
    }
}

impl TrashBin for FakeTrash {
    fn recycle(&self, path: &Path) -> Result<(), EngineError> {
        self.calls
            .lock()
            .expect("fake trash calls lock")
            .push(path.to_path_buf());
        (self.action.lock().expect("fake trash action lock"))(path)
    }
}

/// 목록에 남은 완료 작업이라도 `delete_job_files`로 기록된 결과물 위치가 모두
/// 비워지면 `path == None`인 `output_missing`이 된다. 기록을 비우는 삭제는
/// 가짜 `TrashBin`만 쓰고 **Completed History**는 그대로 둔다.
#[tokio::test]
async fn opening_a_completed_job_whose_recorded_outputs_were_deleted_reports_output_missing_without_a_path(
) {
    let mut harness = DurableHarness::start().await;
    let root = harness.default_download_root.clone();
    let trash_dir = harness
        .data_root
        .parent()
        .expect("data root parent")
        .join("fake-trash");
    let fake_trash = FakeTrash::moving_into(trash_dir);
    harness.use_trash(fake_trash.clone());
    harness.open().await;
    use_settings(harness.engine(), &root, "{id}", OutputMode::Folder).await;

    let article_id = 9_950_131u64;
    publish_slides(&harness.site, article_id, &[VALID_WEBP, VALID_PNG]);
    let submitted =
        submit_one_article(harness.engine(), &article_url(&harness.site, article_id)).await;
    let completed = wait_for_terminal(harness.engine(), &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "completed job error: {:?}",
        completed.error
    );
    let folder = completed
        .output_folder
        .clone()
        .expect("folder mode must record output_folder");
    wait_for_condition("완료 작업 staging 정리", || {
        !root.join(".hentaipaw-staging").exists()
    })
    .await;
    let before_history = harness
        .engine()
        .completed_history()
        .await
        .expect("read Completed History before delete");

    let deleted = harness
        .engine()
        .delete_job_files(&completed.id)
        .await
        .expect("delete the completed folder through the injected fake TrashBin");
    assert_eq!(
        fake_trash.calls(),
        vec![folder.clone()],
        "delete_job_files must use the injected fake TrashBin and never the real Recycle Bin"
    );
    let listed = job_by_id(&deleted, &completed.id);
    assert_eq!(
        listed.status,
        JobStatus::Completed,
        "the job must stay in the list as completed"
    );
    assert_eq!(listed.output_folder, None);
    assert_eq!(listed.output_archive, None);
    assert!(
        !folder.exists(),
        "the folder must move to the fake trash, not remain in place"
    );
    assert_eq!(
        harness
            .engine()
            .completed_history()
            .await
            .expect("read Completed History after delete"),
        before_history,
        "deleting output files must keep Completed History unchanged"
    );

    let before_open = observe(
        harness.engine(),
        "before opening a completed job with cleared outputs",
    )
    .await;
    let opener = FakeOpener::succeeding();
    let error = harness
        .engine()
        .open_job_output(&completed.id, opener.clone())
        .await
        .expect_err("a completed job with both output records cleared has nothing to open");
    assert_output_missing(error, None, "completed job with cleared output records");
    assert!(
        opener.calls().is_empty(),
        "opener must not be called when no output location is recorded"
    );
    assert_observed_unchanged(
        harness.engine(),
        &before_open,
        "after opening a completed job with cleared output records",
    )
    .await;
    assert!(
        harness
            .engine()
            .snapshot()
            .jobs
            .iter()
            .any(|job| job.id == completed.id),
        "the completed job must remain in the list"
    );
    harness.close().await;
}

/// `open`이 불릴 때 신호를 보내고 테스트가 release를 보낼 때까지 blocking pool
/// 스레드를 붙잡는 [`OutputOpener`] 대역.
struct BlockingOpener {
    calls: Mutex<Vec<PathBuf>>,
    entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    release: Mutex<Option<mpsc::Receiver<()>>>,
}

impl BlockingOpener {
    fn new(entered: tokio::sync::oneshot::Sender<()>, release: mpsc::Receiver<()>) -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            entered: Mutex::new(Some(entered)),
            release: Mutex::new(Some(release)),
        })
    }

    fn calls(&self) -> Vec<PathBuf> {
        self.calls
            .lock()
            .expect("blocking opener calls lock")
            .clone()
    }
}

impl OutputOpener for BlockingOpener {
    fn open(&self, path: &Path) -> io::Result<()> {
        self.calls
            .lock()
            .expect("blocking opener calls lock")
            .push(path.to_path_buf());
        if let Some(entered) = self
            .entered
            .lock()
            .expect("blocking opener entered lock")
            .take()
        {
            let _ = entered.send(());
        }
        // 테스트가 release를 보낼 때까지 이 blocking pool 스레드를 붙잡는다.
        let release = self
            .release
            .lock()
            .expect("blocking opener release lock")
            .take();
        if let Some(release) = release {
            let _ = release.recv();
        }
        Ok(())
    }
}

/// 시험이 중간에 실패해도 blocking opener를 반드시 깨워 Tokio 런타임 종료가
/// 매달리지 않게 한다.
struct ReleaseOnDrop(Option<mpsc::Sender<()>>);

impl ReleaseOnDrop {
    fn release(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.release();
    }
}

/// opener가 blocking pool 스레드를 붙잡고 있는 동안에도 스냅샷(목록 관찰)과
/// **Completed History** 읽기, `submit_text` 명령이 반환하며, `shutdown()`은
/// blocking 파일 작업이 끝날 때까지 기다린다.
///
/// 실제 느린 저장 위치의 `metadata` 지연 자체는 로컬 임시 폴더로 재현하지
/// 못한다. 이 시험은 opener가 blocking pool에서 실행된다는 것과 경로 확인과
/// 여는 동작이 같은 blocking 작업 안에서 실행된다는 구현 사실을 전제로,
/// blocking 작업이 UI/명령 경로와 분리되어 있고 종료가 그 작업을 기다리는지를
/// 확인한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_blocked_opener_does_not_block_snapshot_or_commands_and_shutdown_waits_for_it() {
    let harness = EngineHarness::start().await;
    let article_id = 9_950_301u64;
    let completed = complete_job(&harness, article_id, OutputMode::Folder).await;
    let folder = completed
        .output_folder
        .clone()
        .expect("folder mode must record output_folder");

    // opener가 붙잡고 있는 동안에도 명령이 동작하는지 확인할 두 번째 Article.
    let second_article = 9_950_302u64;
    publish_slides(&harness.site, second_article, &[VALID_PNG]);

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let mut release_guard = ReleaseOnDrop(Some(release_tx));
    let opener = BlockingOpener::new(entered_tx, release_rx);
    let before = observe(&harness.engine, "before blocked open").await;

    let open_engine = harness.engine.clone();
    let open_job_id = completed.id.clone();
    let open_opener = opener.clone();
    let mut open_task =
        tokio::spawn(async move { open_engine.open_job_output(&open_job_id, open_opener).await });

    tokio::time::timeout(Duration::from_secs(5), entered_rx)
        .await
        .expect("timed out waiting for the blocked opener to be entered")
        .expect("blocked opener entry signal was dropped");
    assert!(
        !open_task.is_finished(),
        "open_job_output must still be blocked inside the opener"
    );
    assert_eq!(
        opener.calls(),
        vec![folder.clone()],
        "the opener must have received the recorded folder before blocking"
    );

    // 스냅샷(목록 관찰)은 opener가 붙잡고 있는 동안에도 즉시 반환해야 한다.
    let snapshot_engine = harness.engine.clone();
    let snapshot = tokio::time::timeout(
        Duration::from_secs(10),
        tokio::task::spawn_blocking(move || snapshot_engine.snapshot()),
    )
    .await
    .unwrap_or_else(|_| panic!("snapshot did not return while the opener held the file operation"))
    .unwrap_or_else(|error| panic!("snapshot observation task failed: {error}"));
    assert_eq!(
        snapshot, before.0,
        "snapshot must stay unchanged while the opener is blocked"
    );
    assert!(
        !open_task.is_finished(),
        "open_job_output must still be blocked when the snapshot returns"
    );

    // 명령(`submit_text`)도 opener와 무관하게 반환해야 한다.
    let second_url = article_url(&harness.site, second_article);
    let submitted = tokio::time::timeout(
        Duration::from_secs(10),
        harness.engine.submit_text(&second_url),
    )
    .await
    .unwrap_or_else(|_| panic!("submit_text was blocked while the opener held the file operation"))
    .unwrap_or_else(|error| panic!("submit_text failed while the opener was blocked: {error:?}"));
    assert_eq!(
        submitted.added.len(),
        1,
        "submit_text must add the second Article while the opener is blocked"
    );
    let second_job_id = submitted.added[0].job_id.clone();
    let second_done = tokio::time::timeout(
        Duration::from_secs(10),
        wait_for_terminal(&harness.engine, &second_job_id),
    )
    .await
    .unwrap_or_else(|_| {
        panic!("the second Download Job must finish while the first job's opener is blocked")
    });
    assert_eq!(
        second_done.status,
        JobStatus::Completed,
        "second job error: {:?}",
        second_done.error
    );

    // 두 번째 작업이 추가·완료되어도 열려 있는 첫 작업과 그 완료 기록은 그대로다.
    let snapshot_after_second = harness.engine.snapshot();
    assert_eq!(
        job_by_id(&snapshot_after_second, &completed.id),
        job_by_id(&before.0, &completed.id),
        "a concurrent submission must not change the opened job's state or recorded output"
    );
    let history_while_blocked =
        tokio::time::timeout(Duration::from_secs(10), harness.engine.completed_history())
            .await
            .unwrap_or_else(|_| {
                panic!("completed_history was blocked while the opener held the file operation")
            })
            .expect("read Completed History while the opener is blocked");
    let history_before_first = before
        .1
        .iter()
        .find(|record| record.article_id == article_id)
        .expect("first job history record before open");
    let history_after_first = history_while_blocked
        .iter()
        .find(|record| record.article_id == article_id)
        .expect("first job history record while the opener is blocked");
    assert_eq!(
        history_after_first, history_before_first,
        "the opened job's Completed History record must stay unchanged"
    );

    // 종료는 blocking 파일 작업이 끝날 때까지 기다려야 한다.
    let shutdown_engine = harness.engine.clone();
    let mut shutdown_task = tokio::spawn(async move {
        shutdown_engine.shutdown().await;
    });
    tokio::time::timeout(Duration::from_millis(200), &mut shutdown_task)
        .await
        .expect_err("shutdown returned before the blocked file operation finished");
    assert!(
        !shutdown_task.is_finished(),
        "shutdown must still be waiting while the opener is blocked"
    );

    // ReleaseOnDrop 덕분에 중간에 실패해도 opener는 반드시 풀린다.
    release_guard.release();
    let open_result = tokio::time::timeout(Duration::from_secs(5), &mut open_task)
        .await
        .unwrap_or_else(|_| {
            panic!("open_job_output did not return after the blocked opener was released")
        })
        .unwrap_or_else(|error| panic!("open_job_output task failed: {error}"));
    open_result.unwrap_or_else(|error| panic!("open_job_output failed after release: {error:?}"));
    tokio::time::timeout(Duration::from_secs(5), &mut shutdown_task)
        .await
        .unwrap_or_else(|_| {
            panic!("shutdown did not finish after the blocked file operation was released")
        })
        .unwrap_or_else(|error| panic!("shutdown task failed: {error}"));

    assert_eq!(
        opener.calls(),
        vec![folder.clone()],
        "opener must receive exactly the recorded folder once"
    );
    let final_snapshot = harness.engine.snapshot();
    assert_eq!(
        job_by_id(&final_snapshot, &completed.id),
        job_by_id(&before.0, &completed.id),
        "shutdown after a successful open must not change the opened job"
    );
    assert!(
        folder.is_dir(),
        "opening must leave the recorded folder in place"
    );
}

/// 화면은 작업만 지정하고 엔진은 그 작업에 기록된 경로만 연다. 현재 Settings가
/// 다른 저장 위치를 가리키고 그 자리에 폴더가 있어도, 기록된 결과물을 다른
/// 곳으로 옮겨 두어도 기록된 경로가 아니면 열지 않는다.
#[tokio::test]
async fn opening_uses_only_the_jobs_recorded_path_not_current_settings_or_moved_files() {
    let harness = EngineHarness::start().await;
    let root = harness.download_root();
    let article_id = 9_950_401u64;
    let completed = complete_job(&harness, article_id, OutputMode::Folder).await;
    let recorded = completed
        .output_folder
        .clone()
        .expect("folder mode must record output_folder");
    assert_eq!(recorded, root.join(article_id.to_string()));
    let history = harness
        .engine
        .completed_history()
        .await
        .expect("read Completed History before forensic open");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].output_folder.as_deref(),
        Some(recorded.as_path())
    );
    assert_eq!(history[0].output_archive, None);

    // 현재 Settings를 다른 저장 위치로 바꾸고, 그 위치에서 `{id}` 템플릿이 이
    // Article에 대해 가리키는 자리에 함정 폴더를 만든다.
    let other_root = root
        .parent()
        .expect("download root parent")
        .join("other-downloads");
    use_settings(&harness.engine, &other_root, "{id}", OutputMode::Folder).await;
    assert_eq!(harness.engine.settings().download_root, other_root);
    let decoy = other_root.join(article_id.to_string());
    assert_ne!(
        decoy, recorded,
        "the current Settings path must differ from the recorded path"
    );
    fs::create_dir_all(&decoy).expect("create decoy folder at the current Settings path");
    fs::write(decoy.join("decoy.txt"), b"decoy").expect("write decoy sentinel");

    let before = observe(&harness.engine, "before forensic settings open").await;
    let opener = FakeOpener::succeeding();
    harness
        .engine
        .open_job_output(&completed.id, opener.clone())
        .await
        .unwrap_or_else(|error| panic!("open_job_output must open the recorded folder: {error:?}"));
    assert_eq!(
        opener.calls(),
        vec![recorded.clone()],
        "opener must receive the job's recorded folder, not the current Settings path"
    );
    assert_observed_unchanged(&harness.engine, &before, "after forensic settings open").await;
    assert_eq!(
        fs::read(decoy.join("decoy.txt")).expect("read decoy sentinel"),
        b"decoy",
        "the decoy folder at the current Settings path must not be touched"
    );

    // 기록된 결과물을 다른 곳으로 옮겨 두면 그 자리에 없으므로, 다른 곳에
    // 폴더가 남아 있어도 찾아서 열지 않는다.
    let moved = root.join("moved-recorded-folder");
    fs::rename(&recorded, &moved).expect("move the recorded folder aside");
    assert!(moved.join("001.webp").is_file());
    let before_moved = observe(&harness.engine, "before moved-output open").await;
    let opener_after_move = FakeOpener::succeeding();
    let error = harness
        .engine
        .open_job_output(&completed.id, opener_after_move.clone())
        .await
        .expect_err("a moved output must not be found at another location");
    assert_output_missing(error, Some(&recorded), "recorded folder moved aside");
    assert!(
        opener_after_move.calls().is_empty(),
        "the engine must not search the moved folder or the decoy folder"
    );
    assert_observed_unchanged(&harness.engine, &before_moved, "after moved-output open").await;
    harness.engine.shutdown().await;
}
