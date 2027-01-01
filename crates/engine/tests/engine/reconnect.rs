//! 끊긴 다시 쓰는 연결 뒤에도 Listing과 Download Job이 사용자 조작 없이
//! 이어지는지 로컬 HTTP/1.1 서버와 실제 엔진으로 확인한다.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hentaipaw_engine::{
    DownloaderEngine, EngineConfig, JobProgress, JobStatus, ReqwestSiteTransport, RetryPolicy,
    SiteOrigin, Url,
};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

use crate::support::{
    open_test_engine, submit_one_article, wait_for_terminal, TestArticle, TestClearanceProvider,
    VALID_WEBP,
};

const HOME_FIXTURE: &str = include_str!("../../../../fixtures/hentaipaw/listing-home.html");

#[derive(Clone, Debug)]
struct Recorded {
    connection: usize,
    path: String,
}

struct ReconnectSite {
    base: Url,
    requests: Arc<Mutex<Vec<Recorded>>>,
    closed: Arc<AtomicUsize>,
    connections: Arc<AtomicUsize>,
    task: JoinHandle<()>,
}

impl Drop for ReconnectSite {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl ReconnectSite {
    /// 첫 연결의 `close_on_first_connection`번째 요청은 응답 없이 연결을 끊는다.
    /// 그 밖의 요청은 모두 keep-alive로 응답한다.
    async fn start(
        close_on_first_connection: usize,
        build_routes: impl FnOnce(u16) -> HashMap<String, (String, Vec<u8>)>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("재연결 시험 서버를 연다");
        let address = listener.local_addr().expect("재연결 시험 주소");
        let routes = Arc::new(build_routes(address.port()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let closed = Arc::new(AtomicUsize::new(0));
        let connections = Arc::new(AtomicUsize::new(0));
        let task = {
            let requests = Arc::clone(&requests);
            let closed = Arc::clone(&closed);
            let connections = Arc::clone(&connections);
            tokio::spawn(async move {
                loop {
                    let Ok((mut stream, _)) = listener.accept().await else {
                        break;
                    };
                    let connection = connections.fetch_add(1, Ordering::SeqCst) + 1;
                    let requests = Arc::clone(&requests);
                    let closed = Arc::clone(&closed);
                    let routes = Arc::clone(&routes);
                    tokio::spawn(async move {
                        let mut buffer = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let mut served = 0usize;
                        loop {
                            let head = loop {
                                if let Some(position) =
                                    buffer.windows(4).position(|window| window == b"\r\n\r\n")
                                {
                                    let head =
                                        String::from_utf8_lossy(&buffer[..position]).into_owned();
                                    buffer.drain(..position + 4);
                                    break head;
                                }
                                match stream.read(&mut chunk).await {
                                    Ok(0) | Err(_) => return,
                                    Ok(read) => buffer.extend_from_slice(&chunk[..read]),
                                }
                            };
                            let path = head
                                .lines()
                                .next()
                                .and_then(|line| line.split_whitespace().nth(1))
                                .unwrap_or("/")
                                .to_string();
                            served += 1;
                            requests.lock().expect("요청 기록 잠금").push(Recorded {
                                connection,
                                path: path.clone(),
                            });
                            if connection == 1 && served == close_on_first_connection {
                                closed.fetch_add(1, Ordering::SeqCst);
                                return;
                            }
                            let Some((content_type, body)) = routes.get(&path) else {
                                let _ = stream
                                    .write_all(
                                        b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n",
                                    )
                                    .await;
                                continue;
                            };
                            let head = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\r\n",
                                body.len()
                            );
                            let mut response = head.into_bytes();
                            response.extend_from_slice(body);
                            if stream.write_all(&response).await.is_err() {
                                return;
                            }
                            let _ = stream.flush().await;
                        }
                    });
                }
            })
        };
        Self {
            base: Url::parse(&format!("http://127.0.0.1:{}/", address.port()))
                .expect("유효한 재연결 기본 URL"),
            requests,
            closed,
            connections,
            task,
        }
    }

    fn url(&self, path: &str) -> Url {
        self.base.join(path).expect("유효한 재연결 경로")
    }

    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().expect("요청 기록 잠금").clone()
    }
}

struct ReconnectHarness {
    engine: DownloaderEngine,
    site: ReconnectSite,
    _temp: TempDir,
}

impl ReconnectHarness {
    async fn start(site: ReconnectSite) -> Self {
        let temp = tempfile::tempdir().expect("재연결 시험 루트를 만든다");
        let origin = SiteOrigin::from_url(&site.base).expect("유효한 재연결 출처");
        let transport = Arc::new(
            ReqwestSiteTransport::with_policy(
                origin,
                Duration::from_secs(10),
                RetryPolicy {
                    response_retry_initial_delay: Duration::from_millis(10),
                    rate_limit_retry_initial_delay: Duration::from_millis(10),
                    attempt_timeout: Duration::from_secs(2),
                    ..RetryPolicy::default()
                },
            )
            .expect("재연결 전송을 만든다"),
        );
        let config = EngineConfig::new(site.base.clone(), temp.path().join("downloads"))
            .expect("유효한 재연결 엔진 설정");
        let engine = open_test_engine(
            config,
            temp.path().join("data"),
            transport,
            TestClearanceProvider::new(),
        )
        .await
        .expect("재연결 엔진을 연다");
        Self {
            engine,
            site,
            _temp: temp,
        }
    }
}

fn html_routes(path: &str, html: String) -> HashMap<String, (String, Vec<u8>)> {
    let mut routes = HashMap::new();
    routes.insert(
        path.to_string(),
        ("text/html; charset=utf-8".to_string(), html.into_bytes()),
    );
    routes
}

/// Listing 한 건이 끊긴 다시 쓰는 연결 뒤에도 사용자 조작 없이 끝난다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listing_completes_after_a_reused_connection_cut() {
    let site = ReconnectSite::start(2, |_| html_routes("/?page=1", HOME_FIXTURE.to_string())).await;
    let harness = ReconnectHarness::start(site).await;
    let url = harness.site.url("/?page=1").to_string();
    let prime = harness
        .engine
        .load_listing(&url, "prime-listing", None)
        .await
        .expect("첫 Listing 요청이 풀 연결을 만들어야 한다");
    assert!(!prime.candidates.is_empty());
    let page = harness
        .engine
        .load_listing(&url, "reconnect-listing", None)
        .await
        .expect("다시 쓰는 연결이 끊긴 뒤에도 Listing 요청은 끝나야 한다");
    assert_eq!(page.kind, prime.kind);
    assert_eq!(page.candidates.len(), prime.candidates.len());
    assert_eq!(harness.site.closed.load(Ordering::SeqCst), 1);
    assert_eq!(
        harness
            .site
            .requests()
            .iter()
            .filter(|request| request.path == "/?page=1")
            .count(),
        3,
        "준비 요청, 끊긴 요청, 새 연결로 다시 보낸 요청"
    );
    assert!(
        harness.site.connections.load(Ordering::SeqCst) >= 2,
        "다시 보내기는 새 연결을 써야 한다"
    );
    harness.engine.shutdown().await;
}

/// Download Job 한 건이 끊긴 다시 쓰는 연결 뒤에도 사용자 조작 없이 끝난다.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_job_completes_after_a_reused_connection_cut() {
    let article_id = 9_936_001u64;
    let site = ReconnectSite::start(2, |port| {
        let mut article = TestArticle::new(article_id);
        article.slide_urls = vec![format!("http://127.0.0.1:{port}/cdn/{article_id}/1.webp")];
        let mut routes = HashMap::new();
        routes.insert(
            format!("/articles/{article_id}"),
            (
                "text/html; charset=utf-8".to_string(),
                article.article_html().into_bytes(),
            ),
        );
        routes.insert(
            format!("/viewer?articleId={article_id}&page=1"),
            (
                "text/html; charset=utf-8".to_string(),
                article.viewer_html().into_bytes(),
            ),
        );
        routes.insert(
            format!("/covers/{article_id}.webp"),
            ("image/webp".to_string(), VALID_WEBP.to_vec()),
        );
        routes.insert(
            format!("/cdn/{article_id}/1.webp"),
            ("image/webp".to_string(), VALID_WEBP.to_vec()),
        );
        routes
    })
    .await;
    let harness = ReconnectHarness::start(site).await;
    let article_url = harness
        .site
        .url(&format!("/articles/{article_id}"))
        .to_string();
    let submitted = submit_one_article(&harness.engine, &article_url).await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "작업이 완료되어야 한다: {:?}",
        completed.error
    );
    assert_eq!(
        completed.progress,
        JobProgress {
            completed: 1,
            total: Some(1),
            bytes_per_second: None,
        }
    );
    assert_eq!(harness.site.closed.load(Ordering::SeqCst), 1);
    assert!(
        harness.site.connections.load(Ordering::SeqCst) >= 2,
        "Download Job은 새 연결로 다시 보내야 한다"
    );
    let requests = harness.site.requests();
    assert!(
        requests.iter().any(|request| request.connection >= 2),
        "끊긴 요청은 새 연결로 다시 보내져야 한다: {requests:?}"
    );
    harness.engine.shutdown().await;
}
