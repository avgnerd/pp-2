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
    list_dir_sorted, open_handle_blocking_rename, request_count, slide_facts, staging_folder,
    stored_paths, submit_one_article, wait_for_condition, wait_for_terminal, TestArticle,
    TestClearanceProvider, TestResponse, TestSite, VALID_WEBP,
};
use hentaipaw_engine::{
    DownloaderEngine, EngineConfig, JobStatus, ReqwestSiteTransport, SiteOrigin,
};

const CHILD_TEST_NAME: &str = "crash_recovery::crash_child_engine";
const CHILD_CASE: &str = "HENTAIPAW_CRASH_TEST_CASE";
const CHILD_SITE_BASE: &str = "HENTAIPAW_CRASH_TEST_SITE_BASE";
const CHILD_DATA_ROOT: &str = "HENTAIPAW_CRASH_TEST_DATA_ROOT";
const CHILD_DOWNLOAD_ROOT: &str = "HENTAIPAW_CRASH_TEST_DOWNLOAD_ROOT";
const CHILD_ARTICLE_ID: &str = "HENTAIPAW_CRASH_TEST_ARTICLE_ID";
const CHILD_READY_FILE: &str = "HENTAIPAW_CRASH_TEST_READY_FILE";
const CHILD_OUTPUT_TEMPLATE: &str = "HENTAIPAW_CRASH_TEST_OUTPUT_TEMPLATE";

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
    let engine = DownloaderEngine::open(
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
            engine
                .update_settings(hentaipaw_engine::Settings {
                    download_root: download_root.clone(),
                    metadata_sidecars: true,
                    output_template,
                    output_mode: Default::default(),
                })
                .await
                .expect("save child output template");
            let article_url = format!(
                "{}/articles/{article_id}",
                site_base.as_str().trim_end_matches('/')
            );
            let submitted = submit_one_article(&engine, &article_url).await;
            let job = wait_for_terminal(&engine, &submitted.id).await;
            assert_eq!(
                job.status,
                JobStatus::Completed,
                "child Download Job failed: {:?}",
                job.error
            );
            println!("CHILD_COMPLETED");
            let _ = std::io::stdout().flush();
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

impl ChildProcess {
    fn spawn(
        case: &str,
        site: &TestSite,
        data_root: &Path,
        download_root: &Path,
        article_id: u64,
        ready_file: Option<&Path>,
        output_template: Option<&str>,
    ) -> Self {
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
    DownloaderEngine::open(
        config,
        data_root.to_path_buf(),
        transport,
        TestClearanceProvider::new(),
    )
    .await
    .expect("open parent engine")
}

fn publish_slides(site: &TestSite, article_id: u64, count: u32) -> Vec<String> {
    let mut article = TestArticle::new(article_id);
    let mut paths = Vec::new();
    for number in 1..=count {
        let path = format!("/cdn/{article_id}/{number}.webp");
        site.serve(&path, TestResponse::bytes(VALID_WEBP.to_vec()));
        article.slide_urls.push(site.url(&path));
        paths.push(path);
    }
    site.publish(&article);
    paths
}

fn article_path(article_id: u64) -> String {
    format!("/articles/{article_id}")
}

fn viewer_path(article_id: u64) -> String {
    format!("/viewer?articleId={article_id}&page=1")
}

const CUSTOM_TEMPLATE: &str = "{artist}/{title} ({id})";

fn custom_final_folder(case: &CrashCase, article_id: u64) -> PathBuf {
    case.download_root
        .join("sample artist")
        .join(format!("Sample Article {article_id} ({article_id})"))
}

fn assert_complete_folder(folder: &Path, slide_count: u32) {
    let slides = (1..=slide_count)
        .map(|number| format!("{number:03}.webp"))
        .collect::<Vec<_>>();
    let mut expected = slides.clone();
    expected.extend(["ComicInfo.xml".to_string(), "info.json".to_string()]);
    assert_eq!(
        list_dir_sorted(folder),
        expected,
        "최종 폴더 {}는 완전해야 한다",
        folder.display()
    );
    for name in slides {
        assert_eq!(
            std::fs::read(folder.join(&name)).expect("read final Slide"),
            VALID_WEBP,
            "{name} must contain the original Slide bytes"
        );
    }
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
    let child = ChildProcess::spawn(
        "download",
        site,
        &case.data_root,
        &case.download_root,
        article_id,
        None,
        output_template,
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
    let paths = publish_slides(&site, article_id, 3);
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
    let paths = publish_slides(&site, article_id, 3);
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
    let paths = publish_slides(&site, article_id, 2);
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
    let paths = publish_slides(&site, article_id, 2);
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
        "resume",
        &site,
        &case.data_root,
        &case.download_root,
        article_id,
        Some(&ready),
        None,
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
        let paths = publish_slides(&site, article_id, slide_count);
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
