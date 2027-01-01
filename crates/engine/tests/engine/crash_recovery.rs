//! 실제 자식 프로세스에서 엔진을 돌리고 부모가 강제 종료한 뒤 다시 여는 시험.
//!
//! 제품 코드에는 시험 지점을 넣지 않는다. 종료 지점은 부모의 로컬 시험 서버
//! gate, SQLite writer lock, staging 파일 핸들로만 만든다.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use rusqlite::{Connection, OpenFlags};
use url::Url;

use crate::support::{
    article_url, assert_archive_contents, assert_folder_contents, large_webp, list_dir_sorted,
    naming_archive_path, open_handle_blocking_rename, open_test_engine, publish_article,
    publish_slides, read_archive, request_count, slide_facts, staging_folder, stored_paths,
    submit_one_article, try_staging_folder, viewer_path, wait_for_condition, wait_for_terminal,
    TestClearanceProvider, TestResponse, TestSite, LARGE_SLIDE_BYTES, VALID_JPEG, VALID_PNG,
    VALID_WEBP,
};
use hentaipaw_engine::{
    DownloaderEngine, EngineConfig, JobStatus, OutputMode, ReqwestSiteTransport, Settings,
    SiteOrigin,
};

const CHILD_TEST_NAME: &str = "crash_recovery::crash_child_engine";
const CHILD_CASE: &str = "HENTAIPAW_CRASH_TEST_CASE";
const CHILD_SITE_BASE: &str = "HENTAIPAW_CRASH_TEST_SITE_BASE";
const CHILD_DATA_ROOT: &str = "HENTAIPAW_CRASH_TEST_DATA_ROOT";
const CHILD_DOWNLOAD_ROOT: &str = "HENTAIPAW_CRASH_TEST_DOWNLOAD_ROOT";
const CHILD_ARTICLE_ID: &str = "HENTAIPAW_CRASH_TEST_ARTICLE_ID";
const CHILD_READY_FILE: &str = "HENTAIPAW_CRASH_TEST_READY_FILE";
const CHILD_OUTPUT_TEMPLATE: &str = "HENTAIPAW_CRASH_TEST_OUTPUT_TEMPLATE";
const CHILD_OUTPUT_MODE: &str = "HENTAIPAW_CRASH_TEST_OUTPUT_MODE";
const CHILD_EXTRA_ARTICLE_ID: &str = "HENTAIPAW_CRASH_TEST_EXTRA_ARTICLE_ID";

/// 자식 쪽 작업. 표식 환경 변수가 없으면 아무것도 하지 않아 일반 시험 실행에서는
/// 통과하는 빈 시험 하나가 된다.
#[test]
fn crash_child_engine() {
    let Ok(case) = std::env::var(CHILD_CASE) else {
        return;
    };
    let runtime = if case == "resume" {
        // current_thread 런타임이면 `open`이 예약한 복구 scheduler는 호출자가
        // await로 양보하기 전까지 poll되지 않는다. 부모가 DB writer lock을 먼저
        // 잡을 수 있게 하는 장치다.
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("build crash resume runtime")
    } else {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build crash download runtime")
    };
    runtime.block_on(async move {
        run_crash_child(&case).await;
    });
}

async fn run_crash_child(case: &str) {
    let site_base =
        Url::parse(&std::env::var(CHILD_SITE_BASE).expect("child site base environment variable"))
            .expect("valid child site base URL");
    let data_root = PathBuf::from(
        std::env::var(CHILD_DATA_ROOT).expect("child data root environment variable"),
    );
    let download_root = PathBuf::from(
        std::env::var(CHILD_DOWNLOAD_ROOT).expect("child download root environment variable"),
    );
    let article_id: u64 = std::env::var(CHILD_ARTICLE_ID)
        .expect("child article id environment variable")
        .parse()
        .expect("numeric child article id");
    let origin = SiteOrigin::from_url(&site_base).expect("valid child site origin");
    let transport = ReqwestSiteTransport::new(origin).expect("build child transport");
    let config =
        EngineConfig::new(site_base.clone(), &download_root).expect("valid child engine config");
    if case == "recover" {
        println!("CHILD_STARTED");
        let _ = std::io::stdout().flush();
    }
    let engine = open_test_engine(
        config,
        &data_root,
        Arc::new(transport),
        TestClearanceProvider::new(),
    )
    .await
    .expect("open child engine");
    println!("CHILD_OPENED");
    let _ = std::io::stdout().flush();

    match case {
        "download" => {
            let output_template =
                std::env::var(CHILD_OUTPUT_TEMPLATE).unwrap_or_else(|_| "{id}".to_string());
            let output_mode = match std::env::var(CHILD_OUTPUT_MODE).ok().as_deref() {
                Some("cbz") => OutputMode::Cbz,
                Some("folderAndCbz") => OutputMode::FolderAndCbz,
                _ => OutputMode::Folder,
            };
            engine
                .update_settings(hentaipaw_engine::Settings {
                    download_root: download_root.clone(),
                    metadata_sidecars: true,
                    output_template,
                    output_mode,
                    max_concurrent_jobs: 2,
                    // 중간 Slide에서 강제 종료하고 검증된 앞 Slide만 남기는 시험이라
                    // 한 번에 한 Slide만 받는다.
                    max_concurrent_slides_per_job: 1,
                    max_concurrent_requests: 8,
                    listing_batch_pages: 10,
                    proxy: Default::default(),
                })
                .await
                .expect("save child output template");
            let article_url = format!(
                "{}/articles/{article_id}",
                site_base.as_str().trim_end_matches('/')
            );
            let submitted = submit_one_article(&engine, &article_url).await;
            // 추가 Article은 첫 작업이 끝나기 전에 대기열에 넣어 둔다. 첫 작업이
            // 완료 기록을 커밋한 직후에도 이 프로세스가 살아 있게 해, 부모가
            // 그 시점에 강제 종료할 수 있다.
            let extra = match std::env::var(CHILD_EXTRA_ARTICLE_ID) {
                Ok(extra_id) => {
                    let extra_id: u64 = extra_id.parse().expect("numeric child extra article id");
                    let extra_url = format!(
                        "{}/articles/{extra_id}",
                        site_base.as_str().trim_end_matches('/')
                    );
                    Some(submit_one_article(&engine, &extra_url).await)
                }
                Err(_) => None,
            };
            let job = wait_for_terminal(&engine, &submitted.id).await;
            assert_eq!(
                job.status,
                JobStatus::Completed,
                "child Download Job failed: {:?}",
                job.error
            );
            println!("CHILD_COMPLETED");
            let _ = std::io::stdout().flush();
            if let Some(extra) = extra {
                let extra_done = wait_for_terminal(&engine, &extra.id).await;
                assert_eq!(
                    extra_done.status,
                    JobStatus::Completed,
                    "child extra Download Job failed: {:?}",
                    extra_done.error
                );
            }
            engine.shutdown().await;
        }
        "resume" => {
            let ready = PathBuf::from(
                std::env::var(CHILD_READY_FILE).expect("child ready file environment variable"),
            );
            // await하지 않고 blocking sleep으로 기다리므로 아직 scheduler에게
            // 런타임을 양보하지 않는다.
            while !ready.exists() {
                std::thread::sleep(Duration::from_millis(2));
            }
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        "redownload" => {
            let forced = engine
                .force_redownload(&[article_id])
                .await
                .expect("child force redownload");
            assert_eq!(
                forced.added.len(),
                1,
                "child force redownload must add one replacement job"
            );
            let job = wait_for_terminal(&engine, &forced.added[0].job_id).await;
            assert_eq!(
                job.status,
                JobStatus::Completed,
                "child replacement Download Job failed: {:?}",
                job.error
            );
            assert!(job.is_replacement);
            println!("CHILD_COMPLETED");
            let _ = std::io::stdout().flush();
            // 부모가 완료 기록 직후·백업 삭제 중 상태를 관찰해 강제 종료한다.
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        "recover" => {
            tokio::time::sleep(Duration::from_secs(60)).await;
        }
        other => panic!("unknown crash child case: {other}"),
    }
}

struct ChildProcess {
    child: Option<Child>,
    stdout: Arc<Mutex<Vec<String>>>,
    stderr: Arc<Mutex<Vec<String>>>,
    stdout_reader: Option<JoinHandle<()>>,
    stderr_reader: Option<JoinHandle<()>>,
    exited: Option<ExitStatus>,
}

struct ChildLaunch<'a> {
    case: &'a str,
    article_id: u64,
    ready_file: Option<&'a Path>,
    output_template: Option<&'a str>,
    output_mode: Option<OutputMode>,
    extra_article_id: Option<u64>,
}

impl ChildProcess {
    fn spawn(
        site: &TestSite,
        data_root: &Path,
        download_root: &Path,
        launch: ChildLaunch<'_>,
    ) -> Self {
        let ChildLaunch {
            case,
            article_id,
            ready_file,
            output_template,
            output_mode,
            extra_article_id,
        } = launch;
        let mut command = Command::new(std::env::current_exe().expect("current test executable"));
        command.args([
            "--exact",
            CHILD_TEST_NAME,
            "--nocapture",
            "--test-threads=1",
            "--color",
            "never",
        ]);
        command.env(CHILD_CASE, case);
        command.env(CHILD_SITE_BASE, site.base_url().to_string());
        command.env(CHILD_DATA_ROOT, data_root);
        command.env(CHILD_DOWNLOAD_ROOT, download_root);
        command.env(CHILD_ARTICLE_ID, article_id.to_string());
        if let Some(ready_file) = ready_file {
            command.env(CHILD_READY_FILE, ready_file);
        }
        if let Some(output_template) = output_template {
            command.env(CHILD_OUTPUT_TEMPLATE, output_template);
        }
        if let Some(output_mode) = output_mode {
            command.env(
                CHILD_OUTPUT_MODE,
                match output_mode {
                    OutputMode::Folder => "folder",
                    OutputMode::Cbz => "cbz",
                    OutputMode::FolderAndCbz => "folderAndCbz",
                },
            );
        }
        if let Some(extra_article_id) = extra_article_id {
            command.env(CHILD_EXTRA_ARTICLE_ID, extra_article_id.to_string());
        }
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .unwrap_or_else(|error| panic!("could not spawn crash child {case}: {error}"));
        let stdout = Arc::new(Mutex::new(Vec::new()));
        let stderr = Arc::new(Mutex::new(Vec::new()));
        let stdout_pipe = child.stdout.take().expect("child stdout pipe");
        let stderr_pipe = child.stderr.take().expect("child stderr pipe");
        let stdout_sink = Arc::clone(&stdout);
        let stdout_reader = std::thread::spawn(move || {
            for line in BufReader::new(stdout_pipe).lines().map_while(Result::ok) {
                stdout_sink.lock().expect("stdout sink").push(line);
            }
        });
        let stderr_sink = Arc::clone(&stderr);
        let stderr_reader = std::thread::spawn(move || {
            for line in BufReader::new(stderr_pipe).lines().map_while(Result::ok) {
                stderr_sink.lock().expect("stderr sink").push(line);
            }
        });
        Self {
            child: Some(child),
            stdout,
            stderr,
            stdout_reader: Some(stdout_reader),
            stderr_reader: Some(stderr_reader),
            exited: None,
        }
    }

    async fn wait_for_stdout(&self, needle: &str) {
        wait_for_condition(&format!("child stdout {needle}"), || {
            self.stdout
                .lock()
                .expect("stdout sink")
                .iter()
                .any(|line| line.contains(needle))
        })
        .await;
    }

    fn stdout_text(&self) -> String {
        self.stdout.lock().expect("stdout sink").join("\n")
    }

    fn stderr_text(&self) -> String {
        self.stderr.lock().expect("stderr sink").join("\n")
    }

    fn try_status(&mut self) -> Option<ExitStatus> {
        if self.exited.is_some() {
            return self.exited;
        }
        let status = self
            .child
            .as_mut()
            .expect("child handle")
            .try_wait()
            .expect("check child status");
        if status.is_some() {
            self.exited = status;
        }
        status
    }

    fn join_readers(&mut self) {
        if let Some(reader) = self.stdout_reader.take() {
            let _ = reader.join();
        }
        if let Some(reader) = self.stderr_reader.take() {
            let _ = reader.join();
        }
    }

    fn exited_status(&mut self) -> Option<ExitStatus> {
        let status = self.try_status();
        if status.is_some() {
            self.join_readers();
        }
        status
    }

    /// 실행 중이면 강제 종료하고 `true`를 돌려준다. 이미 끝났으면 `false`다.
    async fn kill_and_wait(&mut self) -> bool {
        if self.try_status().is_some() {
            self.join_readers();
            return false;
        }
        let child = self.child.as_mut().expect("child handle");
        let _ = child.kill();
        let status = child.wait().expect("wait for killed crash child");
        self.exited = Some(status);
        self.join_readers();
        true
    }
}

impl Drop for ChildProcess {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            if child.try_wait().ok().flatten().is_none() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        self.join_readers();
    }
}

struct CrashCase {
    temp: tempfile::TempDir,
    data_root: PathBuf,
    download_root: PathBuf,
}

impl CrashCase {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("create crash test temp root");
        let data_root = temp.path().join("data");
        let download_root = temp.path().join("downloads");
        std::fs::create_dir_all(&download_root).expect("create crash download root");
        Self {
            temp,
            data_root,
            download_root,
        }
    }

    fn database_path(&self) -> PathBuf {
        hentaipaw_engine::database_path(&self.data_root)
    }
}

async fn open_parent_engine(
    site: &TestSite,
    data_root: &Path,
    download_root: &Path,
) -> DownloaderEngine {
    let transport = Arc::new(
        ReqwestSiteTransport::new(
            SiteOrigin::from_url(site.base_url()).expect("TestSite URL is an http origin"),
        )
        .expect("build parent reqwest transport"),
    );
    let config = EngineConfig::new(site.base_url().clone(), download_root)
        .expect("valid parent engine config");
    open_test_engine(
        config,
        data_root.to_path_buf(),
        transport,
        TestClearanceProvider::new(),
    )
    .await
    .expect("open parent engine")
}

fn article_path(article_id: u64) -> String {
    format!("/articles/{article_id}")
}

const CUSTOM_TEMPLATE: &str = "{artist}/{title} ({id})";

fn custom_final_folder(case: &CrashCase, article_id: u64) -> PathBuf {
    case.download_root
        .join("sample artist")
        .join(format!("Sample Article {article_id} ({article_id})"))
}

fn assert_complete_folder(folder: &Path, slide_count: u32) {
    let slides = vec![VALID_WEBP; slide_count as usize];
    assert_folder_contents(folder, &slides);
}

fn stored_status(database_path: &Path) -> Option<String> {
    job_status(database_path, "job-1")
}

fn job_status(database_path: &Path, job_id: &str) -> Option<String> {
    let connection = Connection::open_with_flags(
        database_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    connection
        .query_row("SELECT status FROM jobs WHERE id = ?1", [job_id], |row| {
            row.get::<_, String>(0)
        })
        .ok()
}

fn history_count(database_path: &Path) -> Option<i64> {
    let connection = Connection::open_with_flags(
        database_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    connection
        .query_row("SELECT COUNT(*) FROM completed_history", [], |row| {
            row.get(0)
        })
        .ok()
}

/// 세 모드 중 해당 모드가 약속한 결과물만 정확히 한 벌 있는지 확인한다.
/// **Metadata Sidecar**는 켜 둔 자식 설정을 기준으로 포함한다.
fn assert_published_deliverables(
    case: &CrashCase,
    article_id: u64,
    mode: OutputMode,
    slides: &[&[u8]],
) {
    let base = case.download_root.join(article_id.to_string());
    let archive = naming_archive_path(&base);
    let mut expected_root = vec!["keep.txt".to_string()];
    match mode {
        OutputMode::Folder => {
            assert!(!archive.exists(), "folder mode must not create a .cbz");
            assert_folder_contents(&base, slides);
            expected_root.push(article_id.to_string());
        }
        OutputMode::Cbz => {
            assert!(!base.exists(), "cbz mode must not create a folder");
            assert!(
                archive.is_file(),
                "cbz mode must create {}",
                archive.display()
            );
            assert_archive_contents(&archive, slides);
            expected_root.push(format!("{article_id}.cbz"));
        }
        OutputMode::FolderAndCbz => {
            assert_folder_contents(&base, slides);
            assert_archive_contents(&archive, slides);
            let entries = read_archive(&archive);
            for (name, bytes) in &entries {
                assert_eq!(
                    std::fs::read(base.join(name)).expect("read folder counterpart"),
                    *bytes,
                    "{name} must be byte-identical in the folder and the .cbz"
                );
            }
            expected_root.push(article_id.to_string());
            expected_root.push(format!("{article_id}.cbz"));
        }
    }
    expected_root.sort();
    assert_eq!(
        list_dir_sorted(&case.download_root),
        expected_root,
        "the root must contain exactly one set of deliverables for {mode:?}"
    );
}

fn verified_count(database_path: &Path) -> Option<u32> {
    let connection = Connection::open_with_flags(
        database_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    connection
        .query_row(
            "SELECT COUNT(*) FROM job_slides
             WHERE byte_count IS NOT NULL AND crc32 IS NOT NULL",
            [],
            |row| row.get::<_, i64>(0),
        )
        .ok()
        .map(|count| count as u32)
}

async fn spawn_download_child(case: &CrashCase, site: &TestSite, article_id: u64) -> ChildProcess {
    spawn_download_child_with_template(case, site, article_id, None).await
}

async fn spawn_download_child_with_template(
    case: &CrashCase,
    site: &TestSite,
    article_id: u64,
    output_template: Option<&str>,
) -> ChildProcess {
    spawn_download_child_with_options(case, site, article_id, output_template, OutputMode::Folder)
        .await
}

async fn spawn_download_child_with_mode(
    case: &CrashCase,
    site: &TestSite,
    article_id: u64,
    output_mode: OutputMode,
) -> ChildProcess {
    spawn_download_child_with_options(case, site, article_id, None, output_mode).await
}

async fn spawn_download_child_with_extra(
    case: &CrashCase,
    site: &TestSite,
    article_id: u64,
    extra_article_id: u64,
    output_mode: OutputMode,
) -> ChildProcess {
    let child = ChildProcess::spawn(
        site,
        &case.data_root,
        &case.download_root,
        ChildLaunch {
            case: "download",
            article_id,
            ready_file: None,
            output_template: None,
            output_mode: Some(output_mode),
            extra_article_id: Some(extra_article_id),
        },
    );
    child.wait_for_stdout("CHILD_OPENED").await;
    child
}

async fn spawn_download_child_with_options(
    case: &CrashCase,
    site: &TestSite,
    article_id: u64,
    output_template: Option<&str>,
    output_mode: OutputMode,
) -> ChildProcess {
    let child = ChildProcess::spawn(
        site,
        &case.data_root,
        &case.download_root,
        ChildLaunch {
            case: "download",
            article_id,
            ready_file: None,
            output_template,
            output_mode: Some(output_mode),
            extra_article_id: None,
        },
    );
    child.wait_for_stdout("CHILD_OPENED").await;
    child
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_while_the_nth_slide_is_being_fetched_recovers_from_verified_slides() {
    let case = CrashCase::new();
    std::fs::write(case.download_root.join("keep.txt"), b"unrelated file")
        .expect("write unrelated file");
    let site = TestSite::start().await;
    let article_id = 9_700_201u64;
    let paths = publish_article(&site, article_id, 3);
    let gate = site.hold_response(&paths[1]);
    let mut child = spawn_download_child(&case, &site, article_id).await;
    wait_for_condition("Slide 2 요청과 Slide 1 검증", || {
        request_count(&site, &paths[1]) == 1 && verified_count(&case.database_path()) == Some(1)
    })
    .await;
    assert!(
        child.kill_and_wait().await,
        "Slide 2 응답을 붙잡은 자식은 강제 종료되어야 한다"
    );
    let stdout = child.stdout_text();
    assert!(
        !stdout.contains("CHILD_COMPLETED"),
        "종료 지점 전에 자식이 완료되면 안 된다: {stdout}"
    );
    gate.release();

    let database = case.database_path();
    let staging = staging_folder(&database, "job-1");
    let final_folder = case.download_root.join(article_id.to_string());
    assert!(
        !final_folder.exists(),
        "N번째 Slide를 받는 중에는 최종 폴더가 있으면 안 된다"
    );
    assert_eq!(list_dir_sorted(&staging), vec!["001.webp"]);
    let facts = slide_facts(&database, "job-1");
    assert_eq!(facts[0].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(facts[0].crc32, Some(0xe2b4_8d03));
    assert_eq!((facts[1].byte_count, facts[1].crc32), (None, None));
    assert_eq!((facts[2].byte_count, facts[2].crc32), (None, None));
    let requests_before = harness_request_snapshot(&site, &paths, article_id);

    let engine = open_parent_engine(&site, &case.data_root, &case.download_root).await;
    let completed = wait_for_terminal(&engine, "job-1").await;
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
    assert_complete_folder(&final_folder, 3);
    assert!(!staging.exists());
    assert_eq!(
        request_count(&site, &article_path(article_id)),
        requests_before[0],
        "저장된 Slide Sequence가 있으면 Article을 다시 요청하지 않는다"
    );
    assert_eq!(
        request_count(&site, &viewer_path(article_id)),
        requests_before[1] + 1,
        "받을 Slide가 남아 있으면 viewer 문서를 다시 읽어 Slide Sequence를 비교한다"
    );
    assert_eq!(
        request_count(&site, &paths[0]),
        requests_before[2],
        "검증된 Slide 1은 다시 요청하지 않는다"
    );
    assert_eq!(
        request_count(&site, &paths[1]),
        requests_before[3] + 1,
        "검증되지 않은 Slide 2만 다시 요청한다"
    );
    assert_eq!(request_count(&site, &paths[2]), 1);
    assert_eq!(
        std::fs::read(case.download_root.join("keep.txt")).expect("read unrelated file"),
        b"unrelated file"
    );
    engine.shutdown().await;
    drop(engine);
    drop(child);
}

/// 문서와 Slide 요청 수를 `[article, viewer, slide1, slide2, slide3]` 순으로 읽는다.
fn harness_request_snapshot(
    site: &TestSite,
    slide_paths: &[String],
    article_id: u64,
) -> Vec<usize> {
    let mut counts = vec![
        request_count(site, &article_path(article_id)),
        request_count(site, &viewer_path(article_id)),
    ];
    counts.extend(slide_paths.iter().map(|path| request_count(site, path)));
    counts
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_after_a_slide_rename_before_its_db_record_redownloads_only_that_slide() {
    let case = CrashCase::new();
    std::fs::write(case.download_root.join("keep.txt"), b"unrelated file")
        .expect("write unrelated file");
    let site = TestSite::start().await;
    let article_id = 9_700_202u64;
    let paths = publish_article(&site, article_id, 3);
    let gate = site.hold_response(&paths[1]);
    let mut child = spawn_download_child(&case, &site, article_id).await;
    wait_for_condition("Slide 1 검증 뒤 Slide 2 요청", || {
        request_count(&site, &paths[1]) == 1 && verified_count(&case.database_path()) == Some(1)
    })
    .await;
    let database = case.database_path();
    let staging = staging_folder(&database, "job-1");

    // rename이 끝나고 DB 기록 직전에 막히도록 writer lock을 쥔다.
    let blocker = Connection::open(&database).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    gate.release();
    wait_for_condition("Slide 2 rename 완료", || {
        staging.join("002.webp").is_file()
    })
    .await;
    let facts_before_kill = slide_facts(&database, "job-1");
    assert!(
        facts_before_kill[1].byte_count.is_none() && facts_before_kill[1].crc32.is_none(),
        "이름 바꾸기는 DB 기록보다 먼저 끝나야 한다"
    );
    assert_eq!(
        facts_before_kill[0].byte_count,
        Some(VALID_WEBP.len() as u64)
    );
    assert!(
        child.kill_and_wait().await,
        "DB 기록을 기다리는 자식은 강제 종료되어야 한다"
    );
    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);

    assert!(
        !case.download_root.join(article_id.to_string()).exists(),
        "최종 폴더는 아직 없어야 한다"
    );
    let facts = slide_facts(&database, "job-1");
    assert_eq!(facts[0].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(facts[1].byte_count, None);
    assert_eq!(facts[1].crc32, None);
    assert!(staging.join("001.webp").is_file());
    assert!(
        staging.join("002.webp").is_file(),
        "DB 기록 전에 이름이 바뀐 파일이 남아 있어야 한다"
    );
    let requests_before = harness_request_snapshot(&site, &paths, article_id);
    assert_eq!(requests_before, vec![1, 1, 1, 1, 0]);

    let engine = open_parent_engine(&site, &case.data_root, &case.download_root).await;
    let completed = wait_for_terminal(&engine, "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    let final_folder = case.download_root.join(article_id.to_string());
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(final_folder.as_path())
    );
    assert_complete_folder(&final_folder, 3);
    assert_eq!(
        request_count(&site, &paths[0]),
        1,
        "검증된 Slide 1은 다시 요청하지 않는다"
    );
    assert_eq!(
        request_count(&site, &paths[1]),
        2,
        "검증 기록이 없던 Slide 2만 다시 요청한다"
    );
    assert_eq!(request_count(&site, &paths[2]), 1);
    assert_eq!(request_count(&site, &article_path(article_id)), 1);
    assert_eq!(
        request_count(&site, &viewer_path(article_id)),
        2,
        "받을 Slide가 남아 있으면 viewer 문서를 다시 읽어 Slide Sequence를 비교한다"
    );
    assert_eq!(
        std::fs::read(case.download_root.join("keep.txt")).expect("read unrelated file"),
        b"unrelated file"
    );
    engine.shutdown().await;
    drop(engine);
    drop(child);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_after_final_path_record_while_the_move_is_blocked_republishes_without_network(
) {
    let case = CrashCase::new();
    std::fs::write(case.download_root.join("keep.txt"), b"unrelated file")
        .expect("write unrelated file");
    let site = TestSite::start().await;
    let article_id = 9_700_203u64;
    let paths = publish_article(&site, article_id, 2);
    let gate = site.hold_response(&paths[1]);
    let mut child =
        spawn_download_child_with_template(&case, &site, article_id, Some(CUSTOM_TEMPLATE)).await;
    wait_for_condition("Slide 1 검증 뒤 Slide 2 요청", || {
        request_count(&site, &paths[1]) == 1 && verified_count(&case.database_path()) == Some(1)
    })
    .await;
    let database = case.database_path();
    let staging = staging_folder(&database, "job-1");
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("최종 경로 기록", || {
        stored_paths(&database, "job-1").1.is_some()
    })
    .await;
    let recorded_final = stored_paths(&database, "job-1")
        .1
        .expect("recorded final path");
    assert_eq!(
        recorded_final,
        custom_final_folder(&case, article_id),
        "the new template's nested final path must be recorded before the move"
    );
    assert!(
        !recorded_final.exists(),
        "핸들이 이동을 막는 동안에는 최종 폴더가 생기면 안 된다"
    );
    assert!(
        child.kill_and_wait().await,
        "공유 위반 재시도 중인 자식은 강제 종료되어야 한다"
    );
    drop(handle);

    assert!(
        !recorded_final.exists(),
        "종료 뒤에도 최종 폴더는 아직 없어야 한다"
    );
    assert_eq!(
        list_dir_sorted(&staging),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    let facts = slide_facts(&database, "job-1");
    assert_eq!(facts[0].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(facts[0].crc32, Some(0xe2b4_8d03));
    assert_eq!(facts[1].byte_count, Some(VALID_WEBP.len() as u64));
    assert_eq!(facts[1].crc32, Some(0xe2b4_8d03));
    assert_eq!(
        stored_paths(&database, "job-1").1,
        Some(recorded_final.clone())
    );
    let requests_before = harness_request_snapshot(&site, &paths, article_id);

    let engine = open_parent_engine(&site, &case.data_root, &case.download_root).await;
    let completed = wait_for_terminal(&engine, "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(recorded_final.as_path())
    );
    assert_eq!(
        site.request_paths().len(),
        requests_before.iter().sum::<usize>(),
        "모든 Slide가 검증됐으면 문서도 Slide도 다시 요청하지 않는다"
    );
    assert_complete_folder(&recorded_final, 2);
    assert!(!staging.exists());
    assert_eq!(
        std::fs::read(case.download_root.join("keep.txt")).expect("read unrelated file"),
        b"unrelated file"
    );
    engine.shutdown().await;
    drop(engine);
    drop(child);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_after_folder_move_before_completion_record_completes_without_network() {
    let case = CrashCase::new();
    std::fs::write(case.download_root.join("keep.txt"), b"unrelated file")
        .expect("write unrelated file");
    let site = TestSite::start().await;
    let article_id = 9_700_204u64;
    let paths = publish_article(&site, article_id, 2);
    let database = case.database_path();

    // 먼저 [최종 경로 기록 뒤, 폴더 이동 전] 종료 상태를 만든다.
    let gate = site.hold_response(&paths[1]);
    let mut setup_child =
        spawn_download_child_with_template(&case, &site, article_id, Some(CUSTOM_TEMPLATE)).await;
    wait_for_condition("Slide 1 검증 뒤 Slide 2 요청", || {
        request_count(&site, &paths[1]) == 1 && verified_count(&database) == Some(1)
    })
    .await;
    let staging = staging_folder(&database, "job-1");
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("최종 경로 기록", || {
        stored_paths(&database, "job-1").1.is_some()
    })
    .await;
    let recorded_final = stored_paths(&database, "job-1")
        .1
        .expect("recorded final path");
    assert_eq!(
        recorded_final,
        custom_final_folder(&case, article_id),
        "the reclaimed custom-template folder must use the nested path"
    );
    assert!(setup_child.kill_and_wait().await);
    drop(handle);
    assert!(!recorded_final.exists());
    assert_eq!(
        list_dir_sorted(&staging),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"]
    );
    let requests_before = harness_request_snapshot(&site, &paths, article_id);

    // 이제 자식에서 복구를 시작하되, current_thread 런타임이 양보하기 전에
    // 부모가 SQLite writer lock을 쥐어 완료 기록만 막는다.
    let ready = case.temp.path().join("child-ready");
    let mut resume_child = ChildProcess::spawn(
        &site,
        &case.data_root,
        &case.download_root,
        ChildLaunch {
            case: "resume",
            article_id,
            ready_file: Some(&ready),
            output_template: None,
            output_mode: None,
            extra_article_id: None,
        },
    );
    resume_child.wait_for_stdout("CHILD_OPENED").await;
    let blocker = Connection::open(&database).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock before the child yields");
    std::fs::write(&ready, b"go").expect("release the child runtime");
    // claim은 busy timeout 뒤 메모리로 넘어가고 worker는 검증·이동을 마친다.
    // 그 뒤 완료 기록만 DB 잠금에 막히므로 최종 폴더가 보이면 아직 미완료다.
    wait_for_condition("자식 복구의 최종 폴더 공개", || {
        recorded_final.join("001.webp").is_file() && recorded_final.join("002.webp").is_file()
    })
    .await;
    assert!(
        resume_child.kill_and_wait().await,
        "완료 기록을 기다리는 복구 자식은 강제 종료되어야 한다"
    );
    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);
    assert_complete_folder(&recorded_final, 2);
    assert_eq!(
        stored_paths(&database, "job-1").1,
        Some(recorded_final.clone())
    );
    assert!(!staging.exists());
    assert_eq!(
        harness_request_snapshot(&site, &paths, article_id),
        requests_before,
        "복구 자식은 문서나 Slide를 요청하지 않는다"
    );

    let engine = open_parent_engine(&site, &case.data_root, &case.download_root).await;
    let completed = wait_for_terminal(&engine, "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(
        completed.output_folder.as_deref(),
        Some(recorded_final.as_path())
    );
    assert_eq!(
        harness_request_snapshot(&site, &paths, article_id),
        requests_before,
        "폴더 이동 뒤에는 네트워크 요청 없이 완료 기록만 한다"
    );
    assert_complete_folder(&recorded_final, 2);
    let history = engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(
        history[0].output_folder.as_deref(),
        Some(recorded_final.as_path())
    );
    assert_eq!(
        std::fs::read(case.download_root.join("keep.txt")).expect("read unrelated file"),
        b"unrelated file"
    );
    engine.shutdown().await;
    drop(engine);
    drop(resume_child);
    drop(setup_child);
}

#[derive(Clone, Copy)]
enum KillPlan {
    Hold(usize),
    AfterRelease(u64),
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repeated_force_termination_at_varied_times_converges_and_keeps_verified_slides() {
    let site = TestSite::start().await;
    let plans = [
        KillPlan::Hold(1),
        KillPlan::Hold(2),
        KillPlan::Hold(3),
        KillPlan::Hold(4),
        KillPlan::AfterRelease(0),
        KillPlan::AfterRelease(10),
        KillPlan::AfterRelease(30),
        KillPlan::AfterRelease(60),
    ];
    for (round, plan) in plans.into_iter().enumerate() {
        let case = CrashCase::new();
        let sentinel = case.download_root.join("keep.txt");
        let sentinel_bytes = format!("unrelated sentinel round {round}");
        std::fs::write(&sentinel, sentinel_bytes.as_bytes()).expect("write sentinel");
        let article_id = 9_700_300u64 + round as u64;
        let slide_count = 4u32;
        let paths = publish_article(&site, article_id, slide_count);
        let database = case.database_path();
        let gate = match plan {
            KillPlan::Hold(slide_number) => site.hold_response(&paths[slide_number - 1]),
            KillPlan::AfterRelease(_) => site.hold_response(&paths[3]),
        };
        let mut child = spawn_download_child(&case, &site, article_id).await;
        match plan {
            KillPlan::Hold(slide_number) => {
                wait_for_condition(
                    &format!("round {round}: Slide {slide_number} 요청과 앞선 검증"),
                    || {
                        request_count(&site, &paths[slide_number - 1]) >= 1
                            && verified_count(&database).unwrap_or(0) >= (slide_number - 1) as u32
                    },
                )
                .await;
                let killed = child.kill_and_wait().await;
                gate.release();
                assert!(
                    killed,
                    "round {round}: 응답을 붙잡은 자식은 실행 중이어야 한다\n--- stdout ---\n{}\n--- stderr ---\n{}",
                    child.stdout_text(),
                    child.stderr_text()
                );
            }
            KillPlan::AfterRelease(delay) => {
                wait_for_condition(&format!("round {round}: 마지막 Slide 요청"), || {
                    request_count(&site, &paths[3]) >= 1
                })
                .await;
                gate.release();
                if delay > 0 {
                    tokio::time::sleep(Duration::from_millis(delay)).await;
                }
                let killed = child.kill_and_wait().await;
                if !killed {
                    let status = child
                        .exited_status()
                        .expect("child that was not killed has an exit status");
                    assert!(
                        status.success(),
                        "round {round}: 자식이 실패로 끝났다: {status:?}\n--- stdout ---\n{}\n--- stderr ---\n{}",
                        child.stdout_text(),
                        child.stderr_text()
                    );
                }
            }
        }

        let final_folder = case.download_root.join(article_id.to_string());
        if final_folder.exists() {
            assert_complete_folder(&final_folder, slide_count);
        }
        let facts = slide_facts(&database, "job-1");
        let verified_at_kill = facts
            .iter()
            .filter(|fact| fact.byte_count.is_some() && fact.crc32.is_some())
            .map(|fact| fact.index)
            .collect::<Vec<_>>();
        if facts.is_empty() {
            assert!(
                !final_folder.exists(),
                "round {round}: Slide Sequence 없이 최종 폴더가 생기면 안 된다"
            );
        }
        let before = harness_request_snapshot(&site, &paths, article_id);

        let engine = open_parent_engine(&site, &case.data_root, &case.download_root).await;
        let completed = wait_for_terminal(&engine, "job-1").await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "round {round}: {:?}",
            completed.error
        );
        assert_eq!(
            completed.output_folder.as_deref(),
            Some(final_folder.as_path()),
            "round {round}"
        );
        assert_complete_folder(&final_folder, slide_count);
        assert!(
            !staging_folder(&database, "job-1").exists(),
            "round {round}: 옮긴 staging은 남지 않는다"
        );
        for slide in verified_at_kill {
            let path = &paths[slide as usize - 1];
            assert_eq!(
                request_count(&site, path),
                before[2 + slide as usize - 1],
                "round {round}: 검증된 Slide {slide}는 다시 요청하지 않는다"
            );
        }
        if !facts.is_empty() {
            assert_eq!(
                request_count(&site, &article_path(article_id)),
                before[0],
                "round {round}: Slide Sequence가 있으면 Article을 다시 요청하지 않는다"
            );
            let all_verified_at_kill = facts.len() == slide_count as usize
                && facts
                    .iter()
                    .all(|fact| fact.byte_count.is_some() && fact.crc32.is_some());
            assert_eq!(
                request_count(&site, &viewer_path(article_id)),
                before[1] + usize::from(!all_verified_at_kill),
                "round {round}: 받을 Slide가 남아 있을 때만 viewer 문서를 다시 요청한다"
            );
        }
        assert_eq!(
            std::fs::read(&sentinel).expect("read sentinel"),
            sentinel_bytes.as_bytes(),
            "round {round}: 관계없는 파일은 그대로여야 한다"
        );
        engine.shutdown().await;
        drop(engine);
        drop(child);
        drop(case);
    }
}

/// `.cbz`를 만드는 도중 프로세스를 강제 종료하면 다음 시작에서 부분 파일을
/// 지우고, 다시 받지 않고 완성된 결과물 한 벌로 수렴한다. `cbz`와
/// `folderAndCbz` 모두 확인한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_during_cbz_build_recovers_both_modes_without_network() {
    let site = TestSite::start().await;
    let large = large_webp(LARGE_SLIDE_BYTES);
    for (round, mode) in [OutputMode::Cbz, OutputMode::FolderAndCbz]
        .into_iter()
        .enumerate()
    {
        let case = CrashCase::new();
        let sentinel = case.download_root.join("keep.txt");
        std::fs::write(&sentinel, b"unrelated sentinel").expect("write sentinel");
        let article_id = 9_710_001u64 + round as u64;
        let paths = publish_article(&site, article_id, 2);
        site.serve(&paths[1], TestResponse::bytes(large.clone()));
        let database = case.database_path();
        let mut child = spawn_download_child_with_mode(&case, &site, article_id, mode).await;
        wait_for_condition("자식이 .cbz.part를 만드는 중", || {
            try_staging_folder(&database, "job-1")
                .is_some_and(|staging| staging.join("archive.cbz.part").is_file())
        })
        .await;
        let base = case.download_root.join(article_id.to_string());
        let archive = naming_archive_path(&base);
        assert!(
            !archive.exists(),
            "{mode:?}: part가 있는 동안 .cbz가 나타나면 안 된다"
        );
        assert!(
            !base.exists(),
            "{mode:?}: part가 있는 동안 최종 폴더가 나타나면 안 된다"
        );
        assert!(
            child.kill_and_wait().await,
            "{mode:?}: 만들어지는 중인 자식을 강제 종료해야 한다"
        );
        assert!(!archive.exists());
        assert!(!base.exists());
        let requests_at_kill = site.request_paths().len();
        let staging = staging_folder(&database, "job-1");
        assert!(
            staging.join("archive.cbz.part").is_file(),
            "{mode:?}: 강제 종료는 부분 파일을 남긴다"
        );

        let engine = open_parent_engine(&site, &case.data_root, &case.download_root).await;
        let completed = wait_for_terminal(&engine, "job-1").await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{mode:?}: {:?}",
            completed.error
        );
        assert_eq!(
            completed.output_folder.as_deref(),
            (mode == OutputMode::FolderAndCbz).then_some(base.as_path()),
            "{mode:?}: outputFolder"
        );
        assert_eq!(
            completed.output_archive.as_deref(),
            Some(archive.as_path()),
            "{mode:?}: outputArchive"
        );
        wait_for_condition("build crash 뒤 staging 정리", || {
            !case.download_root.join(".hentaipaw-staging").exists()
        })
        .await;
        assert_eq!(
            site.request_paths().len(),
            requests_at_kill,
            "{mode:?}: 모든 Slide가 검증됐으므로 다시 요청하지 않는다"
        );
        assert!(!staging.exists(), "{mode:?}: staging이 남지 않는다");
        assert_published_deliverables(&case, article_id, mode, &[VALID_WEBP, &large]);
        let history = engine
            .completed_history()
            .await
            .expect("read Completed History");
        assert_eq!(history.len(), 1, "{mode:?}");
        assert_eq!(history[0].output_folder, completed.output_folder);
        assert_eq!(history[0].output_archive, completed.output_archive);
        assert_eq!(
            std::fs::read(&sentinel).expect("read sentinel"),
            b"unrelated sentinel"
        );
        engine.shutdown().await;
        drop(engine);
        drop(child);
        drop(case);
    }
}

/// `folderAndCbz`에서 `.cbz`를 먼저 놓고 폴더를 옮기기 전에 프로세스가 죽으면,
/// 다음 시작에서 이미 놓인 `.cbz`가 이 작업의 내용과 같을 때만 자기 것으로
/// 보고 폴더만 마저 옮겨 완료로 수렴한다. Slide를 다시 받지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_after_placing_the_cbz_before_the_folder_move_recovers_both() {
    let case = CrashCase::new();
    std::fs::write(case.download_root.join("keep.txt"), b"unrelated sentinel")
        .expect("write sentinel");
    let site = TestSite::start().await;
    let article_id = 9_710_101u64;
    let paths = publish_article(&site, article_id, 2);
    let gate = site.hold_response(&paths[1]);
    let mut child =
        spawn_download_child_with_mode(&case, &site, article_id, OutputMode::FolderAndCbz).await;
    wait_for_condition("Slide 1 검증 뒤 Slide 2 요청", || {
        request_count(&site, &paths[1]) == 1 && verified_count(&case.database_path()) == Some(1)
    })
    .await;
    let database = case.database_path();
    let staging = staging_folder(&database, "job-1");
    let handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    let base = case.download_root.join(article_id.to_string());
    let archive = naming_archive_path(&base);
    wait_for_condition("폴더 이동이 막힌 채 .cbz만 먼저 놓임", || {
        stored_paths(&database, "job-1").1.as_deref() == Some(base.as_path())
            && archive.is_file()
            && !base.exists()
    })
    .await;
    assert!(
        child.kill_and_wait().await,
        "폴더 이동을 기다리는 자식을 강제 종료해야 한다"
    );
    drop(handle);

    assert!(archive.is_file());
    assert!(!base.exists());
    assert_eq!(
        list_dir_sorted(&staging),
        vec!["001.webp", "002.webp", "ComicInfo.xml", "info.json"],
        "폴더를 옮기기 전 staging에는 Slide와 Sidecar만 있다"
    );
    let requests_at_kill = site.request_paths().len();
    let engine = open_parent_engine(&site, &case.data_root, &case.download_root).await;
    let completed = wait_for_terminal(&engine, "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.output_folder.as_deref(), Some(base.as_path()));
    assert_eq!(completed.output_archive.as_deref(), Some(archive.as_path()));
    wait_for_condition("두 결과물 복구 뒤 staging 정리", || {
        !case.download_root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(
        site.request_paths().len(),
        requests_at_kill,
        "이미 놓인 .cbz와 검증된 Slide를 다시 요청하지 않는다"
    );
    assert!(!staging.exists());
    assert_published_deliverables(
        &case,
        article_id,
        OutputMode::FolderAndCbz,
        &[VALID_WEBP, VALID_WEBP],
    );
    engine.shutdown().await;
    drop(engine);
    drop(child);
    drop(case);
}

/// `cbz`만 만드는 작업에서 `.cbz`를 최종 위치에 놓은 뒤 완료 기록 트랜잭션이
/// 끝나기 전에 프로세스가 죽으면, 다음 시작에서 기록된 경로의 `.cbz` 내용이
/// 이 작업과 모두 맞을 때만 자기 것으로 보고 완료만 기록한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_after_placing_the_cbz_before_completion_record_recovers() {
    let case = CrashCase::new();
    std::fs::write(case.download_root.join("keep.txt"), b"unrelated sentinel")
        .expect("write sentinel");
    let site = TestSite::start().await;
    let article_id = 9_710_201u64;
    let paths = publish_article(&site, article_id, 2);
    let gate = site.hold_response(&paths[1]);
    let mut child = spawn_download_child_with_mode(&case, &site, article_id, OutputMode::Cbz).await;
    wait_for_condition("Slide 1 검증 뒤 Slide 2 요청", || {
        request_count(&site, &paths[1]) == 1 && verified_count(&case.database_path()) == Some(1)
    })
    .await;
    let database = case.database_path();
    {
        // 완료 기록 트랜잭션을 충분히 늦춰, `.cbz`가 놓인 뒤 기록이 커밋되기
        // 전에 부모가 자식을 강제 종료할 수 있게 한다.
        let setup = Connection::open(&database).expect("open database for slow completion trigger");
        setup
            .execute_batch(
                "CREATE TABLE slow_completion(x INTEGER);
                 WITH RECURSIVE cnt(x) AS (VALUES(1) UNION ALL SELECT x + 1 FROM cnt WHERE x < 2000000)
                 INSERT INTO slow_completion(x) SELECT x FROM cnt;
                 CREATE TRIGGER slow_history_1 BEFORE INSERT ON completed_history
                 BEGIN SELECT sum(x) FROM slow_completion; END;
                 CREATE TRIGGER slow_history_2 BEFORE INSERT ON completed_history
                 BEGIN SELECT sum(x) FROM slow_completion; END;",
            )
            .expect("install a deliberately slow Completed History trigger");
    }
    gate.release();
    let base = case.download_root.join(article_id.to_string());
    let archive = naming_archive_path(&base);
    wait_for_condition(
        "완료 기록 전에 .cbz가 최종 위치에 놓임",
        || archive.is_file(),
    )
    .await;
    assert_ne!(
        stored_status(&database).as_deref(),
        Some("completed"),
        "the slow trigger must keep the completion transaction uncommitted"
    );
    assert!(
        child.kill_and_wait().await,
        "완료 기록 중인 자식을 강제 종료해야 한다"
    );
    let cleanup = Connection::open(&database).expect("open database to remove slow trigger");
    cleanup
        .execute_batch(
            "DROP TRIGGER slow_history_1;
             DROP TRIGGER slow_history_2;
             DROP TABLE slow_completion;",
        )
        .expect("remove the slow completion trigger");
    drop(cleanup);

    assert!(archive.is_file());
    assert!(!base.exists());
    assert_eq!(
        stored_status(&database).as_deref(),
        Some("downloading"),
        "the killed completion transaction must have rolled back"
    );
    assert_eq!(history_count(&database), Some(0));
    let staging = staging_folder(&database, "job-1");
    assert!(staging.join("001.webp").is_file());
    assert!(!staging.join("archive.cbz.part").exists());
    let requests_at_kill = site.request_paths().len();

    let engine = open_parent_engine(&site, &case.data_root, &case.download_root).await;
    let completed = wait_for_terminal(&engine, "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.output_folder, None);
    assert_eq!(completed.output_archive.as_deref(), Some(archive.as_path()));
    wait_for_condition("완료 기록 전 종료 복구 뒤 staging 정리", || {
        !case.download_root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(site.request_paths().len(), requests_at_kill);
    assert!(!staging.exists());
    assert_published_deliverables(
        &case,
        article_id,
        OutputMode::Cbz,
        &[VALID_WEBP, VALID_WEBP],
    );
    let history = engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].output_archive, completed.output_archive);
    engine.shutdown().await;
    drop(engine);
    drop(child);
    drop(case);
}

/// 완료 기록이 커밋된 직후 프로세스를 강제 종료해 `.cbz` 작업의 staging이
/// 남으면 다음 시작 때 지운다. 두 번째 작업이 응답을 기다리는 동안 종료하므로
/// 첫 작업의 완료 기록 직후임을 사건으로 고정한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_after_a_cbz_completion_record_cleans_leftover_staging_on_next_start() {
    let case = CrashCase::new();
    std::fs::write(case.download_root.join("keep.txt"), b"unrelated sentinel")
        .expect("write sentinel");
    let site = TestSite::start().await;
    let first_id = 9_710_301u64;
    let second_id = 9_710_302u64;
    let first_paths = publish_article(&site, first_id, 2);
    let second_paths = publish_article(&site, second_id, 2);
    let first_gate = site.hold_response(&first_paths[1]);
    let second_gate = site.hold_response(&second_paths[1]);
    let mut child =
        spawn_download_child_with_extra(&case, &site, first_id, second_id, OutputMode::Cbz).await;
    let database = case.database_path();
    wait_for_condition("두 작업의 첫 Slide와 staging이 준비됨", || {
        try_staging_folder(&database, "job-1")
            .is_some_and(|staging| staging.join("001.webp").is_file())
            && try_staging_folder(&database, "job-2")
                .is_some_and(|staging| staging.join("001.webp").is_file())
            && request_count(&site, &first_paths[1]) == 1
            && request_count(&site, &second_paths[1]) == 1
    })
    .await;
    let first_staging = staging_folder(&database, "job-1");
    // 완료 커밋 뒤 staging 삭제가 공유 위반으로 실패하도록 첫 작업의 파일을 잡는다.
    let handle = open_handle_blocking_rename(&first_staging.join("001.webp"));
    first_gate.release();
    let first_archive = case.download_root.join(format!("{first_id}.cbz"));
    wait_for_condition("첫 작업 완료 기록과 남은 staging", || {
        job_status(&database, "job-1").as_deref() == Some("completed")
            && history_count(&database) == Some(1)
            && first_archive.is_file()
            && first_staging.exists()
    })
    .await;
    assert!(
        child.kill_and_wait().await,
        "두 번째 작업이 응답을 기다리는 동안 첫 작업 완료 기록 직후 자식을 강제 종료해야 한다: {}\n{}",
        child.stdout_text(),
        child.stderr_text()
    );
    drop(handle);
    second_gate.release();
    assert!(
        first_staging.exists(),
        "the blocked cleanup must leave staging behind"
    );
    assert!(first_staging.join("001.webp").is_file());
    assert!(!first_staging.join("archive.cbz.part").exists());
    let first_viewer_path = format!("/viewer?articleId={first_id}&page=1");
    let first_requests = [
        request_count(&site, &article_url(&site, first_id)),
        request_count(&site, &first_viewer_path),
        request_count(&site, &first_paths[0]),
        request_count(&site, &first_paths[1]),
    ];

    let engine = open_parent_engine(&site, &case.data_root, &case.download_root).await;
    let completed = wait_for_terminal(&engine, "job-1").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.output_folder, None);
    assert_eq!(
        completed.output_archive.as_deref(),
        Some(first_archive.as_path())
    );
    let second_done = wait_for_terminal(&engine, "job-2").await;
    assert_eq!(
        second_done.status,
        JobStatus::Completed,
        "{:?}",
        second_done.error
    );
    wait_for_condition("두 작업 완료 뒤 staging 정리", || {
        !case.download_root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert!(
        !first_staging.exists(),
        "the next start must remove staging left after a committed cbz completion"
    );
    assert!(
        !case.download_root.join(".hentaipaw-staging").exists(),
        "the empty staging parent must be removed at the next start"
    );
    assert_eq!(
        [
            request_count(&site, &article_url(&site, first_id)),
            request_count(&site, &first_viewer_path),
            request_count(&site, &first_paths[0]),
            request_count(&site, &first_paths[1]),
        ],
        first_requests,
        "the completed first job must not run again or touch the network"
    );
    assert_archive_contents(&first_archive, &[VALID_WEBP, VALID_WEBP]);
    let second_archive = case.download_root.join(format!("{second_id}.cbz"));
    assert_archive_contents(&second_archive, &[VALID_WEBP, VALID_WEBP]);
    let mut expected_root = vec![
        "keep.txt".to_string(),
        format!("{first_id}.cbz"),
        format!("{second_id}.cbz"),
    ];
    expected_root.sort();
    assert_eq!(list_dir_sorted(&case.download_root), expected_root);
    let history = engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 2);
    let first_history = history
        .iter()
        .find(|record| record.article_id == first_id)
        .expect("first Completed History record");
    assert_eq!(first_history.output_archive, completed.output_archive);
    engine.shutdown().await;
    drop(engine);
    drop(child);
    drop(case);
}

/// `folderAndCbz`의 완료 기록 직후 강제 종료해도 다음 시작에서 결과물이
/// 정확히 한 벌이고 staging·부분 파일이 없으며, 완료된 작업을 다시 실행하지
/// 않는다. 두 번째 작업이 응답을 기다리는 동안 종료해 시점을 사건으로 고정한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_right_after_a_both_completion_record_converges_with_exactly_one_set() {
    let case = CrashCase::new();
    std::fs::write(case.download_root.join("keep.txt"), b"unrelated sentinel")
        .expect("write sentinel");
    let site = TestSite::start().await;
    let first_id = 9_710_401u64;
    let second_id = 9_710_402u64;
    let first_paths = publish_article(&site, first_id, 2);
    let second_paths = publish_article(&site, second_id, 2);
    let first_gate = site.hold_response(&first_paths[1]);
    let second_gate = site.hold_response(&second_paths[1]);
    let mut child = spawn_download_child_with_extra(
        &case,
        &site,
        first_id,
        second_id,
        OutputMode::FolderAndCbz,
    )
    .await;
    let database = case.database_path();
    wait_for_condition("두 작업이 각자 Slide 2 응답을 기다림", || {
        request_count(&site, &first_paths[1]) == 1
            && request_count(&site, &second_paths[1]) == 1
            && verified_count(&database) == Some(2)
    })
    .await;
    first_gate.release();
    let first_base = case.download_root.join(first_id.to_string());
    let first_archive = naming_archive_path(&first_base);
    wait_for_condition("첫 작업의 두 결과물과 완료 기록", || {
        job_status(&database, "job-1").as_deref() == Some("completed")
            && history_count(&database) == Some(1)
            && first_base.join("001.webp").is_file()
            && first_archive.is_file()
    })
    .await;
    assert!(
        child.kill_and_wait().await,
        "두 번째 작업이 응답을 기다리는 동안 첫 작업 완료 기록 직후 자식을 강제 종료해야 한다: {}\n{}",
        child.stdout_text(),
        child.stderr_text()
    );
    second_gate.release();
    let first_viewer_path = format!("/viewer?articleId={first_id}&page=1");
    let first_requests = [
        request_count(&site, &article_url(&site, first_id)),
        request_count(&site, &first_viewer_path),
        request_count(&site, &first_paths[0]),
        request_count(&site, &first_paths[1]),
    ];

    let engine = open_parent_engine(&site, &case.data_root, &case.download_root).await;
    let first_completed = wait_for_terminal(&engine, "job-1").await;
    assert_eq!(
        first_completed.status,
        JobStatus::Completed,
        "{:?}",
        first_completed.error
    );
    assert_eq!(
        first_completed.output_folder.as_deref(),
        Some(first_base.as_path())
    );
    assert_eq!(
        first_completed.output_archive.as_deref(),
        Some(first_archive.as_path())
    );
    let second_completed = wait_for_terminal(&engine, "job-2").await;
    assert_eq!(
        second_completed.status,
        JobStatus::Completed,
        "{:?}",
        second_completed.error
    );
    wait_for_condition("두 작업 완료 뒤 staging 정리", || {
        !case.download_root.join(".hentaipaw-staging").exists()
    })
    .await;
    assert_eq!(
        [
            request_count(&site, &article_url(&site, first_id)),
            request_count(&site, &first_viewer_path),
            request_count(&site, &first_paths[0]),
            request_count(&site, &first_paths[1]),
        ],
        first_requests,
        "the completed first job must not run again or touch the network"
    );
    let second_base = case.download_root.join(second_id.to_string());
    let second_archive = naming_archive_path(&second_base);
    for (base, archive) in [
        (&first_base, &first_archive),
        (&second_base, &second_archive),
    ] {
        assert_folder_contents(base, &[VALID_WEBP, VALID_WEBP]);
        assert_archive_contents(archive, &[VALID_WEBP, VALID_WEBP]);
        for (name, bytes) in read_archive(archive) {
            assert_eq!(
                std::fs::read(base.join(&name)).expect("read folder counterpart"),
                bytes,
                "{name} must match between folder and .cbz"
            );
        }
    }
    let mut expected_root = vec![
        "keep.txt".to_string(),
        first_id.to_string(),
        format!("{first_id}.cbz"),
        second_id.to_string(),
        format!("{second_id}.cbz"),
    ];
    expected_root.sort();
    assert_eq!(list_dir_sorted(&case.download_root), expected_root);
    let history = engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 2);
    let first_history = history
        .iter()
        .find(|record| record.article_id == first_id)
        .expect("first Completed History record");
    assert_eq!(first_history.output_folder, first_completed.output_folder);
    assert_eq!(first_history.output_archive, first_completed.output_archive);
    engine.shutdown().await;
    drop(engine);
    drop(child);
    drop(case);
}

fn redownload_old_folder(case: &CrashCase, article_id: u64) -> PathBuf {
    case.download_root.join(article_id.to_string())
}

fn redownload_old_archive(case: &CrashCase, article_id: u64) -> PathBuf {
    naming_archive_path(&redownload_old_folder(case, article_id))
}

fn redownload_backup_folder(case: &CrashCase) -> PathBuf {
    case.download_root
        .join(".hentaipaw-staging")
        .join("job-2.hentaipaw-backup")
}

fn redownload_backup_archive(case: &CrashCase) -> PathBuf {
    case.download_root
        .join(".hentaipaw-staging")
        .join("job-2.hentaipaw-backup.cbz")
}

async fn seed_old_redownload_output(
    case: &CrashCase,
    site: &TestSite,
    article_id: u64,
    mode: OutputMode,
    old_slides: &[&[u8]],
) {
    std::fs::write(case.download_root.join("keep.txt"), b"unrelated sentinel")
        .expect("write sentinel");
    let engine = open_parent_engine(site, &case.data_root, &case.download_root).await;
    engine
        .update_settings(Settings {
            download_root: case.download_root.clone(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
            output_mode: mode,
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        })
        .await
        .expect("save redownload test settings");
    publish_slides(site, article_id, old_slides);
    let submitted = submit_one_article(&engine, &article_url(site, article_id)).await;
    let completed = wait_for_terminal(&engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "seed old output failed: {:?}",
        completed.error
    );
    engine.shutdown().await;
    drop(engine);
}

async fn spawn_redownload_child(
    case: &CrashCase,
    site: &TestSite,
    article_id: u64,
    mode: OutputMode,
) -> ChildProcess {
    let child = ChildProcess::spawn(
        site,
        &case.data_root,
        &case.download_root,
        ChildLaunch {
            case: "redownload",
            article_id,
            ready_file: None,
            output_template: None,
            output_mode: Some(mode),
            extra_article_id: None,
        },
    );
    child.wait_for_stdout("CHILD_OPENED").await;
    child
}

fn completed_jobs_for_article(database_path: &Path, article_id: u64) -> i64 {
    let connection = Connection::open_with_flags(
        database_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .expect("open observation database");
    connection
        .query_row(
            "SELECT COUNT(*) FROM jobs WHERE article_id = ?1 AND status = 'completed'",
            [article_id as i64],
            |row| row.get(0),
        )
        .expect("count completed jobs")
}

fn history_slide_count(database_path: &Path) -> Option<i64> {
    let connection = Connection::open_with_flags(
        database_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    connection
        .query_row(
            "SELECT slide_count FROM completed_history LIMIT 1",
            [],
            |row| row.get(0),
        )
        .ok()
}

async fn assert_redownload_recovered(
    case: &CrashCase,
    site: &TestSite,
    article_id: u64,
    mode: OutputMode,
    new_slides: &[&[u8]],
    requests_at_kill: usize,
) {
    let engine = open_parent_engine(site, &case.data_root, &case.download_root).await;
    let completed = wait_for_terminal(&engine, "job-2").await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{mode:?}: {:?}",
        completed.error
    );
    assert!(completed.is_replacement, "{mode:?}");
    wait_for_condition("redownload crash recovery cleanup", || {
        !case.download_root.join(".hentaipaw-staging").exists()
            && !redownload_backup_folder(case).exists()
            && !redownload_backup_archive(case).exists()
    })
    .await;
    assert_eq!(
        site.request_paths().len(),
        requests_at_kill,
        "{mode:?}: all slides were verified before the kill, so recovery must not touch the network"
    );
    assert_published_deliverables(case, article_id, mode, new_slides);
    let history = engine
        .completed_history()
        .await
        .expect("read Completed History");
    assert_eq!(history.len(), 1, "{mode:?}");
    assert_eq!(
        history[0].output_folder, completed.output_folder,
        "{mode:?}"
    );
    assert_eq!(
        history[0].output_archive, completed.output_archive,
        "{mode:?}"
    );
    assert_eq!(history[0].slide_count, new_slides.len() as u32, "{mode:?}");
    let snapshot = engine.snapshot();
    assert_eq!(
        snapshot.jobs.len(),
        1,
        "{mode:?}: old completed job removed"
    );
    assert_eq!(snapshot.jobs[0].id, "job-2", "{mode:?}");
    assert!(snapshot.jobs[0].is_replacement, "{mode:?}");
    assert_eq!(snapshot.jobs[0].status, JobStatus::Completed, "{mode:?}");
    assert_eq!(
        std::fs::read(case.download_root.join("keep.txt")).expect("read sentinel"),
        b"unrelated sentinel"
    );
    engine.shutdown().await;
    drop(engine);
}

/// 이전 결과물을 백업으로 옮긴 직후(새 결과물을 놓기 전) 강제 종료한다.
/// 세 Output Mode 모두 다음 시작에서 네트워크 없이 교체를 마친다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_after_old_outputs_are_backed_up_recovers_all_three_modes() {
    let large = large_webp(LARGE_SLIDE_BYTES);
    for (round, mode) in [
        OutputMode::Folder,
        OutputMode::Cbz,
        OutputMode::FolderAndCbz,
    ]
    .into_iter()
    .enumerate()
    {
        let case = CrashCase::new();
        let site = TestSite::start().await;
        let article_id = 9_720_001u64 + round as u64;
        let database = case.database_path();
        seed_old_redownload_output(&case, &site, article_id, mode, &[VALID_WEBP]).await;
        let new_slides: &[&[u8]] = match mode {
            OutputMode::Folder => &[VALID_PNG, VALID_JPEG],
            OutputMode::Cbz | OutputMode::FolderAndCbz => &[VALID_PNG, large.as_slice()],
        };
        let new_paths = publish_slides(&site, article_id, new_slides);
        let old_folder = redownload_old_folder(&case, article_id);
        let old_archive = redownload_old_archive(&case, article_id);
        let backup_folder = redownload_backup_folder(&case);
        let backup_archive = redownload_backup_archive(&case);

        let mut gate = None;
        let mut staging_handle = None;
        let mut part_handle = None;
        let mut child = if mode == OutputMode::Folder {
            let held = site.hold_response(&new_paths[1]);
            let child = spawn_redownload_child(&case, &site, article_id, mode).await;
            wait_for_condition("new folder job's first Slide is verified", || {
                try_staging_folder(&database, "job-2")
                    .is_some_and(|staging| staging.join("001.webp").is_file())
                    && request_count(&site, &new_paths[1]) == 1
            })
            .await;
            let staging = try_staging_folder(&database, "job-2").expect("new job staging folder");
            staging_handle = Some(open_handle_blocking_rename(&staging.join("001.webp")));
            gate = Some(held);
            child
        } else {
            let child = spawn_redownload_child(&case, &site, article_id, mode).await;
            wait_for_condition("new archive part exists", || {
                try_staging_folder(&database, "job-2")
                    .is_some_and(|staging| staging.join("archive.cbz.part").is_file())
            })
            .await;
            let staging = try_staging_folder(&database, "job-2").expect("new job staging folder");
            part_handle = Some(open_handle_blocking_rename(
                &staging.join("archive.cbz.part"),
            ));
            child
        };
        if let Some(held) = gate.take() {
            held.release();
        }
        wait_for_condition("old outputs moved to backups", || {
            !old_folder.exists()
                && !old_archive.exists()
                && match mode {
                    OutputMode::Folder => backup_folder.join("001.webp").is_file(),
                    OutputMode::Cbz => backup_archive.is_file(),
                    OutputMode::FolderAndCbz => {
                        backup_folder.join("001.webp").is_file() && backup_archive.is_file()
                    }
                }
        })
        .await;
        assert!(
            !child.stdout_text().contains("CHILD_COMPLETED"),
            "{mode:?}: kill must happen before completion"
        );
        let requests_at_kill = site.request_paths().len();
        assert!(
            child.kill_and_wait().await,
            "{mode:?}: child must be killed"
        );
        drop(staging_handle);
        drop(part_handle);
        match mode {
            OutputMode::Folder => {
                assert_folder_contents(&backup_folder, &[VALID_WEBP]);
                assert!(!old_folder.exists());
            }
            OutputMode::Cbz => {
                assert_archive_contents(&backup_archive, &[VALID_WEBP]);
                assert!(!old_archive.exists());
            }
            OutputMode::FolderAndCbz => {
                assert_folder_contents(&backup_folder, &[VALID_WEBP]);
                assert_archive_contents(&backup_archive, &[VALID_WEBP]);
                assert!(!old_folder.exists());
                assert!(!old_archive.exists());
            }
        }
        assert_redownload_recovered(&case, &site, article_id, mode, new_slides, requests_at_kill)
            .await;
        drop(child);
        drop(case);
    }
}

/// 새 결과물을 최종 위치에 놓았지만 완료 기록을 커밋하기 전에 강제 종료한다.
/// 세 Output Mode 모두 다음 시작에서 기록만 커밋하고 백업을 지운다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_after_new_outputs_are_placed_recovers_all_three_modes() {
    let large = large_webp(LARGE_SLIDE_BYTES);
    for (round, mode) in [
        OutputMode::Folder,
        OutputMode::Cbz,
        OutputMode::FolderAndCbz,
    ]
    .into_iter()
    .enumerate()
    {
        let case = CrashCase::new();
        let site = TestSite::start().await;
        let article_id = 9_720_101u64 + round as u64;
        let database = case.database_path();
        seed_old_redownload_output(&case, &site, article_id, mode, &[VALID_WEBP]).await;
        let new_slides: &[&[u8]] = match mode {
            OutputMode::Folder | OutputMode::FolderAndCbz => &[VALID_PNG, VALID_JPEG],
            OutputMode::Cbz => &[VALID_PNG, large.as_slice()],
        };
        let new_paths = publish_slides(&site, article_id, new_slides);
        let old_folder = redownload_old_folder(&case, article_id);
        let old_archive = redownload_old_archive(&case, article_id);
        let backup_folder = redownload_backup_folder(&case);
        let backup_archive = redownload_backup_archive(&case);

        let mut gate = None;
        let mut staging_handle = None;
        let mut part_handle = None;
        let mut child = if mode == OutputMode::Cbz {
            let child = spawn_redownload_child(&case, &site, article_id, mode).await;
            wait_for_condition("archive part before blocking its publish", || {
                try_staging_folder(&database, "job-2")
                    .is_some_and(|staging| staging.join("archive.cbz.part").is_file())
            })
            .await;
            let staging = try_staging_folder(&database, "job-2").expect("new job staging folder");
            part_handle = Some(open_handle_blocking_rename(
                &staging.join("archive.cbz.part"),
            ));
            child
        } else {
            let held = site.hold_response(&new_paths[1]);
            let child = spawn_redownload_child(&case, &site, article_id, mode).await;
            wait_for_condition("new job's first Slide is verified", || {
                try_staging_folder(&database, "job-2")
                    .is_some_and(|staging| staging.join("001.webp").is_file())
                    && request_count(&site, &new_paths[1]) == 1
            })
            .await;
            let staging = try_staging_folder(&database, "job-2").expect("new job staging folder");
            staging_handle = Some(open_handle_blocking_rename(&staging.join("001.webp")));
            gate = Some(held);
            child
        };
        if let Some(held) = gate.take() {
            held.release();
        }
        match mode {
            OutputMode::Cbz => {
                wait_for_condition("old archive backed up before new archive publish", || {
                    backup_archive.is_file() && !old_archive.exists()
                })
                .await;
            }
            OutputMode::Folder => {
                wait_for_condition("old folder backed up before new folder publish", || {
                    backup_folder.join("001.webp").is_file() && !old_folder.exists()
                })
                .await;
            }
            OutputMode::FolderAndCbz => {
                wait_for_condition("both old outputs backed up and new archive placed", || {
                    backup_folder.join("001.webp").is_file()
                        && backup_archive.is_file()
                        && old_archive.is_file()
                        && !old_folder.exists()
                })
                .await;
            }
        }
        // 완료 기록 트랜잭션을 부모가 잡은 writer lock으로 막은 뒤 막아 둔
        // 이름 바꾸기를 풀어 새 결과물을 최종 위치에 놓게 한다.
        let blocker = Connection::open(&database).expect("open blocker connection");
        blocker
            .execute_batch("BEGIN IMMEDIATE;")
            .expect("hold SQLite writer lock before new outputs are placed");
        drop(staging_handle);
        drop(part_handle);
        wait_for_condition(
            "new outputs placed while completion record is blocked",
            || match mode {
                OutputMode::Folder => {
                    old_folder.join("001.webp").is_file() && old_folder.join("002.webp").is_file()
                }
                OutputMode::Cbz => old_archive.is_file(),
                OutputMode::FolderAndCbz => {
                    old_folder.join("001.webp").is_file()
                        && old_archive.is_file()
                        && old_folder.join("002.webp").is_file()
                }
            },
        )
        .await;
        assert_ne!(
            job_status(&database, "job-2").as_deref(),
            Some("completed"),
            "{mode:?}: completion record must still be blocked"
        );
        assert_eq!(
            history_slide_count(&database),
            Some(1),
            "{mode:?}: old Completed History record is still uncommitted"
        );
        let requests_at_kill = site.request_paths().len();
        assert!(
            child.kill_and_wait().await,
            "{mode:?}: child must be killed"
        );
        blocker
            .execute_batch("ROLLBACK;")
            .expect("release SQLite writer lock");
        drop(blocker);
        // 완료 기록 전의 새 결과물과 이전 백업이 둘 다 완전함을 확인한다.
        match mode {
            OutputMode::Folder => {
                assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
                assert_folder_contents(&backup_folder, &[VALID_WEBP]);
            }
            OutputMode::Cbz => {
                assert_archive_contents(&old_archive, &[VALID_PNG, large.as_slice()]);
                assert_archive_contents(&backup_archive, &[VALID_WEBP]);
            }
            OutputMode::FolderAndCbz => {
                assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
                assert_archive_contents(&old_archive, &[VALID_PNG, VALID_JPEG]);
                assert_folder_contents(&backup_folder, &[VALID_WEBP]);
                assert_archive_contents(&backup_archive, &[VALID_WEBP]);
            }
        }
        assert_eq!(
            job_status(&database, "job-2").as_deref(),
            Some("downloading"),
            "{mode:?}"
        );
        assert_eq!(
            completed_jobs_for_article(&database, article_id),
            1,
            "{mode:?}"
        );
        assert_redownload_recovered(&case, &site, article_id, mode, new_slides, requests_at_kill)
            .await;
        drop(child);
        drop(case);
    }
}

/// `folderAndCbz`에서 새 `.cbz`는 놓았는데 폴더를 옮기기 전에 강제 종료한다.
/// 다음 시작은 이미 놓인 `.cbz`를 검증해 재사용하고 폴더만 마저 옮긴다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_between_placing_archive_and_folder_recovers_both() {
    let case = CrashCase::new();
    let site = TestSite::start().await;
    let article_id = 9_720_201u64;
    let database = case.database_path();
    let mode = OutputMode::FolderAndCbz;
    let new_slides: [&[u8]; 2] = [VALID_PNG, VALID_JPEG];
    seed_old_redownload_output(&case, &site, article_id, mode, &[VALID_WEBP]).await;
    let new_paths = publish_slides(&site, article_id, &new_slides);
    let old_folder = redownload_old_folder(&case, article_id);
    let old_archive = redownload_old_archive(&case, article_id);
    let backup_folder = redownload_backup_folder(&case);
    let backup_archive = redownload_backup_archive(&case);
    let gate = site.hold_response(&new_paths[1]);
    let mut child = spawn_redownload_child(&case, &site, article_id, mode).await;
    wait_for_condition("new job's first Slide is verified", || {
        try_staging_folder(&database, "job-2")
            .is_some_and(|staging| staging.join("001.webp").is_file())
            && request_count(&site, &new_paths[1]) == 1
    })
    .await;
    let staging = try_staging_folder(&database, "job-2").expect("new job staging folder");
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition("new archive placed while folder move is blocked", || {
        old_archive.is_file()
            && backup_folder.join("001.webp").is_file()
            && backup_archive.is_file()
            && !old_folder.exists()
    })
    .await;
    assert_archive_contents(&old_archive, &new_slides);
    assert_folder_contents(&backup_folder, &[VALID_WEBP]);
    assert_archive_contents(&backup_archive, &[VALID_WEBP]);
    assert!(!old_folder.exists());
    assert_eq!(
        job_status(&database, "job-2").as_deref(),
        Some("downloading")
    );
    assert_eq!(history_slide_count(&database), Some(1));
    assert!(!child.stdout_text().contains("CHILD_COMPLETED"));
    let requests_at_kill = site.request_paths().len();
    assert!(child.kill_and_wait().await);
    drop(staging_handle);
    assert_redownload_recovered(
        &case,
        &site,
        article_id,
        mode,
        &new_slides,
        requests_at_kill,
    )
    .await;
    drop(child);
    drop(case);
}

/// 완료 기록이 커밋된 뒤 백업을 지우는 중에 강제 종료한다. 세 Output Mode 모두
/// 다음 시작에서 기록된 백업만 지우고 결과물 한 벌을 남긴다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_after_completion_while_deleting_backups_cleans_on_next_start() {
    let large = large_webp(LARGE_SLIDE_BYTES);
    for (round, mode) in [
        OutputMode::Folder,
        OutputMode::Cbz,
        OutputMode::FolderAndCbz,
    ]
    .into_iter()
    .enumerate()
    {
        let case = CrashCase::new();
        let site = TestSite::start().await;
        let article_id = 9_720_301u64 + round as u64;
        let database = case.database_path();
        seed_old_redownload_output(&case, &site, article_id, mode, &[VALID_WEBP]).await;
        let new_slides: &[&[u8]] = match mode {
            OutputMode::Folder | OutputMode::FolderAndCbz => &[VALID_PNG, VALID_JPEG],
            OutputMode::Cbz => &[VALID_PNG, large.as_slice()],
        };
        let new_paths = publish_slides(&site, article_id, new_slides);
        let old_folder = redownload_old_folder(&case, article_id);
        let old_archive = redownload_old_archive(&case, article_id);
        let backup_folder = redownload_backup_folder(&case);
        let backup_archive = redownload_backup_archive(&case);

        let mut gate = None;
        let mut staging_handle = None;
        let mut part_handle = None;
        let mut child = if mode == OutputMode::Cbz {
            let child = spawn_redownload_child(&case, &site, article_id, mode).await;
            wait_for_condition("archive part before completion-blocked publish", || {
                try_staging_folder(&database, "job-2")
                    .is_some_and(|staging| staging.join("archive.cbz.part").is_file())
            })
            .await;
            let staging = try_staging_folder(&database, "job-2").expect("new job staging folder");
            part_handle = Some(open_handle_blocking_rename(
                &staging.join("archive.cbz.part"),
            ));
            child
        } else {
            let held = site.hold_response(&new_paths[1]);
            let child = spawn_redownload_child(&case, &site, article_id, mode).await;
            wait_for_condition("new job's first Slide is verified", || {
                try_staging_folder(&database, "job-2")
                    .is_some_and(|staging| staging.join("001.webp").is_file())
                    && request_count(&site, &new_paths[1]) == 1
            })
            .await;
            let staging = try_staging_folder(&database, "job-2").expect("new job staging folder");
            staging_handle = Some(open_handle_blocking_rename(&staging.join("001.webp")));
            gate = Some(held);
            child
        };
        if let Some(held) = gate.take() {
            held.release();
        }

        let mut backup_handles = Vec::new();
        if mode == OutputMode::Cbz {
            wait_for_condition("old archive backed up before new archive publish", || {
                backup_archive.is_file() && !old_archive.exists()
            })
            .await;
            backup_handles.push(open_handle_blocking_rename(&backup_archive));
            drop(part_handle);
        } else if mode == OutputMode::Folder {
            wait_for_condition("old folder backed up before new folder publish", || {
                backup_folder.join("001.webp").is_file() && !old_folder.exists()
            })
            .await;
            backup_handles.push(open_handle_blocking_rename(&backup_folder.join("001.webp")));
            drop(staging_handle);
        } else {
            wait_for_condition("both backups exist while new archive is placed", || {
                backup_folder.join("001.webp").is_file()
                    && backup_archive.is_file()
                    && old_archive.is_file()
                    && !old_folder.exists()
            })
            .await;
            backup_handles.push(open_handle_blocking_rename(&backup_folder.join("001.webp")));
            backup_handles.push(open_handle_blocking_rename(&backup_archive));
            drop(staging_handle);
        }
        wait_for_condition(
            "replacement completion commits while backup deletion is blocked",
            || {
                let new_outputs_present = match mode {
                    OutputMode::Folder => old_folder.join("001.webp").is_file(),
                    OutputMode::Cbz => old_archive.is_file(),
                    OutputMode::FolderAndCbz => {
                        old_folder.join("001.webp").is_file() && old_archive.is_file()
                    }
                };
                let backups_present = match mode {
                    OutputMode::Folder => backup_folder.join("001.webp").is_file(),
                    OutputMode::Cbz => backup_archive.is_file(),
                    OutputMode::FolderAndCbz => {
                        backup_folder.join("001.webp").is_file() && backup_archive.is_file()
                    }
                };
                job_status(&database, "job-2").as_deref() == Some("completed")
                    && new_outputs_present
                    && backups_present
            },
        )
        .await;
        child.wait_for_stdout("CHILD_COMPLETED").await;
        assert_eq!(job_status(&database, "job-2").as_deref(), Some("completed"));
        assert_eq!(
            history_slide_count(&database),
            Some(new_slides.len() as i64)
        );
        assert_eq!(completed_jobs_for_article(&database, article_id), 1);
        let requests_at_kill = site.request_paths().len();
        assert!(
            child.kill_and_wait().await,
            "{mode:?}: child must be killed"
        );
        drop(backup_handles);
        match mode {
            OutputMode::Folder => {
                assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
                assert_folder_contents(&backup_folder, &[VALID_WEBP]);
            }
            OutputMode::Cbz => {
                assert_archive_contents(&old_archive, &[VALID_PNG, large.as_slice()]);
                assert_archive_contents(&backup_archive, &[VALID_WEBP]);
            }
            OutputMode::FolderAndCbz => {
                assert_folder_contents(&old_folder, &[VALID_PNG, VALID_JPEG]);
                assert_archive_contents(&old_archive, &[VALID_PNG, VALID_JPEG]);
                assert_folder_contents(&backup_folder, &[VALID_WEBP]);
                assert_archive_contents(&backup_archive, &[VALID_WEBP]);
            }
        }
        assert_redownload_recovered(&case, &site, article_id, mode, new_slides, requests_at_kill)
            .await;
        drop(child);
        drop(case);
    }
}

/// 되돌리는 중(새 폴더를 staging으로 돌려놓은 뒤, 백업을 복원하기 전)에
/// 강제 종료해도 다음 시작이 백업 복원부터 이어서 교체를 완료한다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn force_termination_during_rollback_after_new_folder_returns_to_staging_recovers() {
    let case = CrashCase::new();
    let site = TestSite::start().await;
    let article_id = 9_720_401u64;
    let database = case.database_path();
    let mode = OutputMode::Folder;
    let new_slides: [&[u8]; 2] = [VALID_PNG, VALID_JPEG];
    seed_old_redownload_output(&case, &site, article_id, mode, &[VALID_WEBP]).await;
    let new_paths = publish_slides(&site, article_id, &new_slides);
    let old_folder = redownload_old_folder(&case, article_id);
    let backup_folder = redownload_backup_folder(&case);

    let gate = site.hold_response(&new_paths[1]);
    let mut child = spawn_redownload_child(&case, &site, article_id, mode).await;
    wait_for_condition("new job's first Slide is verified", || {
        try_staging_folder(&database, "job-2")
            .is_some_and(|staging| staging.join("001.webp").is_file())
            && request_count(&site, &new_paths[1]) == 1
    })
    .await;
    let staging = try_staging_folder(&database, "job-2").expect("new job staging folder");
    let staging_handle = open_handle_blocking_rename(&staging.join("001.webp"));
    gate.release();
    wait_for_condition(
        "old folder backed up while new folder publish waits",
        || backup_folder.join("001.webp").is_file() && !old_folder.exists(),
    )
    .await;
    let blocker = Connection::open(&database).expect("open blocker connection");
    blocker
        .execute_batch("BEGIN IMMEDIATE;")
        .expect("hold SQLite writer lock");
    drop(staging_handle);
    wait_for_condition("new folder placed while completion is blocked", || {
        std::fs::read(old_folder.join("001.webp")).is_ok_and(|bytes| bytes == VALID_PNG)
            && std::fs::read(old_folder.join("002.webp")).is_ok_and(|bytes| bytes == VALID_JPEG)
    })
    .await;
    let requests_before_recovery = site.request_paths().len();
    assert!(child.kill_and_wait().await);
    blocker
        .execute_batch("ROLLBACK;")
        .expect("release SQLite writer lock");
    drop(blocker);
    assert_eq!(
        job_status(&database, "job-2").as_deref(),
        Some("downloading")
    );
    assert_folder_contents(&old_folder, &new_slides);
    assert_folder_contents(&backup_folder, &[VALID_WEBP]);
    assert!(!staging.exists(), "the new folder was moved out of staging");

    // 백업 폴더를 잠가 되돌리기가 새 폴더를 staging으로 돌려놓은 뒤 백업을
    // 복원하기 전에 멈추게 한다.
    let backup_handle = open_handle_blocking_rename(&backup_folder.join("001.webp"));
    let mut recovery = ChildProcess::spawn(
        &site,
        &case.data_root,
        &case.download_root,
        ChildLaunch {
            case: "recover",
            article_id,
            ready_file: None,
            output_template: None,
            output_mode: Some(mode),
            extra_article_id: None,
        },
    );
    recovery.wait_for_stdout("CHILD_STARTED").await;
    wait_for_condition(
        "new folder returns to staging before the backup is restored",
        || {
            std::fs::read(staging.join("001.webp")).is_ok_and(|bytes| bytes == VALID_PNG)
                && staging.join("002.webp").is_file()
                && !old_folder.exists()
                && backup_folder.join("001.webp").is_file()
        },
    )
    .await;
    assert!(
        !recovery.stdout_text().contains("CHILD_OPENED"),
        "the child must stop while startup rollback is still restoring the backup"
    );
    assert!(recovery.kill_and_wait().await);
    drop(backup_handle);

    assert_redownload_recovered(
        &case,
        &site,
        article_id,
        mode,
        &new_slides,
        requests_before_recovery,
    )
    .await;
    drop(recovery);
    drop(child);
    drop(case);
}
