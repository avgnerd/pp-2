//! 대기열 보류 계약(#8)의 엔진 통합 시험.
//!
//! 실제 SQLite, 임시 폴더, 시험용 HTTP 서버를 쓴다. 네트워크 보류는 실제
//! `ReqwestSiteTransport`를 감싼 시험용 전송으로 "연결 수립 예산이 바닥났다"는
//! 결과(`ConnectionResetExhausted`)와 연결 확인 결과를 주입한다. 실제 연결
//! 재시도·단일 비행은 전송 시험이 따로 본다.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use hentaipaw_engine::{
    DownloaderEngine, EngineConfig, JobStatus, QueueHold, ReqwestSiteTransport, RetryPolicy,
    SiteOrigin, SiteRequest, SiteResponse, SiteTransport, TransportError,
};
use tokio::sync::watch;

use crate::support::{
    article_url, fast_response_retry_policy, install_verified_session, publish_article,
    request_count, slide_facts, submit_one_article, wait_for_hold, wait_for_terminal,
    EngineHarness, TestClearanceProvider, TestResponse, TestSite,
};

fn fast_retry_with_probe_interval(interval: Duration) -> RetryPolicy {
    RetryPolicy {
        connection_probe_interval: interval,
        ..fast_response_retry_policy()
    }
}

// ---------------------------------------------------------------------------
// 챌린지 보류
// ---------------------------------------------------------------------------

/// 여러 작업이 함께 챌린지를 받아도 인증 흐름은 하나다(계약 5).
#[tokio::test]
async fn concurrent_challenges_share_one_clearance_flow_and_one_hold() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let first = 9_820_001u64;
    let second = 9_820_002u64;
    let first_paths = publish_article(site, first, 1);
    let second_paths = publish_article(site, second, 1);
    let first_article = format!("/articles/{first}");
    let second_article = format!("/articles/{second}");
    site.challenge_path_next(&first_article, 1);
    site.challenge_path_next(&second_article, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    // 두 요청을 모두 서버에 붙잡아 두었다가 함께 챌린지로 돌려준다.
    let first_gate = site.hold_response(&first_article);
    let second_gate = site.hold_response(&second_article);

    let first_submitted = submit_one_article(&harness.engine, &article_url(site, first)).await;
    let second_submitted = submit_one_article(&harness.engine, &article_url(site, second)).await;
    wait_for_condition("both challenged requests are in flight", || {
        request_count(site, &first_article) == 1 && request_count(site, &second_article) == 1
    })
    .await;
    first_gate.release();
    second_gate.release();

    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    assert_eq!(
        harness.clearance.calls(),
        1,
        "여러 요청이 함께 챌린지를 받아도 인증 흐름은 하나다"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    for job_id in [&first_submitted.id, &second_submitted.id] {
        let job = held
            .jobs
            .iter()
            .find(|job| job.id == *job_id)
            .expect("challenged job");
        assert!(matches!(
            job.status,
            JobStatus::Resolving | JobStatus::Downloading
        ));
        assert!(job.error.is_none(), "보류 중 작업은 실패하지 않는다");
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    for path in [&first_article, &second_article] {
        assert_eq!(
            request_count(site, path),
            1,
            "보류 중에는 새 요청을 보내지 않는다"
        );
    }

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    for (submitted, paths) in [
        (&first_submitted, &first_paths),
        (&second_submitted, &second_paths),
    ] {
        let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
        assert_eq!(
            completed.status,
            JobStatus::Completed,
            "{:?}",
            completed.error
        );
        assert_eq!(request_count(site, &paths[0]), 1);
    }
    assert_eq!(
        request_count(site, &first_article),
        2,
        "챌린지 뒤 한 번만 다시 보낸다"
    );
    assert_eq!(request_count(site, &second_article), 2);
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

/// 이전 세대로 보낸 요청이 늦게 챌린지를 받으면 새 인증을 시작하지 않고 지금
/// 세션으로 다시 보낸다(계약 6).
#[tokio::test]
async fn a_late_challenge_from_an_old_generation_resends_with_the_current_session() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let first = 9_820_101u64;
    let second = 9_820_102u64;
    publish_article(site, first, 1);
    let second_paths = publish_article(site, second, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.challenge_path_next(&format!("/articles/{first}"), 1);

    // 두 번째 작업의 기사 요청은 게이트에 붙잡아 두었다가, 새 세션이 적용된
    // 뒤에 이전 세대로 보낸 챌린지 응답을 돌려준다.
    let second_article = format!("/articles/{second}");
    site.challenge_path_next(&second_article, 1);
    let gate = site.hold_response(&second_article);

    let first_submitted = submit_one_article(&harness.engine, &article_url(site, first)).await;
    let second_submitted = submit_one_article(&harness.engine, &article_url(site, second)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    wait_for_condition(
        "second job's old-generation request reaches the server",
        || request_count(site, &second_article) == 1,
    )
    .await;

    // 새 세션을 설치하면 보류가 풀리고 첫 작업이 다시 보낸 요청으로 성공한다.
    install_verified_session(&harness.transport, &site.url("/verify-ok"), "generation-1").await;
    let first_job = wait_for_terminal(&harness.engine, &first_submitted.id).await;
    assert_eq!(
        first_job.status,
        JobStatus::Completed,
        "{:?}",
        first_job.error
    );

    // 이제 늦게 도착한 이전 세대의 챌린지. 새 인증을 시작하지 않고 지금 세션으로
    // 다시 보낸다.
    gate.release();
    let second_job = wait_for_terminal(&harness.engine, &second_submitted.id).await;
    assert_eq!(
        second_job.status,
        JobStatus::Completed,
        "{:?}",
        second_job.error
    );
    assert_eq!(
        harness.clearance.calls(),
        1,
        "이전 세대의 늦은 챌린지로 새 인증을 시작하지 않는다"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    assert_eq!(
        request_count(site, &second_article),
        2,
        "이전 세대 요청의 챌린지 뒤 지금 세션으로 한 번 다시 보낸다"
    );
    assert_eq!(request_count(site, &second_paths[0]), 1);
    assert_eq!(harness.engine.snapshot().hold, None);
    harness.engine.shutdown().await;
}

/// 새 세션으로 아직 성공한 요청이 없는데 챌린지를 받으면 rejected다(계약 9).
#[tokio::test]
async fn a_challenge_before_any_success_with_the_new_session_is_rejected() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_820_201u64;
    let paths = publish_article(site, article_id, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));
    site.challenge_path_next(&format!("/articles/{article_id}"), 1);

    // 아직 아무 요청도 성공하지 못한 새 세션을 사용자가 먼저 설치한다.
    install_verified_session(&harness.transport, &site.url("/verify-ok"), "unproven").await;
    assert_eq!(harness.transport.session_generation(), 1);

    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: true })
    })
    .await;
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(
        harness.clearance.rejecteds(),
        vec![true],
        "새 세션으로 성공이 없는 상태의 챌린지는 rejected 보류다"
    );
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert_eq!(waiting.status, JobStatus::Resolving);
    assert!(waiting.error.is_none());
    assert_eq!(
        request_count(site, &format!("/articles/{article_id}")),
        1,
        "rejected 보류는 저절로 다시 시도하지 않는다"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(request_count(site, &format!("/articles/{article_id}")), 1);

    // 사용자가 직접 다시 통과하면 풀리고 이어진다.
    install_verified_session(&harness.transport, &site.url("/verify-ok"), "proven").await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(request_count(site, &paths[0]), 1);
    harness.engine.shutdown().await;
}

/// 새 세션으로 성공한 뒤 세션이 만료돼 다시 챌린지를 받으면 rejected가 아니라
/// 새 보류다(계약 9 마지막 문장).
#[tokio::test]
async fn a_challenge_after_a_success_then_expiry_is_a_fresh_clearance_hold() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let first = 9_820_301u64;
    let second = 9_820_302u64;
    let first_paths = publish_article(site, first, 1);
    publish_article(site, second, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "session-1").await;
    let first_submitted = submit_one_article(&harness.engine, &article_url(site, first)).await;
    let first_job = wait_for_terminal(&harness.engine, &first_submitted.id).await;
    assert_eq!(
        first_job.status,
        JobStatus::Completed,
        "{:?}",
        first_job.error
    );
    assert_eq!(request_count(site, &first_paths[0]), 1);

    // 이제 세션이 만료된 것처럼 다음 기사에 챌린지를 보낸다.
    site.challenge_path_next(&format!("/articles/{second}"), 1);
    let second_submitted = submit_one_article(&harness.engine, &article_url(site, second)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    assert_eq!(
        harness.clearance.rejecteds(),
        vec![false],
        "성공 뒤 만료는 rejected가 아니라 새 보류다"
    );
    assert_eq!(harness.clearance.calls(), 1);

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "session-2").await;
    let second_job = wait_for_terminal(&harness.engine, &second_submitted.id).await;
    assert_eq!(
        second_job.status,
        JobStatus::Completed,
        "{:?}",
        second_job.error
    );
    harness.engine.shutdown().await;
}

/// 받은 Slide와 진행률을 잃지 않고, 보류가 풀리면 기다리던 Slide 요청부터 잇는다.
#[tokio::test]
async fn a_mid_download_challenge_keeps_progress_and_resumes_from_the_waited_slide() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let article_id = 9_820_401u64;
    let paths = publish_article(site, article_id, 3);
    site.challenge_path_next(&paths[1], 1);

    let submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    assert!(held.revision > 0, "보류가 생기면 스냅샷 revision이 커진다");
    let held_revision = held.revision;
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert_eq!(waiting.status, JobStatus::Downloading);
    assert_eq!(waiting.progress.completed, 1);
    assert_eq!(waiting.progress.total, Some(3));
    assert_eq!(waiting.error, None);
    assert_eq!(request_count(site, &paths[0]), 1);
    assert_eq!(request_count(site, &paths[1]), 1);
    assert_eq!(
        request_count(site, &paths[2]),
        0,
        "보류 중 새 Slide를 보내지 않는다"
    );
    let facts = slide_facts(&harness.database_path(), &submitted.id);
    assert_eq!(facts.len(), 3, "Slide Sequence 세 개가 유지된다");
    assert!(
        facts[0].byte_count.is_some(),
        "첫 Slide의 검증 기록을 잃지 않는다"
    );
    assert!(facts[1].byte_count.is_none());
    assert!(facts[2].byte_count.is_none());

    install_verified_session(
        &harness.transport,
        &site.url(&paths[1]),
        "renewed-mid-download",
    )
    .await;
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 3);
    assert_eq!(
        request_count(site, &paths[0]),
        1,
        "검증된 Slide 1은 다시 받지 않는다"
    );
    assert_eq!(request_count(site, &paths[1]), 3, "챌린지, 확인, 재시도");
    assert_eq!(request_count(site, &paths[2]), 1);
    let cleared = harness.engine.snapshot();
    assert_eq!(cleared.hold, None);
    assert!(
        cleared.revision > held_revision,
        "보류가 풀려도 스냅샷 revision이 커진다: held {} cleared {}",
        held_revision,
        cleared.revision
    );
    harness.engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 보류 중 작업 제어
// ---------------------------------------------------------------------------

/// 보류 중에 일시정지한 작업은 보류가 풀려도 일시정지로 남고, 남은 작업은 이어진다(계약 4).
#[tokio::test]
async fn a_job_paused_during_a_hold_stays_paused_when_the_hold_clears() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let paused_article = 9_820_501u64;
    let other_article = 9_820_502u64;
    publish_article(site, paused_article, 2);
    publish_article(site, other_article, 2);
    site.challenge_path_next(&format!("/articles/{paused_article}"), 1);
    site.challenge_path_next(&format!("/articles/{other_article}"), 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));

    let paused_submitted =
        submit_one_article(&harness.engine, &article_url(site, paused_article)).await;
    let other_submitted =
        submit_one_article(&harness.engine, &article_url(site, other_article)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    let paused_snapshot = tokio::time::timeout(
        Duration::from_secs(2),
        harness.engine.pause_job(&paused_submitted.id),
    )
    .await
    .expect("일시정지는 보류 중에도 바로 통한다")
    .expect("pause is accepted");
    let paused_job = paused_snapshot
        .jobs
        .iter()
        .find(|job| job.id == paused_submitted.id)
        .expect("paused job");
    assert_eq!(paused_job.status, JobStatus::Paused);
    assert_eq!(
        paused_snapshot.hold,
        Some(QueueHold::ClearanceRequired { rejected: false })
    );

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let other_job = wait_for_terminal(&harness.engine, &other_submitted.id).await;
    assert_eq!(
        other_job.status,
        JobStatus::Completed,
        "{:?}",
        other_job.error
    );
    let after_clear = harness.engine.snapshot();
    assert_eq!(after_clear.hold, None);
    let still_paused = after_clear
        .jobs
        .iter()
        .find(|job| job.id == paused_submitted.id)
        .expect("paused job");
    assert_eq!(
        still_paused.status,
        JobStatus::Paused,
        "보류가 풀려도 일시정지한 작업은 그대로다"
    );
    assert!(still_paused.error.is_none());

    harness
        .engine
        .resume_job(&paused_submitted.id)
        .await
        .unwrap();
    let resumed = wait_for_terminal(&harness.engine, &paused_submitted.id).await;
    assert_eq!(resumed.status, JobStatus::Completed, "{:?}", resumed.error);
    harness.engine.shutdown().await;
}

/// 보류 중에 대기하던 작업을 취소하고 새 URL을 추가해도 남은 작업은 보류가
/// 풀리면 이어진다(계약 4).
#[tokio::test]
async fn cancel_and_a_new_url_during_a_hold_leave_the_remaining_job_to_continue() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let site = &harness.site;
    let cancelled_article = 9_820_601u64;
    let added_article = 9_820_602u64;
    publish_article(site, cancelled_article, 1);
    publish_article(site, added_article, 1);
    site.challenge_path_next(&format!("/articles/{cancelled_article}"), 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));

    let cancelled_submitted =
        submit_one_article(&harness.engine, &article_url(site, cancelled_article)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    // 보류 중에도 새 URL 추가는 바로 받아들여진다. 다만 보류 중에는 요청하지 않는다.
    let added_submitted =
        submit_one_article(&harness.engine, &article_url(site, added_article)).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        request_count(site, &format!("/articles/{added_article}")),
        0
    );
    assert!(
        harness
            .engine
            .snapshot()
            .jobs
            .iter()
            .any(|job| job.id == added_submitted.id),
        "새 URL이 작업 목록에 들어온다"
    );

    let cancelled = tokio::time::timeout(
        Duration::from_secs(2),
        harness.engine.cancel_job(&cancelled_submitted.id),
    )
    .await
    .expect("취소는 보류 중에도 바로 통한다")
    .expect("cancel is accepted");
    assert_eq!(
        cancelled
            .jobs
            .iter()
            .find(|job| job.id == cancelled_submitted.id)
            .expect("cancelled job")
            .status,
        JobStatus::Cancelled
    );
    assert_eq!(
        cancelled.hold,
        Some(QueueHold::ClearanceRequired { rejected: false })
    );

    install_verified_session(&harness.transport, &site.url("/verify-ok"), "renewed").await;
    let added_job = wait_for_terminal(&harness.engine, &added_submitted.id).await;
    assert_eq!(
        added_job.status,
        JobStatus::Completed,
        "{:?}",
        added_job.error
    );
    let snapshot = harness.engine.snapshot();
    assert_eq!(snapshot.hold, None);
    assert_eq!(
        snapshot
            .jobs
            .iter()
            .find(|job| job.id == cancelled_submitted.id)
            .expect("cancelled job")
            .status,
        JobStatus::Cancelled
    );
    harness.engine.shutdown().await;
}

/// 보류 중에도 앱 종료가 바로 통한다(계약 4).
#[tokio::test]
async fn shutdown_is_immediate_during_a_clearance_hold() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let article_id = 9_820_701u64;
    publish_article(site, article_id, 1);
    site.challenge_path_next(&format!("/articles/{article_id}"), 1);

    let _submitted = submit_one_article(&harness.engine, &article_url(site, article_id)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;

    tokio::time::timeout(Duration::from_secs(3), harness.engine.shutdown())
        .await
        .expect("보류 중에도 종료가 바로 통한다");
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::ClearanceRequired { rejected: false }),
        "종료는 보류 상태를 저장하지 않는다"
    );
}

// ---------------------------------------------------------------------------
// 네트워크 보류: 실제 전송을 감싸 예산 소진과 확인 결과를 주입한다.
// ---------------------------------------------------------------------------

struct NetworkGate {
    inner: Arc<ReqwestSiteTransport>,
    down: AtomicBool,
    fetches: AtomicUsize,
    probes: AtomicUsize,
    probe_paths: Mutex<Vec<String>>,
    probe_gate: Mutex<Option<Arc<tokio::sync::Notify>>>,
}

impl NetworkGate {
    fn new(inner: Arc<ReqwestSiteTransport>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            down: AtomicBool::new(true),
            fetches: AtomicUsize::new(0),
            probes: AtomicUsize::new(0),
            probe_paths: Mutex::new(Vec::new()),
            probe_gate: Mutex::new(None),
        })
    }

    fn recover(&self) {
        self.down.store(false, Ordering::SeqCst);
    }

    fn probe_paths(&self) -> Vec<String> {
        self.probe_paths.lock().expect("probe paths lock").clone()
    }

    fn hold_probes(&self, gate: Arc<tokio::sync::Notify>) {
        *self.probe_gate.lock().expect("probe gate lock") = Some(gate);
    }

    fn release_probes(&self) {
        *self.probe_gate.lock().expect("probe gate lock") = None;
    }
}

#[async_trait]
impl SiteTransport for NetworkGate {
    async fn fetch(&self, request: SiteRequest) -> Result<SiteResponse, TransportError> {
        self.fetches.fetch_add(1, Ordering::SeqCst);
        if self.down.load(Ordering::SeqCst) {
            return Err(TransportError::ConnectionResetExhausted);
        }
        self.inner.fetch(request).await
    }

    fn session_generation(&self) -> u64 {
        self.inner.session_generation()
    }

    fn session_changes(&self) -> watch::Receiver<u64> {
        self.inner.session_changes()
    }

    fn connection_probe_interval(&self) -> Duration {
        self.inner.connection_probe_interval()
    }

    async fn probe(&self, request: SiteRequest) -> bool {
        self.probes.fetch_add(1, Ordering::SeqCst);
        self.probe_paths
            .lock()
            .expect("probe paths lock")
            .push(request.url.path().to_string());
        let gate = self.probe_gate.lock().expect("probe gate lock").clone();
        if let Some(gate) = gate {
            gate.notified().await;
        }
        if self.down.load(Ordering::SeqCst) {
            return false;
        }
        self.inner.probe(request).await
    }
}

struct GateHarness {
    engine: DownloaderEngine,
    site: TestSite,
    gate: Arc<NetworkGate>,
    clearance: Arc<TestClearanceProvider>,
    _downloads: tempfile::TempDir,
}

impl GateHarness {
    async fn start(probe_interval: Duration) -> Self {
        let site = TestSite::start().await;
        let inner = Arc::new(
            ReqwestSiteTransport::with_policy(
                SiteOrigin::from_url(site.base_url()).expect("site origin"),
                Duration::from_secs(5),
                fast_retry_with_probe_interval(probe_interval),
            )
            .expect("test transport"),
        );
        let gate = NetworkGate::new(inner);
        let downloads = tempfile::tempdir().expect("temp root");
        let config = EngineConfig::new(site.base_url().clone(), downloads.path().join("downloads"))
            .expect("engine config");
        let clearance = TestClearanceProvider::new();
        let engine = DownloaderEngine::open(
            config,
            downloads.path().join("data"),
            gate.clone(),
            clearance.clone(),
        )
        .await
        .expect("open engine");
        Self {
            engine,
            site,
            gate,
            clearance,
            _downloads: downloads,
        }
    }

    fn download_root(&self) -> std::path::PathBuf {
        self._downloads.path().join("downloads")
    }
}

async fn wait_for_condition(label: &str, mut condition: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        if condition() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {label}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// 예산이 바닥나면 작업을 실패시키지 않고 네트워크 보류를 건다. 보류 중에는
/// 확인 요청만 보내고, 연결되면 보류를 풀고 기다리던 요청부터 이어간다(계약 10).
#[tokio::test]
async fn an_exhausted_connection_budget_holds_the_queue_and_recovers_through_probes() {
    let harness = GateHarness::start(Duration::from_millis(30)).await;
    harness
        .engine
        .update_settings(hentaipaw_engine::Settings {
            download_root: harness.download_root(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
        })
        .await
        .expect("save test settings");
    let article_id = 9_821_001u64;
    let paths = publish_article(&harness.site, article_id, 3);

    let submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, article_id)).await;
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert!(
        matches!(
            waiting.status,
            JobStatus::Resolving | JobStatus::Downloading
        ),
        "보류 중 작업은 실패하지 않는다: {:?}",
        waiting.status
    );
    assert!(waiting.error.is_none());
    assert_eq!(
        harness.clearance.calls(),
        0,
        "네트워크 보류는 인증 흐름을 부르지 않는다"
    );
    assert_eq!(
        harness.gate.fetches.load(Ordering::SeqCst),
        1,
        "보류 중에는 새 요청을 보내지 않는다"
    );
    assert_eq!(
        request_count(&harness.site, &format!("/articles/{article_id}")),
        0
    );

    // 확인 요청이 일정 간격으로 나가고, 실패하는 동안 보류가 유지된다.
    wait_for_condition("the first probe", || {
        harness.gate.probes.load(Ordering::SeqCst) >= 1
    })
    .await;
    let probes_after_first = harness.gate.probes.load(Ordering::SeqCst);
    wait_for_condition("a later probe", || {
        harness.gate.probes.load(Ordering::SeqCst) > probes_after_first
    })
    .await;
    assert_eq!(
        harness.engine.snapshot().hold,
        Some(QueueHold::NetworkBlocked)
    );
    assert_eq!(harness.gate.fetches.load(Ordering::SeqCst), 1);
    assert!(
        harness
            .gate
            .probe_paths()
            .iter()
            .all(|path| path == &format!("/articles/{article_id}")),
        "확인 요청은 기다리는 작업의 요청이다"
    );

    // 연결이 돌아오면 다음 확인이 보류를 풀고, 기다리던 요청부터 이어진다.
    harness.gate.recover();
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "{:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 3);
    assert_eq!(harness.engine.snapshot().hold, None);
    assert_eq!(request_count(&harness.site, &paths[0]), 1);
    assert_eq!(request_count(&harness.site, &paths[2]), 1);
    assert!(harness.gate.probes.load(Ordering::SeqCst) >= 2);
    harness.engine.shutdown().await;
}

/// 확인하던 작업을 사용자가 멈추면 기다리는 다른 작업이 이어서 확인한다(계약 10).
#[tokio::test]
async fn pausing_the_probing_job_hands_the_connection_check_to_another_waiting_job() {
    let harness = GateHarness::start(Duration::from_millis(30)).await;
    harness
        .engine
        .update_settings(hentaipaw_engine::Settings {
            download_root: harness.download_root(),
            metadata_sidecars: true,
            output_template: "{id}".to_string(),
        })
        .await
        .expect("save test settings");
    let first = 9_821_101u64;
    let second = 9_821_102u64;
    let first_paths = publish_article(&harness.site, first, 1);
    let second_paths = publish_article(&harness.site, second, 1);
    let probe_gate = Arc::new(tokio::sync::Notify::new());
    harness.gate.hold_probes(Arc::clone(&probe_gate));

    let first_submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, first)).await;
    let second_submitted =
        submit_one_article(&harness.engine, &article_url(&harness.site, second)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::NetworkBlocked)
    })
    .await;

    // 첫 확인 요청이 어느 작업의 요청인지 보고, 그 작업을 일시정지한다.
    wait_for_condition("the first probe is held", || {
        harness.gate.probes.load(Ordering::SeqCst) >= 1
    })
    .await;
    let probing_path = harness.gate.probe_paths()[0].clone();
    let probing_job = harness
        .engine
        .snapshot()
        .jobs
        .iter()
        .find(|job| probing_path.ends_with(&format!("/{}", job.article_id)))
        .expect("the probe belongs to a waiting job")
        .id
        .clone();
    let other_job = if probing_job == first_submitted.id {
        second_submitted.id.clone()
    } else {
        first_submitted.id.clone()
    };

    let paused_snapshot = tokio::time::timeout(
        Duration::from_secs(3),
        harness.engine.pause_job(&probing_job),
    )
    .await
    .expect("확인 중인 작업도 바로 일시정지된다")
    .expect("pause is accepted");
    assert_eq!(paused_snapshot.hold, Some(QueueHold::NetworkBlocked));
    assert_eq!(
        paused_snapshot
            .jobs
            .iter()
            .find(|job| job.id == probing_job)
            .expect("paused job")
            .status,
        JobStatus::Paused
    );

    // 이제 다른 작업이 이어서 확인한다. 연결을 돌려주면 그 작업이 이어서 끝난다.
    harness.gate.recover();
    harness.gate.release_probes();
    probe_gate.notify_one();
    let completed_other = wait_for_terminal(&harness.engine, &other_job).await;
    assert_eq!(
        completed_other.status,
        JobStatus::Completed,
        "{:?}",
        completed_other.error
    );
    assert_eq!(harness.engine.snapshot().hold, None);
    assert!(
        harness.gate.probes.load(Ordering::SeqCst) >= 2,
        "멈춘 확인을 다른 작업이 이어서 한다"
    );
    assert!(
        harness
            .gate
            .probe_paths()
            .iter()
            .any(|path| probing_path != *path),
        "다른 작업의 요청으로 확인한다"
    );

    // 일시정지한 작업은 보류가 풀려도 일시정지로 남는다.
    let paused = harness
        .engine
        .snapshot()
        .jobs
        .into_iter()
        .find(|job| job.id == probing_job)
        .expect("paused job");
    assert_eq!(paused.status, JobStatus::Paused);
    let other_paths = if other_job == first_submitted.id {
        &first_paths
    } else {
        &second_paths
    };
    assert_eq!(request_count(&harness.site, &other_paths[0]), 1);
    harness.engine.shutdown().await;
}
