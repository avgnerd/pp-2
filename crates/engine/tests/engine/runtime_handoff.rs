use std::sync::Arc;
use std::time::Duration;

use crate::support::{
    wait_for_terminal, TestArticle, TestClearanceProvider, TestResponse, TestSite, VALID_WEBP,
};
use hentaipaw_engine::{
    ClearanceOutcome, DownloaderEngine, EngineConfig, JobStatus, ReqwestSiteTransport, SiteOrigin,
};

/// 여는 런타임에는 끝날 시점에 시작된 worker가 없다. 엔진이 연 런타임의
/// 핸들을 들고 있지 않고, 새 작업을 제출한 런타임에서 worker를 시작해야 한다는
/// 계약을 확인한다.
#[test]
fn an_engine_opened_on_one_runtime_starts_jobs_on_the_submitting_runtime() {
    let submitting_runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .expect("build the submitting runtime");
    let temp = tempfile::tempdir().expect("create the runtime handoff temp root");
    let data_root = temp.path().join("data");
    let downloads = temp.path().join("downloads");

    let site = submitting_runtime.block_on(TestSite::start());
    let article_id = 9_730_001u64;
    let slide_path = format!("/cdn/{article_id}/1.webp");
    site.serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![site.url(&slide_path)];
    site.publish(&article);
    let article_url = site.url(&format!("/articles/{article_id}"));

    let opening_runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build the opening runtime");
    let engine = opening_runtime.block_on(async {
        let config =
            EngineConfig::new(site.base_url().clone(), &downloads).expect("valid engine config");
        let transport = Arc::new(
            ReqwestSiteTransport::new(
                SiteOrigin::from_url(site.base_url()).expect("TestSite URL is an http origin"),
            )
            .expect("build reqwest transport"),
        );
        let clearance = TestClearanceProvider::new(ClearanceOutcome::Unavailable);
        DownloaderEngine::open(config, data_root.clone(), transport, clearance)
            .await
            .expect("open engine on the opening runtime")
    });
    drop(opening_runtime);

    submitting_runtime.block_on(async {
        let submitted = engine
            .submit_text(&article_url)
            .await
            .expect("submit on the second runtime");
        assert_eq!(submitted.added.len(), 1);
        let job = tokio::time::timeout(
            Duration::from_secs(5),
            wait_for_terminal(&engine, &submitted.added[0].job_id),
        )
        .await
        .expect("a job submitted on the second runtime must not stay resolving");
        assert_eq!(job.status, JobStatus::Completed, "{:?}", job.error);
        tokio::time::timeout(Duration::from_secs(5), engine.shutdown())
            .await
            .expect("shutdown must return after the worker completes");
    });
    drop(engine);
    drop(site);
    drop(temp);
    drop(submitting_runtime);
}
