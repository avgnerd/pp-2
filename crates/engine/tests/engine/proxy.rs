use std::io::Read;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::time::Duration;

use crate::support::{
    submit_one_article, wait_for_terminal, ProxyRecorder, TestArticle, TestClearanceProvider,
    TestResponse, TestSite, VALID_WEBP,
};
use hentaipaw_engine::{
    DownloaderEngine, EngineConfig, JobStatus, ReqwestSiteTransport, Settings, SiteOrigin, Url,
};

const CHILD_TEST_NAME: &str = "proxy::proxy_child_download";
const CHILD_MARKER: &str = "HENTAIPAW_PROXY_CHILD_CASE";
const CHILD_SITE_BASE: &str = "HENTAIPAW_PROXY_TEST_SITE_BASE";
const CHILD_DOWNLOAD_ROOT: &str = "HENTAIPAW_PROXY_TEST_DOWNLOAD_ROOT";
const CHILD_ARTICLE_ID: &str = "HENTAIPAW_PROXY_TEST_ARTICLE_ID";
const CHILD_TIMEOUT: Duration = Duration::from_secs(30);

/// Child half of the proxy tests. Without the marker this test is inert, so a
/// normal test run does nothing here and only the parent test spawns the real
/// child work.
#[test]
fn proxy_child_download() {
    let Ok(case) = std::env::var(CHILD_MARKER) else {
        return;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build proxy child runtime");
    runtime.block_on(async move {
        run_child_download(&case).await;
    });
}

/// Runs inside the child process, where only `HTTP_PROXY` is set by the parent
/// (all other proxy variables are removed by the parent). The two real
/// transport constructors are selected here; no proxy is injected into either.
async fn run_child_download(case: &str) {
    let site_base =
        Url::parse(&std::env::var(CHILD_SITE_BASE).expect("child site base environment variable"))
            .expect("valid child site base URL");
    let download_root = std::path::PathBuf::from(
        std::env::var(CHILD_DOWNLOAD_ROOT).expect("child download root environment variable"),
    );
    let article_id: u64 = std::env::var(CHILD_ARTICLE_ID)
        .expect("child article id environment variable")
        .parse()
        .expect("numeric child article id");

    let origin = SiteOrigin::from_url(&site_base).expect("valid child site origin");
    let transport = match case {
        "loopback" => ReqwestSiteTransport::loopback_only(origin.clone()),
        "normal" => ReqwestSiteTransport::new(origin),
        other => panic!("unknown proxy child case: {other}"),
    }
    .expect("build child transport");
    let config =
        EngineConfig::new(site_base.clone(), &download_root).expect("valid child engine config");
    let engine = DownloaderEngine::open(
        config,
        download_root.join("data"),
        Arc::new(transport),
        TestClearanceProvider::new(),
    )
    .await
    .expect("open child engine");
    engine
        .update_settings(Settings {
            download_root: download_root.clone(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
            output_mode: Default::default(),
            max_concurrent_jobs: 2,
            max_concurrent_slides_per_job: 4,
            max_concurrent_requests: 8,
            listing_batch_pages: 10,
            proxy: Default::default(),
        })
        .await
        .expect("save child output template");
    let article_url = site_base
        .join(&format!("articles/{article_id}"))
        .expect("valid child Article URL");
    let submitted = submit_one_article(&engine, article_url.as_str()).await;
    let job = tokio::time::timeout(
        Duration::from_secs(15),
        wait_for_terminal(&engine, &submitted.id),
    )
    .await
    .expect("timed out waiting for the child Article download");

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert!(job.error.is_none());
    let saved = download_root.join(article_id.to_string()).join("001.webp");
    let bytes =
        std::fs::read(&saved).unwrap_or_else(|error| panic!("read {}: {error}", saved.display()));
    assert_eq!(
        bytes.as_slice(),
        VALID_WEBP,
        "the downloaded Slide bytes must be identical"
    );
    println!(
        "PROXY_CHILD_OK case={case} article={article_id} bytes={}",
        bytes.len()
    );
}

struct ChildRun {
    status: ExitStatus,
    stdout: String,
    stderr: String,
}

fn read_pipe(mut pipe: impl Read) -> Vec<u8> {
    let mut bytes = Vec::new();
    let _ = pipe.read_to_end(&mut bytes);
    bytes
}

/// Spawns this same test binary with an exact test name and a marker variable,
/// applying `HTTP_PROXY` only to the child. Inherited proxy/non-proxy variables
/// are removed so the developer's environment cannot change the result.
async fn run_proxy_child(
    case: &str,
    proxy: &ProxyRecorder,
    site: &TestSite,
    downloads: &Path,
    article_id: u64,
) -> ChildRun {
    let mut command = Command::new(std::env::current_exe().expect("current test executable"));
    command.args([
        "--exact",
        CHILD_TEST_NAME,
        "--nocapture",
        "--test-threads=1",
        "--color",
        "never",
    ]);
    for name in [
        "NO_PROXY",
        "no_proxy",
        "ALL_PROXY",
        "all_proxy",
        "http_proxy",
        "HTTPS_PROXY",
        "https_proxy",
    ] {
        command.env_remove(name);
    }
    command.env("HTTP_PROXY", proxy.url().to_string());
    command.env(CHILD_MARKER, case);
    command.env(CHILD_SITE_BASE, site.base_url().to_string());
    command.env(CHILD_DOWNLOAD_ROOT, downloads);
    command.env(CHILD_ARTICLE_ID, article_id.to_string());
    command.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child: Child = command
        .spawn()
        .unwrap_or_else(|error| panic!("could not spawn proxy child for {case}: {error}"));
    let stdout_pipe = child.stdout.take().expect("child stdout pipe");
    let stderr_pipe = child.stderr.take().expect("child stderr pipe");
    let stdout_reader = std::thread::spawn(move || read_pipe(stdout_pipe));
    let stderr_reader = std::thread::spawn(move || read_pipe(stderr_pipe));

    let deadline = tokio::time::Instant::now() + CHILD_TIMEOUT;
    let status = loop {
        match child.try_wait().expect("wait for proxy child") {
            Some(status) => break status,
            None => {
                if tokio::time::Instant::now() >= deadline {
                    let kill_result = child.kill();
                    let wait_result = child.wait();
                    let stdout = stdout_reader.join().unwrap_or_default();
                    let stderr = stderr_reader.join().unwrap_or_default();
                    panic!(
                        "proxy child {case} timed out after {CHILD_TIMEOUT:?} (kill={kill_result:?}, wait={wait_result:?})\n--- child stdout ---\n{}\n--- child stderr ---\n{}",
                        String::from_utf8_lossy(&stdout),
                        String::from_utf8_lossy(&stderr),
                    );
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    let stdout = stdout_reader.join().unwrap_or_default();
    let stderr = stderr_reader.join().unwrap_or_default();
    ChildRun {
        status,
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
    }
}

/// A failed or hung child fails the parent with its captured output. A child
/// that runs zero tests (for example after a test rename) also fails.
fn assert_child_ran_and_passed(run: &ChildRun, case: &str) {
    let ran_one = run
        .stdout
        .lines()
        .any(|line| line.trim() == "running 1 test");
    let passed_one = run
        .stdout
        .lines()
        .any(|line| line.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"));
    assert!(
        run.status.success() && ran_one && passed_one,
        "proxy child `{case}` must run and pass exactly one test (status={:?})\n--- child stdout ---\n{}\n--- child stderr ---\n{}",
        run.status,
        run.stdout,
        run.stderr,
    );
}

async fn prepare_proxy_case(
    article_id: u64,
) -> (ProxyRecorder, TestSite, tempfile::TempDir, String) {
    let proxy = ProxyRecorder::start().await;
    let site = TestSite::start().await;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![site.url(&slide_path)];
    site.publish(&article);
    let downloads = tempfile::tempdir().expect("create child download root");
    (proxy, site, downloads, slide_path)
}

fn assert_saved_slide(download_root: &Path, article_id: u64) {
    let path = download_root.join(article_id.to_string()).join("001.webp");
    let bytes =
        std::fs::read(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    assert_eq!(
        bytes.as_slice(),
        VALID_WEBP,
        "Slide bytes must be identical in {}",
        path.display()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn loopback_only_transport_ignores_http_proxy() {
    let article_id = 9_200_001;
    let (proxy, site, downloads, slide_path) = prepare_proxy_case(article_id).await;
    let run = run_proxy_child("loopback", &proxy, &site, downloads.path(), article_id).await;

    assert_child_ran_and_passed(&run, "loopback");
    assert!(
        proxy.request_targets().is_empty(),
        "loopback-only transport must ignore HTTP_PROXY; proxy saw {:?}\n--- child stdout ---\n{}",
        proxy.request_targets(),
        run.stdout
    );
    assert_eq!(
        site.request_paths(),
        vec![
            format!("/articles/{article_id}"),
            format!("/viewer?articleId={article_id}&page=1"),
            slide_path,
        ],
        "the fixture must receive the Article, viewer and Slide directly"
    );
    assert_saved_slide(downloads.path(), article_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn normal_transport_still_uses_http_proxy() {
    let article_id = 9_200_002;
    let (proxy, site, downloads, slide_path) = prepare_proxy_case(article_id).await;
    let run = run_proxy_child("normal", &proxy, &site, downloads.path(), article_id).await;

    assert_child_ran_and_passed(&run, "normal");
    let targets = proxy.request_targets();
    assert!(
        targets.iter().any(|target| target.ends_with(&slide_path)),
        "normal transport must pick up HTTP_PROXY; proxy saw {targets:?}\n--- child stdout ---\n{}",
        run.stdout
    );
    assert_eq!(
        targets.len(),
        3,
        "Article, viewer and Slide must all go through the proxy: {targets:?}"
    );
    assert_eq!(
        site.request_paths().len(),
        3,
        "the proxy must forward all three requests to the fixture"
    );
    assert_saved_slide(downloads.path(), article_id);
}
