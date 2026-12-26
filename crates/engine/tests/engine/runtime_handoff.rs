use std::sync::Arc;
use std::time::Duration;

use crate::support::{
    wait_for_terminal, TestArticle, TestClearanceProvider, TestResponse, TestSite, VALID_WEBP,
};
use hentaipaw_engine::{
    ClearanceOutcome, DownloaderEngine, EngineConfig, JobStatus, ReqwestSiteTransport,
};

/// 엔진을 연 Tokio 런타임이 끝난 뒤 다른 런타임에서 제출해도 worker가 그
/// 제출한 런타임에서 실행되어야 한다.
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
        let transport = Arc::new(ReqwestSiteTransport::new().expect("build reqwest transport"));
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
