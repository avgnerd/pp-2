//! viewer 문서 Flight 디코더의 통합 테스트.
//!
//! 실제 `DownloaderEngine` 과 로컬 HTTP 서버를 통해 **Slide Sequence** 가
//! 얼마나 정확히, 어떤 순서로 내려받아지는지 본다. 행 프레이밍과 참조 문법의
//! 조합이 많은 경계는 `viewer` 모듈 안 단위 테스트가 맡는다.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use hentaipaw_engine::{
    DownloadJob, DownloaderEngine, EngineConfig, ErrorCode, FetchOutcome, JobStatus,
    ReqwestSiteTransport, ResourceKind, Settings, SiteOrigin, SiteRequest, SiteTransport,
    TransportError, Url,
};

use crate::support::{
    list_dir_sorted, open_test_engine, save_slide_limit, submit_one_article, wait_for_terminal,
    EngineHarness, TestArticle, TestClearanceProvider, TestResponse, TestSite, VALID_WEBP,
};

const FIXTURE_ARTICLE_ID: u64 = 9_000_001;
const FIXTURE_VIEWER: &str = include_str!("../../../../fixtures/hentaipaw/viewer.html");
const FIXTURE_ARTICLE: &str = include_str!("../../../../fixtures/hentaipaw/article.html");
const FIXTURE_SLIDES: [&str; 7] = [
    "https://cdn.imagedeliveries.com/9000001/a74a9fe051a5531d93fb5e9c44f0592466ea88cc/1.webp",
    "https://cdn.imagedeliveries.com/9000001/0da474d6ab1adda2fffa629db0b933475a41d8e3/2.webp",
    "https://cdn.imagedeliveries.com/9000001/4e02f0e25b7a0636f89fda3077feb90fdfa191a4/3.webp",
    "https://cdn.imagedeliveries.com/9000001/15c1501264347fbc446c07d6fdc70ba5e528e558/4.webp",
    "https://cdn.imagedeliveries.com/9000001/f104c7d2f6344f17c5df40c3511de5b332a5baee/5.webp",
    "https://cdn.imagedeliveries.com/9000001/7f7d5b9825360b13377b7f7be183e1d3f9b141f3/6.webp",
    "https://cdn.imagedeliveries.com/9000001/5607a0d63a6a194296dea02735f0c353856a3207/7.webp",
];
const BOOTSTRAP_SCRIPTS: &str =
    "<script>(self.__next_f=self.__next_f||[]).push([0]);self.__next_f.push([2,null])</script>";

#[derive(Clone, Copy)]
enum FlightChunk<'a> {
    Text(&'a str),
    Binary(&'a [u8]),
}

/// Next.js `htmlEscapeJsonString` 처럼 JSON 문자열 리터럴을 HTML 스크립트에
/// 안전하게 넣고, 비ASCII 문자도 `\uXXXX` 로 적는다. 테스트가 HTML 단계의
/// 유니코드 이스케이프와 T 행 바이트 길이를 함께 검증할 수 있게 한다.
fn json_string_for_script(value: &str) -> String {
    let serialized = serde_json::to_string(value).expect("JSON string literal");
    let mut escaped = String::with_capacity(serialized.len());
    for character in serialized.chars() {
        match character {
            '&' => escaped.push_str("\\u0026"),
            '<' => escaped.push_str("\\u003c"),
            '>' => escaped.push_str("\\u003e"),
            '\u{2028}' => escaped.push_str("\\u2028"),
            '\u{2029}' => escaped.push_str("\\u2029"),
            character if character.is_ascii() => escaped.push(character),
            character => {
                let mut units = [0u16; 2];
                for unit in character.encode_utf16(&mut units).iter() {
                    escaped.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
    }
    escaped
}

fn viewer_document(chunks: &[FlightChunk<'_>]) -> String {
    let mut html = String::from(
        "<!DOCTYPE html><html><head><title>Viewer - HentaiPaw</title></head><body><div id=\"viewer\"></div>",
    );
    html.push_str(BOOTSTRAP_SCRIPTS);
    for chunk in chunks {
        let (kind, payload) = match chunk {
            FlightChunk::Text(text) => (1, json_string_for_script(text)),
            FlightChunk::Binary(bytes) => (
                3,
                json_string_for_script(&base64::engine::general_purpose::STANDARD.encode(bytes)),
            ),
        };
        html.push_str(&format!(
            "<script>self.__next_f.push([{kind},{payload}])</script>"
        ));
    }
    html.push_str("</body></html>");
    html
}

fn t_row(id: u64, text: &str) -> String {
    format!("{:x}:T{:x},{}", id, text.len(), text)
}

fn article_json(article_id: u64, slide_urls: &[String]) -> String {
    let slides = slide_urls
        .iter()
        .map(|url| serde_json::json!({"src": url}))
        .collect::<Vec<_>>();
    serde_json::json!({
        "articleId": article_id.to_string(),
        "slides": slides,
        "startingPage": 0,
    })
    .to_string()
}

fn slide_body(index: usize) -> Vec<u8> {
    let mut body = VALID_WEBP.to_vec();
    body.extend_from_slice(format!("flight-slide-{index}").as_bytes());
    body
}

fn expected_filenames(count: usize) -> Vec<String> {
    let width = count.to_string().len().max(3);
    (1..=count)
        .map(|position| format!("{position:0width$}.webp"))
        .collect()
}

async fn run_viewer<F>(
    article_id: u64,
    slide_paths: &[&str],
    build_viewer: F,
) -> (EngineHarness, DownloadJob)
where
    F: FnOnce(&[String]) -> String,
{
    let harness = EngineHarness::start().await;
    let slide_urls = slide_paths
        .iter()
        .map(|path| harness.site.url(path))
        .collect::<Vec<_>>();
    let mut served = HashSet::new();
    for (index, path) in slide_paths.iter().enumerate() {
        if served.insert(*path) {
            harness
                .site
                .serve(path, TestResponse::bytes(slide_body(index)));
        }
    }
    let mut article = TestArticle::new(article_id);
    article.slide_urls = slide_urls.clone();
    harness
        .site
        .serve_html(&format!("/articles/{article_id}"), article.article_html());
    harness.site.serve_html(
        &format!("/viewer?articleId={article_id}&page=1"),
        build_viewer(&slide_urls),
    );
    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    (harness, job)
}

async fn run_viewer_document(article_id: u64, viewer_html: String) -> (EngineHarness, DownloadJob) {
    let harness = EngineHarness::start().await;
    let article = TestArticle::new(article_id);
    harness
        .site
        .serve_html(&format!("/articles/{article_id}"), article.article_html());
    harness.site.serve_html(
        &format!("/viewer?articleId={article_id}&page=1"),
        viewer_html,
    );
    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    (harness, job)
}

fn assert_requested_slides(harness: &EngineHarness, article_id: u64, slide_paths: &[&str]) {
    let documents = [
        format!("/articles/{article_id}"),
        format!("/viewer?articleId={article_id}&page=1"),
    ];
    let requests = harness.site.request_paths();
    assert_eq!(
        requests.len(),
        documents.len() + slide_paths.len(),
        "unexpected requests: {requests:?}"
    );
    assert_eq!(
        &requests[..documents.len()],
        &documents,
        "documents must be requested in order"
    );
    let mut expected = slide_paths
        .iter()
        .map(|path| (*path).to_string())
        .collect::<Vec<_>>();
    let mut actual = requests[documents.len()..].to_vec();
    expected.sort();
    actual.sort();
    assert_eq!(
        actual, expected,
        "Slide requests must contain every Slide the same number of times"
    );
}

async fn wait_for_request(site: &TestSite, expected: &str) {
    // 3만 장이 넘는 문서는 첫 요청 전에 목록을 DB에 기록하므로 느린 디스크에서 오래 걸린다.
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if site.request_paths().iter().any(|path| path == expected) {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "제한 시간 안에 시험 서버가 {expected} 요청을 받지 못했다: {:?}",
            site.request_paths()
        );
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

/// 지정한 바이트 길이가 되도록 로컬 CDN 경로와 URL을 만든다.
fn slide_source_of_length(
    harness: &EngineHarness,
    article_id: u64,
    source_len: usize,
) -> (String, String) {
    let origin_len = harness.site.base_url().as_str().trim_end_matches('/').len();
    let prefix = format!("/cdn/{article_id}/");
    let suffix = ".webp";
    let padding_len = source_len - origin_len - prefix.len() - suffix.len();
    assert!(
        padding_len > 0,
        "src 길이 {source_len}바이트로는 로컬 경로를 채울 수 없다"
    );
    let path = format!("{prefix}{}{suffix}", "s".repeat(padding_len));
    let url = harness.site.url(&path);
    assert_eq!(url.len(), source_len, "채운 Slide src 길이");
    (path, url)
}

fn read_saved_files(_harness: &EngineHarness, job: &DownloadJob) -> Vec<(String, Vec<u8>)> {
    let folder = job.output_folder.as_ref().expect("output folder");
    list_dir_sorted(folder)
        .into_iter()
        // 이 파일의 시험은 Flight 해석 결과로 저장된 Slide만 확인한다.
        // Metadata Sidecar는 sidecars.rs 시험이 확인한다.
        .filter(|name| name != "ComicInfo.xml" && name != "info.json")
        .map(|name| {
            let bytes = std::fs::read(folder.join(&name)).expect("read saved Slide");
            (name, bytes)
        })
        .collect()
}

fn assert_layout_changed(
    harness: &EngineHarness,
    job: &DownloadJob,
    expected_slide_index: Option<u32>,
) {
    assert_eq!(
        job.status,
        JobStatus::Failed,
        "expected SiteLayoutChanged, got {:?}",
        job.status
    );
    let error = job.error.as_ref().expect("explicit layout failure");
    assert_eq!(error.code, ErrorCode::SiteLayoutChanged, "{error:?}");
    assert_eq!(error.slide_index, expected_slide_index, "{error:?}");
    assert_eq!(error.status, None, "{error:?}");
    assert_eq!(error.path, None, "{error:?}");
    assert_eq!(error.retry_after_seconds, None, "{error:?}");
    assert!(
        error.message.contains("Slide Sequence"),
        "message should name the Slide Sequence: {}",
        error.message
    );
    assert!(job.output_folder.is_none());
    assert_eq!(job.progress.completed, 0);
    assert_eq!(job.progress.total, None);
    assert_eq!(
        harness.site.request_paths(),
        vec![
            format!("/articles/{}", job.article_id),
            format!("/viewer?articleId={}&page=1", job.article_id),
        ],
        "a layout failure must not request any Slide"
    );
    assert!(
        !harness.download_root().exists(),
        "a layout failure must not create the output folder"
    );
}

/// 실제 fixture 의 Slide URL 을 로컬 HTTP 서버로만 돌린다. fixture 안의
/// `cdn.imagedeliveries.com` 호스트는 이 테스트 전용 어댑터가 로컬 주소로
/// 바꾸며, 다른 외부 호스트는 거부한다. 실제 사이트에는 접속하지 않는다.
struct LocalFixtureEngine {
    site: TestSite,
    engine: DownloaderEngine,
    temp: tempfile::TempDir,
}

struct LocalCdnTransport {
    inner: ReqwestSiteTransport,
    local_base: Url,
}

impl LocalCdnTransport {
    /// fixture의 Slide 호스트를 로컬 시험 서버로 바꾼다.
    fn localize(&self, request: SiteRequest) -> Result<SiteRequest, TransportError> {
        if request.kind != ResourceKind::Slide {
            return Ok(request);
        }
        if request.url.host_str() != Some("cdn.imagedeliveries.com") {
            return Err(TransportError::UnexpectedContent(format!(
                "fixture test refused a non-fixture Slide host: {}",
                request.url
            )));
        }
        let mut local = request.url;
        let host = self
            .local_base
            .host_str()
            .expect("loopback base host")
            .to_owned();
        local
            .set_scheme("http")
            .expect("rewrite fixture Slide scheme");
        local
            .set_host(Some(&host))
            .expect("rewrite fixture Slide host");
        local
            .set_port(self.local_base.port())
            .expect("rewrite fixture Slide port");
        Ok(SiteRequest {
            url: local,
            kind: request.kind,
        })
    }
}

#[async_trait]
impl SiteTransport for LocalCdnTransport {
    async fn fetch(&self, request: SiteRequest) -> FetchOutcome {
        match self.localize(request) {
            Ok(request) => self.inner.fetch(request).await,
            Err(error) => FetchOutcome {
                generation: self.inner.session_generation(),
                result: Err(error),
            },
        }
    }

    fn response_retry_delay(
        &self,
        retry_index: usize,
        error: &TransportError,
    ) -> Option<std::time::Duration> {
        self.inner.response_retry_delay(retry_index, error)
    }

    fn session_generation(&self) -> u64 {
        self.inner.session_generation()
    }

    fn session_changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.session_changes()
    }

    fn connection_probe_interval(&self) -> std::time::Duration {
        self.inner.connection_probe_interval()
    }

    async fn probe(&self, request: SiteRequest) -> bool {
        match self.localize(request) {
            Ok(request) => self.inner.probe(request).await,
            Err(_) => false,
        }
    }
}

impl LocalFixtureEngine {
    async fn start(article_html: &str, viewer_html: &str) -> Self {
        let site = TestSite::start().await;
        for (index, url) in FIXTURE_SLIDES.iter().enumerate() {
            let parsed = Url::parse(url).expect("fixture Slide URL");
            let mut route = parsed.path().to_string();
            if let Some(query) = parsed.query() {
                route.push('?');
                route.push_str(query);
            }
            site.serve(&route, TestResponse::bytes(slide_body(index)));
        }
        site.serve_html(&format!("/articles/{FIXTURE_ARTICLE_ID}"), article_html);
        site.serve_html(
            &format!("/viewer?articleId={FIXTURE_ARTICLE_ID}&page=1"),
            viewer_html,
        );
        let temp = tempfile::tempdir().expect("create fixture temp root");
        let transport = Arc::new(LocalCdnTransport {
            inner: ReqwestSiteTransport::loopback_only(
                SiteOrigin::from_url(site.base_url()).expect("TestSite URL is an http origin"),
            )
            .expect("build loopback transport"),
            local_base: site.base_url().clone(),
        });
        let config = EngineConfig::new(site.base_url().clone(), temp.path().join("downloads"))
            .expect("fixture engine config");
        let engine = open_test_engine(
            config,
            temp.path().join("data"),
            transport,
            TestClearanceProvider::new(),
        )
        .await
        .expect("open fixture engine");
        engine
            .update_settings(Settings {
                download_root: temp.path().join("downloads"),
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
            .expect("save fixture output template");
        Self { site, engine, temp }
    }

    fn download_root(&self) -> PathBuf {
        self.temp.path().join("downloads")
    }
}

#[tokio::test]
async fn decodes_the_sanitized_real_viewer_fixture_end_to_end() {
    let run = LocalFixtureEngine::start(FIXTURE_ARTICLE, FIXTURE_VIEWER).await;
    // 요청 순서와 파일 이름을 정확히 확인하는 시험이라 한 번에 한 Slide만 받는다.
    save_slide_limit(&run.engine, 1).await;
    let submitted = submit_one_article(
        &run.engine,
        &run.site.url(&format!("/articles/{FIXTURE_ARTICLE_ID}")),
    )
    .await;
    let job = wait_for_terminal(&run.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.completed, 7);
    assert_eq!(job.progress.total, Some(7));
    let metadata = job.metadata.as_ref().expect("Article metadata");
    assert_eq!(metadata.article_id, FIXTURE_ARTICLE_ID);
    assert_eq!(metadata.title, "示例作品 31");

    let mut expected_requests = vec![
        format!("/articles/{FIXTURE_ARTICLE_ID}"),
        format!("/viewer?articleId={FIXTURE_ARTICLE_ID}&page=1"),
    ];
    expected_requests.extend(FIXTURE_SLIDES.iter().map(|url| {
        Url::parse(url)
            .expect("fixture Slide URL")
            .path()
            .to_string()
    }));
    assert_eq!(run.site.request_paths(), expected_requests);

    let folder = job.output_folder.as_ref().expect("output folder");
    assert_eq!(
        job.output_folder.as_deref(),
        Some(
            run.download_root()
                .join(FIXTURE_ARTICLE_ID.to_string())
                .as_path()
        )
    );
    let mut expected_listing = expected_filenames(7);
    expected_listing.extend(["ComicInfo.xml".to_string(), "info.json".to_string()]);
    assert_eq!(list_dir_sorted(folder), expected_listing);
    for (index, name) in expected_filenames(7).iter().enumerate() {
        assert_eq!(
            std::fs::read(folder.join(name)).expect("read fixture Slide"),
            slide_body(index),
            "Slide {} must be saved from the URL at position {}",
            index + 1,
            index + 1
        );
    }
    run.engine.shutdown().await;
}

#[tokio::test]
async fn reads_multiple_pushes_in_one_script_in_document_order_and_ignores_non_flight_scripts() {
    let article_id = 9_100_001;
    let paths = ["/cdn/9100001/a.webp", "/cdn/9100001/b.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let payload = format!("15:{}\n", article_json(article_id, urls));
        let char_count = payload.chars().count();
        let split = payload
            .char_indices()
            .nth(char_count / 2)
            .map(|(index, _)| index)
            .expect("payload midpoint");
        let (first, second) = payload.split_at(split);
        let first_literal = json_string_for_script(first);
        let second_literal = json_string_for_script(second);
        let mut html = String::from("<!DOCTYPE html><html><body><div id=\"viewer\"></div>");
        // __next_f 가 없는 스크립트는 특성이 있어도 Flight 스크립트가 아니다.
        html.push_str("<script type=\"text/plain\">not Flight</script>");
        html.push_str("<script src=\"/decoy.js\">other.push([1,\"ignored\"])</script>");
        html.push_str("<script nomodule>console.log(\"ignored\")</script>");
        // 앞뒤 공백은 허용하지만 스크립트 시작은 정확한 push 문법이어야 한다.
        html.push_str("<script>\n  (self.__next_f=self.__next_f||[]).push([0]);");
        html.push_str("self.__next_f.push([2,null]);");
        html.push_str(&format!("self.__next_f.push([1,{first_literal}]); "));
        html.push_str(&format!(
            "self.__next_f.push([1,{second_literal}])\n</script>"
        ));
        html.push_str("</body></html>");
        html
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(2));
    assert_requested_slides(&harness, article_id, &paths);
    assert_eq!(
        read_saved_files(&harness, &job)
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<_>>(),
        expected_filenames(2)
    );
    let files = read_saved_files(&harness, &job);
    assert_eq!(files[0].1, slide_body(0));
    assert_eq!(files[1].1, slide_body(1));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn accepts_a_trailing_semicolon_after_the_last_flight_push() {
    let article_id = 9_100_022;
    let paths = ["/cdn/9100022/trailing-semicolon.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let payload = format!("15:{}\n", article_json(article_id, urls));
        format!(
            concat!(
                "<!DOCTYPE html><html><body><div id=\"viewer\"></div>",
                "<script>(self.__next_f=self.__next_f||[]).push([0]);",
                "self.__next_f.push([2,null]);</script>",
                "<script>self.__next_f.push([1,{payload}]);</script>",
                "</body></html>",
            ),
            payload = json_string_for_script(&payload),
        )
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(1));
    assert_requested_slides(&harness, article_id, &paths);
    assert_eq!(read_saved_files(&harness, &job)[0].1, slide_body(0));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn does_not_drop_a_middle_text_envelope_when_its_push_has_odd_spacing() {
    let article_id = 9_100_023;
    let paths = ["/cdn/9100023/a.webp", "/cdn/9100023/ab.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let payload = format!("15:{}\n", article_json(article_id, &urls[1..]));
        let b_at = payload.find("ab.webp").expect("second Slide URL") + 1;
        let (before, rest) = payload.split_at(b_at);
        let (middle, after) = rest.split_at(1);
        assert_eq!(middle, "b");

        let mut html = String::from("<!DOCTYPE html><html><body><div id=\"viewer\"></div>");
        html.push_str(BOOTSTRAP_SCRIPTS);
        html.push_str(&format!(
            "<script>self.__next_f.push([1,{}])</script>",
            json_string_for_script(before)
        ));
        html.push_str(&format!(
            "<script>self.__next_f.push ([1,{}])</script>",
            json_string_for_script(middle)
        ));
        html.push_str(&format!(
            "<script>self.__next_f.push([1,{}])</script>",
            json_string_for_script(after)
        ));
        html.push_str("</body></html>");
        html
    })
    .await;

    assert_layout_changed(&harness, &job, None);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn rejects_attribute_free_scripts_that_mention_next_f_outside_the_push_grammar() {
    let article_id = 9_100_024;
    let paths = ["/cdn/9100024/real.webp"];
    let malformed_scripts = [
        (
            "space before call parenthesis",
            "self.__next_f.push ([1,\"x\"])",
        ),
        (
            "leading comment",
            "/* comment */ self.__next_f.push([1,\"x\"])",
        ),
        (
            "push-like text inside a JavaScript string",
            "const decoy = \"self.__next_f.push([1,\\\"x\\\"])\"",
        ),
        (
            "push after another statement",
            "other.push([1,\"ignored\"]); self.__next_f.push([1,\"x\"])",
        ),
    ];
    for (label, script) in malformed_scripts {
        let (harness, job) = run_viewer(article_id, &paths, |urls| {
            let payload = format!("15:{}\n", article_json(article_id, urls));
            format!(
                concat!(
                    "<!DOCTYPE html><html><body><div id=\"viewer\"></div>",
                    "{bootstrap}",
                    "<script>self.__next_f.push([1,{payload}])</script>",
                    "<script>{script}</script></body></html>",
                ),
                bootstrap = BOOTSTRAP_SCRIPTS,
                payload = json_string_for_script(&payload),
                script = script,
            )
        })
        .await;
        assert_eq!(
            job.status,
            JobStatus::Failed,
            "{label}: expected SiteLayoutChanged"
        );
        assert_layout_changed(&harness, &job, None);
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn accepts_attribute_free_and_nonce_only_flight_scripts() {
    let article_id = 9_100_025;
    let paths = ["/cdn/9100025/allowed-attributes.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let payload = format!("15:{}\n", article_json(article_id, urls));
        let (first, second) = payload.split_at(payload.len() / 2);
        format!(
            concat!(
                "<!DOCTYPE html><html><body><div id=\"viewer\"></div>",
                "<script nonce=\"bootstrap-nonce\">",
                "(self.__next_f=self.__next_f||[]).push([0]);",
                "self.__next_f.push([2,null])</script>",
                "<script>self.__next_f.push([1,{first}])</script>",
                "<script nonce=\"\">self.__next_f.push([1,{second}])</script>",
                "<script type=\"text/plain\">not Flight</script>",
                "<script src=\"/decoy.js\">plain browser script</script>",
                "<script nomodule>plain legacy script</script>",
                "</body></html>",
            ),
            first = json_string_for_script(first),
            second = json_string_for_script(second),
        )
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(1));
    assert_requested_slides(&harness, article_id, &paths);
    assert_eq!(read_saved_files(&harness, &job)[0].1, slide_body(0));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn rejects_scripts_with_attributes_that_contain_next_f() {
    let article_id = 9_100_026;
    let paths = ["/cdn/9100026/attributed-real.webp"];
    let disallowed_attributes = [
        ("type without parameters", " type=\"text/javascript\""),
        (
            "type with parameters",
            " type=\"text/javascript; charset=utf-8\"",
        ),
        (
            "application/javascript type",
            " type=\"application/javascript\"",
        ),
        ("module type", " type=\"module\""),
        ("text/plain type", " type=\"text/plain\""),
        ("src attribute", " src=\"/decoy.js\""),
        ("nomodule attribute", " nomodule"),
        ("nonce plus type", " nonce=\"abc\" type=\"text/javascript\""),
    ];
    for (label, attributes) in disallowed_attributes {
        let (harness, job) = run_viewer(article_id, &paths, |urls| {
            let payload = format!("15:{}\n", article_json(article_id, urls));
            format!(
                concat!(
                    "<!DOCTYPE html><html><body><div id=\"viewer\"></div>",
                    "{bootstrap}",
                    "<script>self.__next_f.push([1,{payload}])</script>",
                    "<script{attributes}>self.__next_f.push([1,\"\"])</script>",
                    "</body></html>",
                ),
                bootstrap = BOOTSTRAP_SCRIPTS,
                payload = json_string_for_script(&payload),
                attributes = attributes,
            )
        })
        .await;
        assert_eq!(
            job.status,
            JobStatus::Failed,
            "{label}: expected SiteLayoutChanged"
        );
        assert_layout_changed(&harness, &job, None);
        assert_eq!(
            harness.site.request_paths().len(),
            2,
            "{label}: rejecting the script must request no Slide"
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn rejects_type_parameters_before_a_typed_script_can_supply_a_slide() {
    let article_id = 9_100_033;
    let paths = ["/cdn/9100033/fake-from-typed-script.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let payload = format!("15:{}\n", article_json(article_id, urls));
        format!(
            concat!(
                "<!DOCTYPE html><html><body><div id=\"viewer\"></div>",
                "<script type=\"text/javascript; charset=utf-8\">",
                "(self.__next_f=self.__next_f||[]).push([0]);",
                "self.__next_f.push([2,null]);",
                "self.__next_f.push([1,{payload}])</script>",
                "</body></html>",
            ),
            payload = json_string_for_script(&payload),
        )
    })
    .await;

    assert_eq!(
        job.status,
        JobStatus::Failed,
        "a script with type parameters must not supply a Slide"
    );
    assert_layout_changed(&harness, &job, None);
    assert_eq!(
        harness.site.request_paths().len(),
        2,
        "the typed script's fake Slide must not be requested"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn decodes_mixed_text_and_binary_envelopes_in_document_order() {
    let article_id = 9_100_028;
    let paths = ["/cdn/9100028/mixed.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let text_row = t_row(0xa, &urls[0]);
        let article = serde_json::json!({
            "articleId": article_id.to_string(),
            "slides": [{"src": "$a"}],
        });
        let buffer = format!("{text_row}1:{article}\n");
        assert_eq!(&buffer[..1], "a");
        let tail_start = buffer.len() - 2;
        let chunks = [
            FlightChunk::Text(&buffer[..1]),
            FlightChunk::Binary(&buffer.as_bytes()[1..tail_start]),
            FlightChunk::Text(&buffer[tail_start..]),
        ];
        viewer_document(&chunks)
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(1));
    assert_requested_slides(&harness, article_id, &paths);
    assert_eq!(read_saved_files(&harness, &job)[0].1, slide_body(0));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn decodes_base64_envelopes_and_skips_binary_and_newline_rows_by_boundary() {
    let article_id = 9_100_002;
    let paths = ["/cdn/9100002/hangul.webp", "/cdn/9100002/emoji.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let mut buffer = Vec::new();
        let binary_tags = [
            "A", "O", "o", "b", "U", "S", "s", "L", "l", "G", "g", "M", "m", "V",
        ];
        for (index, tag) in binary_tags.iter().enumerate() {
            let mut payload = vec![0xff, 0x00, b'\n', b':'];
            payload.extend_from_slice(format!("{{\"articleId\":\"bad{index}\"}}\n").as_bytes());
            let id = 0x10 + index as u64;
            buffer.extend_from_slice(format!("{id:x}:{tag}{:x},", payload.len()).as_bytes());
            buffer.extend_from_slice(&payload);
        }
        // `b` 는 같은 스트림 id 로 여러 번 올 수 있다.
        buffer.extend_from_slice(b"1f:b3,abc1f:b3,def");
        let skipped_newline_rows = [
            (0x30u64, "I[1,[],\"default\"]"),
            (0x31, "HL[\"/style.css\",\"style\"]"),
            (0x32, "Enope"),
            (0x33, "N123"),
            (0x34, "Ddebug"),
            (0x35, "Jinfo"),
            (0x36, "Wconsole"),
            (0x37, "R"),
            (0x38, "r"),
            (0x39, "X"),
            (0x3a, "x"),
            (0x3b, "C"),
        ];
        for (id, payload) in skipped_newline_rows {
            buffer.extend_from_slice(format!("{id:x}:{payload}\n").as_bytes());
        }
        // newline 태그로 소비되는 대문자·`#`·`r`·`x` 행은 모델이 아니므로
        // 모두 건너뛴다. B/# 행에 같은 articleId 를 둬 잘못 읽으면 모호성이 난다.
        buffer.extend_from_slice(
            format!(
                concat!(
                    "40:B{{\"articleId\":\"{article_id}\",",
                    "\"slides\":[{{\"src\":\"https://cdn.example/ignored.webp\"}}]}}\n",
                    "41:#{{\"articleId\":\"{article_id}\",\"slides\":[]}}\n",
                    "42:r\n43:x\n",
                ),
                article_id = article_id,
            )
            .as_bytes(),
        );

        // 멀티바이트가 든 T 행. 길이는 문자 수가 아니라 UTF-8 바이트 수다.
        let t_id = 0x1a;
        let t_text = "멀티바이트 😀 T 본문";
        buffer.extend_from_slice(format!("{t_id:x}:T{:x},", t_text.len()).as_bytes());
        let t_start = buffer.len();
        buffer.extend_from_slice(t_text.as_bytes());

        let hangul = "멀티".as_bytes();
        let multibyte_split = t_start
            + buffer[t_start..]
                .windows(hangul.len())
                .position(|window| window == hangul)
                .expect("multibyte T text")
            + 1;
        let t_header_split = t_start - 3;

        // Article 은 실제처럼 newline 종료 JSON 모델 행에 둔다.
        let model_id = 0x20;
        buffer.extend_from_slice(format!("{model_id:x}:").as_bytes());
        let model_start = buffer.len();
        buffer.extend_from_slice(article_json(article_id, urls).as_bytes());
        buffer.push(b'\n');

        let slide_start = model_start
            + buffer[model_start..]
                .windows(b"hangul.webp".len())
                .position(|window| window == b"hangul.webp")
                .expect("first Slide URL in model row")
            - 8;
        let mut splits = vec![
            5,
            multibyte_split,
            t_header_split,
            t_start,
            model_start,
            slide_start,
            buffer.len() - 1,
        ];
        splits.sort_unstable();
        splits.dedup();

        let mut chunks: Vec<FlightChunk<'_>> = Vec::new();
        let mut previous = 0usize;
        for split in splits {
            chunks.push(FlightChunk::Binary(&buffer[previous..split]));
            previous = split;
        }
        chunks.push(FlightChunk::Binary(&buffer[previous..]));
        viewer_document(&chunks)
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(2));
    let requests = harness.site.request_paths();
    assert_eq!(requests.len(), 4);
    assert_eq!(requests[0], format!("/articles/{article_id}"));
    assert_eq!(
        requests[1],
        format!("/viewer?articleId={article_id}&page=1")
    );
    let mut actual_slides = requests[2..].to_vec();
    actual_slides.sort();
    let mut expected_slides = paths
        .iter()
        .map(|path| {
            let expected = harness.site.url(path);
            let expected = Url::parse(&expected).expect("local Slide URL");
            expected.path().to_string()
        })
        .collect::<Vec<_>>();
    expected_slides.sort();
    assert_eq!(
        actual_slides, expected_slides,
        "Slide requests may arrive in any order"
    );
    let files = read_saved_files(&harness, &job);
    assert_eq!(
        files
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec!["001.webp", "002.webp"]
    );
    assert_eq!(files[0].1, slide_body(0));
    assert_eq!(files[1].1, slide_body(1));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn resolves_plain_lazy_promise_and_path_references() {
    let article_id = 9_100_003;
    let paths = [
        "/cdn/9100003/a.webp",
        "/cdn/9100003/b.webp",
        "/cdn/9100003/c.webp",
        "/cdn/9100003/d.webp",
    ];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        // articleId 와 첫 Slide URL 은 T 글 행에서 온다. T 행은 참조로 읽을 때도
        // 언제나 글자이며, 다음 행은 그 payload 바로 뒤에 LF 없이 이어진다.
        let t_article_id = t_row(0x2, &article_id.to_string());
        let t_first_url = t_row(0x8, &urls[0]);
        let rows = format!(
            concat!(
                "1:{{\"articleId\":\"$2\",\"slides\":\"$3:items\"}}\n",
                "{t_article_id}",
                "3:{{\"items\":[\"$4\",\"$@5\",\"$L6\",\"$7:items:0\"],\"unused\":\"$dead\"}}\n",
                "4:{{\"src\":\"$8\"}}\n",
                "5:{{\"src\":\"$9\"}}\n",
                "6:{{\"src\":\"$a\"}}\n",
                "7:{{\"items\":[{{\"src\":\"$b\"}}]}}\n",
                "{t_first_url}",
                "9:{url1}\n",
                "a:{url2}\n",
                "b:{url3}\n",
            ),
            t_article_id = t_article_id,
            t_first_url = t_first_url,
            url1 = serde_json::to_string(&urls[1]).expect("JSON url 1"),
            url2 = serde_json::to_string(&urls[2]).expect("JSON url 2"),
            url3 = serde_json::to_string(&urls[3]).expect("JSON url 3"),
        );
        viewer_document(&[FlightChunk::Text(&rows)])
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(4));
    assert_requested_slides(&harness, article_id, &paths);
    let files = read_saved_files(&harness, &job);
    assert_eq!(
        files
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec!["001.webp", "002.webp", "003.webp", "004.webp"]
    );
    for (index, (_, bytes)) in files.iter().enumerate() {
        assert_eq!(bytes, &slide_body(index));
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn json_looking_t_text_is_not_an_article_candidate() {
    let article_id = 9_100_020;
    let article_text = serde_json::json!({
        "articleId": article_id.to_string(),
        "slides": [{"src": "https://cdn.example/from-t-text.webp"}],
    })
    .to_string();
    let viewer_html = viewer_document(&[FlightChunk::Text(&t_row(0x15, &article_text))]);
    let (harness, job) = run_viewer_document(article_id, viewer_html).await;

    assert_layout_changed(&harness, &job, None);
    assert!(
        job.error
            .as_ref()
            .expect("layout error")
            .message
            .contains("was not found"),
        "T text must not become an Article candidate"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn t_text_that_looks_like_a_reference_is_not_dereferenced() {
    let article_id = 9_100_032;
    let paths = ["/cdn/9100032/t-text-dollar.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let rows = format!(
            concat!(
                "1:{{\"articleId\":\"{article_id}\",\"slides\":[{{\"src\":\"$2\"}}]}}\n",
                "2:T2,$3",
                "3:T{url_len:x},{url}",
            ),
            article_id = article_id,
            url_len = urls[0].len(),
            url = urls[0],
        );
        viewer_document(&[FlightChunk::Text(&rows)])
    })
    .await;

    assert_layout_changed(&harness, &job, Some(1));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn counts_a_same_object_referenced_many_times_only_once() {
    let article_id = 9_100_004;
    let paths = ["/cdn/9100004/1.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let rows = format!(
            concat!(
                "1:{{\"first\":\"$2\",\"second\":\"$2\",\"third\":\"$4:article\",",
                "\"fourth\":\"$3:0\",\"fifth\":\"$3:1\"}}\n",
                "2:{{\"articleId\":\"{article_id}\",\"slides\":[{{\"src\":{url}}}]}}\n",
                "3:[\"$2\",\"$2\"]\n",
                "4:{{\"article\":\"$2\"}}\n",
            ),
            article_id = article_id,
            url = serde_json::to_string(&urls[0]).expect("JSON Slide URL"),
        );
        viewer_document(&[FlightChunk::Text(&rows)])
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(1));
    assert_requested_slides(&harness, article_id, &paths);
    assert_eq!(read_saved_files(&harness, &job)[0].1, slide_body(0));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn keeps_the_same_slide_url_at_both_positions() {
    let article_id = 9_100_005;
    let paths = [
        "/cdn/9100005/1.webp",
        "/cdn/9100005/2.webp",
        "/cdn/9100005/1.webp",
    ];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let article = serde_json::json!({
            "articleId": article_id.to_string(),
            "slides": [{"src": urls[0]}, {"src": urls[1]}, {"src": urls[0]}],
        });
        viewer_document(&[FlightChunk::Text(&format!("1:{article}\n"))])
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.completed, 3);
    assert_eq!(job.progress.total, Some(3));
    assert_requested_slides(&harness, article_id, &paths);
    let files = read_saved_files(&harness, &job);
    assert_eq!(
        files
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec!["001.webp", "002.webp", "003.webp"]
    );
    assert_eq!(files[0].1, slide_body(0));
    assert_eq!(files[1].1, slide_body(1));
    assert_eq!(files[2].1, slide_body(0));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn accepts_shared_slide_sources_whose_total_exceeds_the_flight_payload() {
    let article_id = 1_000_037;
    let harness = EngineHarness::start().await;
    let origin_len = harness.site.base_url().as_str().trim_end_matches('/').len();
    let prefix = "/cdn/1000037/";
    let suffix = ".webp";
    let padding_len = 78 - origin_len - prefix.len() - suffix.len();
    assert!(
        padding_len > 0,
        "local origin must leave room for a 78-byte URL"
    );
    let path = format!("{prefix}{}{suffix}", "s".repeat(padding_len));
    let shared_url = harness.site.url(&path);
    assert_eq!(shared_url.len(), 78, "reproduction URL length");

    harness
        .site
        .serve(&path, TestResponse::bytes(slide_body(0)));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![shared_url.clone(), shared_url.clone()];
    harness
        .site
        .serve_html(&format!("/articles/{article_id}"), article.article_html());

    let payload = serde_json::json!({
        "articleId": article_id.to_string(),
        "slides": [{"src": "$a"}, {"src": "$a"}],
    });
    let buffer = format!("{}1:{payload}\n", t_row(0xa, &shared_url));
    assert_eq!(buffer.len(), 147, "reproduction Flight payload length");
    assert_eq!(2 * shared_url.len(), 156, "reproduction shared src total");
    assert!(2 * shared_url.len() > buffer.len());
    harness.site.serve_html(
        &format!("/viewer?articleId={article_id}&page=1"),
        viewer_document(&[FlightChunk::Text(&buffer)]),
    );

    let article_url = harness.site.url(&format!("/articles/{article_id}"));
    let submitted = submit_one_article(&harness.engine, &article_url).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.completed, 2);
    assert_eq!(job.progress.total, Some(2));
    assert_requested_slides(&harness, article_id, &[path.as_str(), path.as_str()]);
    let files = read_saved_files(&harness, &job);
    assert_eq!(
        files
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec!["001.webp", "002.webp"]
    );
    assert_eq!(files[0].1, slide_body(0));
    assert_eq!(files[1].1, slide_body(0));
    harness.engine.shutdown().await;
}

const SIXTEEN_MIB: usize = 16 * 1024 * 1024;
const SHARED_SRC_LEN: usize = 512;

#[tokio::test]
async fn accepts_shared_slide_sources_totaling_exactly_16_mib() {
    let article_id = 1_000_040;
    let harness = EngineHarness::start().await;
    // 첫 Slide 요청까지만 확인하도록 요청 순서를 고정하는 시험이라 하나씩 받는다.
    save_slide_limit(&harness.engine, 1).await;
    let (shared_path, shared_url) = slide_source_of_length(&harness, article_id, SHARED_SRC_LEN);
    let slide_count = SIXTEEN_MIB / shared_url.len();
    assert_eq!(
        slide_count * shared_url.len(),
        SIXTEEN_MIB,
        "공유 src 합계는 정확히 16 MiB여야 한다"
    );
    let slides = (0..slide_count)
        .map(|_| serde_json::json!({"src": "$a"}))
        .collect::<Vec<_>>();
    let payload = serde_json::json!({
        "articleId": article_id.to_string(),
        "slides": slides,
    });
    let buffer = format!("{}1:{payload}\n", t_row(0xa, &shared_url));

    // 모든 Slide를 내려받지 않도록 첫 Slide 응답을 붙잡아 둔다.
    let first_slide_gate = harness.site.hold_response(&shared_path);
    harness
        .site
        .serve(&shared_path, TestResponse::bytes(slide_body(0)));
    let article = TestArticle::new(article_id);
    harness
        .site
        .serve_html(&format!("/articles/{article_id}"), article.article_html());
    harness.site.serve_html(
        &format!("/viewer?articleId={article_id}&page=1"),
        viewer_document(&[FlightChunk::Text(&buffer)]),
    );

    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let _submitted = submit_one_article(&harness.engine, &harness.site.url(&article_path)).await;
    wait_for_request(&harness.site, &shared_path).await;

    assert_eq!(
        harness.site.request_paths(),
        vec![article_path, viewer_path, shared_path],
        "src 합계가 정확히 16 MiB면 받아들여 Slide를 내려받기 시작해야 한다"
    );
    harness.engine.shutdown().await;
    drop(first_slide_gate);
}

#[tokio::test]
async fn rejects_shared_slide_sources_whose_total_length_exceeds_the_16_mib_limit() {
    let article_id = 1_000_041;
    let harness = EngineHarness::start().await;
    let (_, shared_url) = slide_source_of_length(&harness, article_id, SHARED_SRC_LEN);
    let (_, longer_url) = slide_source_of_length(&harness, article_id, SHARED_SRC_LEN + 1);
    let repeated_slide_count = SIXTEEN_MIB / shared_url.len() - 1;
    let mut slides = Vec::with_capacity(repeated_slide_count + 1);
    slides.extend((0..repeated_slide_count).map(|_| serde_json::json!({"src": "$a"})));
    slides.push(serde_json::json!({"src": longer_url}));
    let total_src_len = repeated_slide_count * shared_url.len() + longer_url.len();
    assert_eq!(
        total_src_len,
        SIXTEEN_MIB + 1,
        "공유 src 합계는 16 MiB 상한을 1바이트 넘어야 한다"
    );
    let payload = serde_json::json!({
        "articleId": article_id.to_string(),
        "slides": slides,
    });
    let buffer = format!("{}1:{payload}\n", t_row(0xa, &shared_url));

    let article = TestArticle::new(article_id);
    harness
        .site
        .serve_html(&format!("/articles/{article_id}"), article.article_html());
    harness.site.serve_html(
        &format!("/viewer?articleId={article_id}&page=1"),
        viewer_document(&[FlightChunk::Text(&buffer)]),
    );
    let submitted = submit_one_article(
        &harness.engine,
        &harness.site.url(&format!("/articles/{article_id}")),
    )
    .await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_layout_changed(&harness, &job, None);
    let error = job.error.as_ref().expect("explicit layout failure");
    assert!(
        error.message.len() < 256,
        "the layout error must stay short: {} bytes",
        error.message.len()
    );
    assert!(
        !error.message.contains(&shared_url)
            && !error.message.contains(&longer_url)
            && !error.message.contains(&"s".repeat(64)),
        "the layout error must not echo the shared src: {}",
        error.message
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn accepts_a_short_slide_source_shared_by_two_slides() {
    let article_id = 9_100_036;
    let short_path = "/cdn/9100036/shared-short.webp";
    let paths = [short_path, short_path];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let article = serde_json::json!({
            "articleId": article_id.to_string(),
            "slides": [{"src": "$a"}, {"src": "$a"}],
        });
        let buffer = format!("{}1:{article}\n", t_row(0xa, &urls[0]));
        viewer_document(&[FlightChunk::Text(&buffer)])
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.completed, 2);
    assert_eq!(job.progress.total, Some(2));
    assert_requested_slides(&harness, article_id, &paths);
    let files = read_saved_files(&harness, &job);
    assert_eq!(
        files
            .iter()
            .map(|(name, _)| name.as_str())
            .collect::<Vec<_>>(),
        vec!["001.webp", "002.webp"]
    );
    assert_eq!(files[0].1, slide_body(0));
    assert_eq!(files[1].1, slide_body(0));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn ignores_escaped_dollar_prefixed_article_id_without_matching() {
    let article_id = 9_100_006;
    let paths = ["/cdn/9100006/real.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let payload = serde_json::json!({
            "escaped": {
                "articleId": format!("$${article_id}"),
                "slides": [{"src": "https://cdn.example/not-a-slide.webp"}],
            },
            "real": {
                "articleId": article_id.to_string(),
                "slides": [{"src": urls[0]}],
            },
        });
        viewer_document(&[FlightChunk::Text(&format!("1:{payload}\n"))])
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(1));
    assert_requested_slides(&harness, article_id, &paths);
    assert_eq!(read_saved_files(&harness, &job)[0].1, slide_body(0));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn rejects_missing_empty_and_malformed_slide_sequences() {
    let article_id = 9_100_010;
    let valid_url = "https://cdn.example/valid.webp";
    let cases: Vec<(&str, serde_json::Value, Option<u32>)> = vec![
        (
            "missing slides",
            serde_json::json!({"articleId": article_id.to_string()}),
            None,
        ),
        (
            "null slides",
            serde_json::json!({"articleId": article_id.to_string(), "slides": null}),
            None,
        ),
        (
            "non-array slides",
            serde_json::json!({"articleId": article_id.to_string(), "slides": "nope"}),
            None,
        ),
        (
            "unresolved slides reference",
            serde_json::json!({"articleId": article_id.to_string(), "slides": "$dead"}),
            None,
        ),
        (
            "empty slides",
            serde_json::json!({"articleId": article_id.to_string(), "slides": []}),
            None,
        ),
        (
            "slide is not an object",
            serde_json::json!({"articleId": article_id.to_string(), "slides": [1]}),
            Some(1),
        ),
        (
            "slide has no src",
            serde_json::json!({"articleId": article_id.to_string(), "slides": [{}]}),
            Some(1),
        ),
        (
            "slide src is not a string",
            serde_json::json!({"articleId": article_id.to_string(), "slides": [{"src": 7}]}),
            Some(1),
        ),
        (
            "relative slide src",
            serde_json::json!({"articleId": article_id.to_string(), "slides": [{"src": "relative.webp"}]}),
            Some(1),
        ),
        (
            "unsupported slide scheme",
            serde_json::json!({"articleId": article_id.to_string(), "slides": [{"src": "ftp://cdn.example/1.webp"}]}),
            Some(1),
        ),
        (
            "unresolved slide src",
            serde_json::json!({"articleId": article_id.to_string(), "slides": [{"src": "$dead"}]}),
            Some(1),
        ),
        (
            "second slide is malformed",
            serde_json::json!({
                "articleId": article_id.to_string(),
                "slides": [{"src": valid_url}, {}],
            }),
            Some(2),
        ),
    ];

    for (label, article, expected_slide_index) in cases {
        let payload = format!("1:{article}\n");
        let (harness, job) =
            run_viewer_document(article_id, viewer_document(&[FlightChunk::Text(&payload)])).await;
        assert_layout_changed(&harness, &job, expected_slide_index);
        assert!(
            job.error
                .as_ref()
                .expect("layout error")
                .message
                .contains("Slide Sequence"),
            "{label}"
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn rejects_truncated_streams_even_after_finding_a_complete_article_row() {
    let article_id = 9_100_011;
    let article = format!(
        "15:{}\n",
        article_json(article_id, &["https://cdn.example/1.webp".to_string()])
    );
    let truncated_tails = [
        ("unterminated JSON row", "2:{\"incomplete\":".to_string()),
        ("short T row", "2:T20,short".to_string()),
        ("T header without length", "2:T".to_string()),
        ("T header without comma", "2:T3".to_string()),
    ];
    for (label, tail) in truncated_tails {
        let payload = format!("{article}{tail}");
        let (harness, job) =
            run_viewer_document(article_id, viewer_document(&[FlightChunk::Text(&payload)])).await;
        assert_layout_changed(&harness, &job, None);
        let message = job
            .error
            .as_ref()
            .expect("layout error")
            .message
            .to_lowercase();
        assert!(
            message.contains("truncated"),
            "{label}: message should explain the truncation: {message}"
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn rejects_empty_viewer_documents_and_flight_payloads() {
    let article_id = 9_100_012;
    let bootstrap_only = format!("<!DOCTYPE html><html><body>{BOOTSTRAP_SCRIPTS}</body></html>");
    let empty_text = viewer_document(&[FlightChunk::Text("")]);
    let binary_only_non_row = viewer_document(&[FlightChunk::Binary(b"not a row".as_slice())]);

    for (label, viewer_html) in [
        ("bootstrap only", bootstrap_only),
        ("empty text push", empty_text),
        ("binary garbage", binary_only_non_row),
    ] {
        let (harness, job) = run_viewer_document(article_id, viewer_html).await;
        assert_layout_changed(&harness, &job, None);
        assert!(
            job.metadata.is_some(),
            "{label}: parsed Article metadata should remain on the failed job"
        );
        harness.engine.shutdown().await;
    }
}

fn raw_flight_document(script_body: &str) -> String {
    format!(
        concat!(
            "<!DOCTYPE html><html><body><div id=\"viewer\"></div>",
            "<script>(self.__next_f=self.__next_f||[]).push([0]);",
            "self.__next_f.push([2,null])</script>",
            "<script>{script_body}</script></body></html>"
        ),
        script_body = script_body
    )
}

#[tokio::test]
async fn rejects_unknown_or_malformed_envelopes() {
    let article_id = 9_100_013;
    let push = |argument: &str| raw_flight_document(&format!("self.__next_f.push({argument})"));
    let cases = [
        ("unknown envelope kind", push("[4,\"{}\"]")),
        ("empty envelope array", push("[]")),
        ("text payload is not a string", push("[1,42]")),
        ("binary payload is not a string", push("[3,42]")),
        ("invalid base64 payload", push("[3,\"%%%\"]")),
        ("push argument is not an array", push("\"not an array\"")),
    ];

    for (label, viewer_html) in cases {
        let (harness, job) = run_viewer_document(article_id, viewer_html).await;
        assert_layout_changed(&harness, &job, None);
        assert!(
            !job.error.as_ref().expect("layout error").message.is_empty(),
            "{label}"
        );
        harness.engine.shutdown().await;
    }

    // base64 envelope 안의 잘못된 UTF-8 T 행도 패닉 없이 layout 오류다.
    let invalid_t = viewer_document(&[FlightChunk::Binary(b"1:T1,\xff")]);
    let (harness, job) = run_viewer_document(article_id, invalid_t).await;
    assert_layout_changed(&harness, &job, None);
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn rejects_tails_outside_the_flight_push_grammar() {
    let article_id = 9_100_021;
    let push =
        |argument_tail: &str| raw_flight_document(&format!("self.__next_f.push({argument_tail}"));
    let cases = [
        ("malformed JSON argument", push("[1, ]")),
        ("unterminated push call", push("[1,\"unterminated")),
        (
            "token after closing parenthesis",
            push("[1,\"x\"]) trailing"),
        ),
        ("token after separator", push("[1,\"x\"]); trailing")),
        ("second trailing semicolon", push("[1,\"x\"]);;")),
        ("extra push argument", push("[1,\"x\"], [2,\"y\"])")),
    ];

    for (label, viewer_html) in cases {
        let (harness, job) = run_viewer_document(article_id, viewer_html).await;
        assert_layout_changed(&harness, &job, None);
        assert!(
            !job.error.as_ref().expect("layout error").message.is_empty(),
            "{label}"
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn rejects_cycles_and_excessive_reference_depth() {
    let article_id = 9_100_014;

    let slides_cycle = format!(
        concat!(
            "1:{{\"articleId\":\"{article_id}\",\"slides\":\"$2:slides\"}}\n",
            "2:{{\"slides\":\"$2:slides\"}}\n",
        ),
        article_id = article_id
    );
    let (harness, job) = run_viewer_document(
        article_id,
        viewer_document(&[FlightChunk::Text(&slides_cycle)]),
    )
    .await;
    assert_layout_changed(&harness, &job, None);
    assert!(
        job.error
            .expect("layout error")
            .message
            .to_lowercase()
            .contains("cycle"),
        "the error should name the cycle"
    );
    harness.engine.shutdown().await;

    let src_cycle = format!(
        concat!(
            "1:{{\"articleId\":\"{article_id}\",\"slides\":[{{\"src\":\"$2\"}}]}}\n",
            "2:\"$2\"\n",
        ),
        article_id = article_id
    );
    let (harness, job) = run_viewer_document(
        article_id,
        viewer_document(&[FlightChunk::Text(&src_cycle)]),
    )
    .await;
    assert_layout_changed(&harness, &job, Some(1));
    assert!(
        job.error
            .expect("layout error")
            .message
            .to_lowercase()
            .contains("cycle"),
        "the error should name the cycle"
    );
    harness.engine.shutdown().await;

    let chain_length = 80u64;
    let mut deep = format!(
        "1:{{\"articleId\":\"{article_id}\",\"slides\":[{{\"src\":\"$2\"}}]}}\n",
        article_id = article_id
    );
    for row in 2..=chain_length {
        let value = format!("${:x}", row + 1);
        deep.push_str(&format!(
            "{:x}:{}\n",
            row,
            serde_json::to_string(&value).expect("JSON reference string")
        ));
    }
    deep.push_str(&format!(
        "{:x}:{}\n",
        chain_length + 1,
        serde_json::to_string("https://cdn.example/deep.webp").expect("JSON URL")
    ));
    let (harness, job) =
        run_viewer_document(article_id, viewer_document(&[FlightChunk::Text(&deep)])).await;
    assert_layout_changed(&harness, &job, Some(1));
    assert!(
        job.error
            .expect("layout error")
            .message
            .to_lowercase()
            .contains("depth"),
        "the error should name the reference-depth limit"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn reference_depth_limit_does_not_depend_on_slide_order() {
    let article_id = 9_100_027;
    let paths = ["/cdn/9100027/deep.webp"];
    for order in [["$2", "$35"], ["$35", "$2"]] {
        let (harness, job) = run_viewer(article_id, &paths, |urls| {
            let mut payload = format!(
                concat!(
                    "1:{{\"articleId\":\"{article_id}\",",
                    "\"slides\":[{{\"src\":\"{first}\"}},{{\"src\":\"{second}\"}}]}}\n",
                ),
                article_id = article_id,
                first = order[0],
                second = order[1],
            );
            let chain_length = 80u64;
            for row in 2..=chain_length {
                let next = format!("${:x}", row + 1);
                payload.push_str(&format!(
                    "{:x}:{}\n",
                    row,
                    serde_json::to_string(&next).expect("JSON reference string")
                ));
            }
            payload.push_str(&format!(
                "{:x}:{}\n",
                chain_length + 1,
                serde_json::to_string(&urls[0]).expect("JSON leaf URL")
            ));
            viewer_document(&[FlightChunk::Text(&payload)])
        })
        .await;
        // `$2` 는 첫 번째 자리면 slide 1, `$35` 뒤면 slide 2 에서 깊이 한도에 걸린다.
        let expected_slide_index = if order[0] == "$2" { Some(1) } else { Some(2) };
        assert_layout_changed(&harness, &job, expected_slide_index);
        assert!(
            job.error
                .as_ref()
                .expect("layout error")
                .message
                .to_lowercase()
                .contains("depth"),
            "order {order:?}: the error should name the reference-depth limit"
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn ignores_unresolved_and_cyclic_references_outside_the_required_fields() {
    let article_id = 9_100_015;
    let paths = ["/cdn/9100015/1.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let payload = format!(
            concat!(
                "1:{{\"articleId\":\"{article_id}\",\"slides\":\"$2:items\",",
                "\"unused\":\"$dead\",\"loop\":\"$3\"}}\n",
                "2:{{\"items\":[{{\"src\":{url}}}],\"extra\":\"$dead\"}}\n",
                "3:[\"$3\"]\n",
                "4:{{\"articleId\":\"$dead\",\"slides\":[]}}\n",
                "5:{{\"articleId\":\"$${article_id}\",\"slides\":[]}}\n",
                "6:{{\"articleId\":\"$7\",\"slides\":[]}}\n",
                "7:\"$8\"\n",
                "8:\"$7\"\n",
            ),
            article_id = article_id,
            url = serde_json::to_string(&urls[0]).expect("JSON Slide URL"),
        );
        viewer_document(&[FlightChunk::Text(&payload)])
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(1));
    assert_requested_slides(&harness, article_id, &paths);
    assert_eq!(read_saved_files(&harness, &job)[0].1, slide_body(0));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn does_not_expand_exponential_reference_shapes() {
    let article_id = 9_100_016;
    let paths = ["/cdn/9100016/1.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let mut rows = String::new();
        rows.push_str(&format!(
            "1:{}\n",
            serde_json::json!({
                "articleId": article_id.to_string(),
                "slides": "$2:items",
                "bomb": "$100",
            })
        ));
        rows.push_str(&format!(
            "2:{}\n",
            serde_json::json!({
                "items": [{"src": urls[0]}],
                "bomb": "$100",
            })
        ));
        let levels = 48u64;
        for level in 0..levels {
            let id = 0x100 + level;
            let next = format!("${:x}", id + 1);
            rows.push_str(&format!("{id:x}:{}\n", serde_json::json!([next, next])));
        }
        let leaf = 0x100 + levels;
        rows.push_str(&format!("{leaf:x}:[\"leaf\",\"leaf\"]\n"));
        viewer_document(&[FlightChunk::Text(&rows)])
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(1));
    assert_eq!(read_saved_files(&harness, &job)[0].1, slide_body(0));
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn rejects_distinct_matching_article_objects_as_ambiguous() {
    let article_id = 9_100_017;
    let first_url = "https://cdn.example/one.webp";
    let second_url = "https://cdn.example/two.webp";

    let same_row = serde_json::json!({
        "first": {"articleId": article_id.to_string(), "slides": [{"src": first_url}]},
        "second": {"articleId": article_id.to_string(), "slides": [{"src": second_url}]},
    });
    let different_rows = format!(
        concat!(
            "1:{{\"articleId\":\"{article_id}\",\"slides\":[{{\"src\":\"{first_url}\"}}]}}\n",
            "2:{{\"articleId\":\"{article_id}\",\"slides\":[{{\"src\":\"{second_url}\"}}]}}\n",
        ),
        article_id = article_id,
        first_url = first_url,
        second_url = second_url,
    );

    for (label, payload) in [
        ("two objects in one row", format!("1:{same_row}\n")),
        ("two objects in different rows", different_rows),
    ] {
        let (harness, job) =
            run_viewer_document(article_id, viewer_document(&[FlightChunk::Text(&payload)])).await;
        assert_layout_changed(&harness, &job, None);
        let message = job.error.expect("layout error").message.to_lowercase();
        assert!(
            message.contains("ambiguous"),
            "{label}: message should say the Slide Sequence is ambiguous: {message}"
        );
        harness.engine.shutdown().await;
    }
}

#[tokio::test]
async fn decodes_escaped_unicode_and_counts_t_row_bytes_in_utf8() {
    let article_id = 9_100_018;
    let paths = ["/cdn/9100018/1.webp"];
    let (harness, job) = run_viewer(article_id, &paths, |urls| {
        let escaped_article_id = article_id
            .to_string()
            .chars()
            .map(|digit| format!("\\u{:04x}", digit as u32))
            .collect::<String>();
        let payload = format!(
            concat!(
                "{{\"articleId\":\"{escaped_article_id}\",",
                "\"title\":\"<한글 😀 이스케이프>\",",
                "\"slides\":[{{\"src\":{url}}}]}}"
            ),
            escaped_article_id = escaped_article_id,
            url = serde_json::to_string(&urls[0]).expect("JSON Slide URL"),
        );
        // 멀티바이트 T 글 행이 먼저 오고 바로 뒤에 Article 모델 행이 붙는다.
        // T 길이를 문자 수로 세면 뒤 모델 행 경계가 깨져 이 테스트가 실패한다.
        let t_text_row = t_row(0x10, "T 행의 멀티바이트 글자 😀");
        let model_row = format!("1:{payload}\n");
        viewer_document(&[FlightChunk::Text(&format!("{t_text_row}{model_row}"))])
    })
    .await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(job.progress.total, Some(1));
    assert_requested_slides(&harness, article_id, &paths);
    assert_eq!(read_saved_files(&harness, &job)[0].1, slide_body(0));
    harness.engine.shutdown().await;
}
