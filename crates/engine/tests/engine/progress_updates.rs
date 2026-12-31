//! 엔진 진행률·속도·revision 계약(#14) 시험.
//!
//! 실제 SQLite, 임시 폴더, 공용 `TestSite` 로컬 HTTP 서버를 쓴다. 응답 게이트,
//! 챌린지, 본문 청크 간격 전송으로 여러 작업의 동시 다운로드와 속도·진행률 갱신,
//! 상태 변경 전달, revision 사슬을 관찰한다.

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hentaipaw_engine::{
    DownloadJob, DownloaderEngine, EngineSnapshot, EngineUpdate, ErrorCode, JobProgress,
    JobProgressEntry, JobProgressUpdate, JobStatus, QueueHold,
};
use tokio::sync::{broadcast, watch};

use crate::support::{
    article_url, install_verified_session, large_webp, publish_article, request_count,
    save_slide_limit, track_snapshots, viewer_path, wait_for_condition, EngineHarness,
    SnapshotTracker, TestArticle, TestResponse, TestSite, STALL_TIMEOUT,
};

// ---------------------------------------------------------------------------
// UI 규칙을 재현하는 추적기 도우미 (`support::SnapshotTracker` 사용)
// ---------------------------------------------------------------------------

async fn advance_tracker_until<F>(
    tracker: &mut SnapshotTracker,
    engine: &DownloaderEngine,
    updates: &mut broadcast::Receiver<EngineUpdate>,
    label: &str,
    timeout: Duration,
    mut predicate: F,
) -> EngineSnapshot
where
    F: FnMut(&EngineSnapshot) -> bool,
{
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        if predicate(&tracker.snapshot) {
            return tracker.snapshot.clone();
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out advancing tracker for {label}; revision={}, jobs={:?}",
            tracker.snapshot.revision,
            tracker
                .snapshot
                .jobs
                .iter()
                .map(|job| (job.id.clone(), job.status, job.progress))
                .collect::<Vec<_>>()
        );
        let applied = tokio::time::timeout(remaining, tracker.next(engine, updates))
            .await
            .expect("timed out receiving an update for the tracker");
        assert!(
            applied,
            "update channel closed while advancing tracker for {label}"
        );
    }
}

fn drain_tracker_pending(
    tracker: &mut SnapshotTracker,
    engine: &DownloaderEngine,
    updates: &mut broadcast::Receiver<EngineUpdate>,
) {
    loop {
        match updates.try_recv() {
            Ok(update) => {
                tracker.apply(update, || engine.snapshot());
            }
            Err(broadcast::error::TryRecvError::Empty)
            | Err(broadcast::error::TryRecvError::Closed) => break,
            Err(broadcast::error::TryRecvError::Lagged(_)) => {
                tracker.snapshot = engine.snapshot();
                tracker.missed += 1;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 테스트 하네스와 공용 도우미
// ---------------------------------------------------------------------------

/// Article 문서와 **Slide** 응답을 게시한 뒤, 모든 **Slide**를 같은 본문·청크
/// 간격으로 나눠 보내게 덮어쓰고 Slide 경로를 순서대로 돌려준다.
fn publish_chunked_article(
    site: &TestSite,
    article_id: u64,
    slide_count: u32,
    body: &[u8],
    chunks: usize,
    gap: Duration,
) -> Vec<String> {
    let paths = publish_article(site, article_id, slide_count);
    for path in &paths {
        site.serve(path, TestResponse::bytes(body.to_vec()).chunks(chunks, gap));
    }
    paths
}

fn progress(completed: u32, total: Option<u32>, bytes_per_second: Option<u64>) -> JobProgress {
    JobProgress {
        completed,
        total,
        bytes_per_second,
    }
}

fn observed_speeds(events: &[TimedUpdate], job_id: &str) -> Vec<u64> {
    events
        .iter()
        .filter_map(|event| match &event.update {
            EngineUpdate::Snapshot(snapshot) => snapshot
                .jobs
                .iter()
                .find(|job| job.id == job_id)
                .and_then(|job| job.progress.bytes_per_second),
            EngineUpdate::Progress(update) => update
                .jobs
                .iter()
                .find(|entry| entry.id == job_id)
                .and_then(|entry| entry.progress.bytes_per_second),
        })
        .collect()
}

fn progress_updates(events: &[TimedUpdate]) -> Vec<&JobProgressUpdate> {
    events
        .iter()
        .filter_map(|event| match &event.update {
            EngineUpdate::Progress(update) => Some(update),
            _ => None,
        })
        .collect()
}

fn job<'a>(snapshot: &'a EngineSnapshot, job_id: &str) -> &'a DownloadJob {
    snapshot
        .jobs
        .iter()
        .find(|job| job.id == job_id)
        .unwrap_or_else(|| {
            panic!(
                "job {job_id} missing from snapshot revision {}; jobs={:?}",
                snapshot.revision,
                snapshot
                    .jobs
                    .iter()
                    .map(|job| (job.id.clone(), job.status))
                    .collect::<Vec<_>>()
            )
        })
}

fn job_id_for(snapshot: &EngineSnapshot, article_id: u64) -> String {
    snapshot
        .jobs
        .iter()
        .find(|job| job.article_id == article_id)
        .unwrap_or_else(|| panic!("article {article_id} missing from snapshot"))
        .id
        .clone()
}

async fn wait_for_engine_snapshot<F>(
    engine: &DownloaderEngine,
    label: &str,
    mut predicate: F,
) -> EngineSnapshot
where
    F: FnMut(&EngineSnapshot) -> bool,
{
    let deadline = tokio::time::Instant::now() + STALL_TIMEOUT;
    loop {
        let snapshot = engine.snapshot();
        if predicate(&snapshot) {
            return snapshot;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {label}; revision={}, jobs={:?}",
            snapshot.revision,
            snapshot
                .jobs
                .iter()
                .map(|job| (job.id.clone(), job.status, job.progress))
                .collect::<Vec<_>>()
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

async fn wait_for_all_terminal(
    engine: &DownloaderEngine,
    expected_jobs: usize,
    label: &str,
) -> EngineSnapshot {
    wait_for_engine_snapshot(engine, label, |snapshot| {
        snapshot.jobs.len() == expected_jobs
            && snapshot.jobs.iter().all(|job| job.status.is_terminal())
    })
    .await
}

fn update_revision(update: &EngineUpdate) -> u64 {
    match update {
        EngineUpdate::Snapshot(snapshot) => snapshot.revision,
        EngineUpdate::Progress(progress) => progress.revision,
    }
}

#[derive(Clone)]
struct TimedUpdate {
    at: Instant,
    update: EngineUpdate,
}

/// `subscribe_updates()` 수신자를 즉시 돌려 수신 시각과 갱신을 순서대로 모은다.
#[derive(Clone)]
struct EventLog {
    events: Arc<Mutex<Vec<TimedUpdate>>>,
    version: Arc<watch::Sender<usize>>,
    late_prompt_snapshots: Arc<AtomicUsize>,
}

impl EventLog {
    fn spawn(
        mut receiver: broadcast::Receiver<EngineUpdate>,
    ) -> (Self, tokio::task::JoinHandle<()>) {
        let (version, _receiver) = watch::channel(0usize);
        let events = Arc::new(Mutex::new(Vec::new()));
        let log = Self {
            events: Arc::clone(&events),
            version: Arc::new(version),
            late_prompt_snapshots: Arc::new(AtomicUsize::new(0)),
        };
        let task_log = log.clone();
        let handle = tokio::spawn(async move {
            loop {
                match receiver.recv().await {
                    Ok(update) => {
                        let mut guard = events.lock().expect("event log lock");
                        guard.push(TimedUpdate {
                            at: Instant::now(),
                            update,
                        });
                        let next = guard.len();
                        drop(guard);
                        task_log.version.send_replace(next);
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        panic!(
                            "progress update collector lagged by {skipped} updates; the 256-slot channel overflowed"
                        );
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        (log, handle)
    }

    fn events(&self) -> Vec<TimedUpdate> {
        self.events.lock().expect("event log lock").clone()
    }

    fn len(&self) -> usize {
        self.events.lock().expect("event log lock").len()
    }

    /// 지연 표본을 하나 기록하고, 이 수집기에서 누적된 지연 횟수를 돌려준다.
    fn record_late_prompt_snapshot(&self) -> usize {
        self.late_prompt_snapshots.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// `from`번째 이후 갱신 중 조건을 만족하는 첫 갱신이 수집될 때까지 기다린다.
    async fn wait_for_from<F>(
        &self,
        from: usize,
        label: &str,
        timeout: Duration,
        mut predicate: F,
    ) -> (usize, TimedUpdate)
    where
        F: FnMut(&TimedUpdate) -> bool,
    {
        let deadline = tokio::time::Instant::now() + timeout;
        let mut version = self.version.subscribe();
        loop {
            {
                let events = self.events.lock().expect("event log lock");
                for (index, event) in events.iter().enumerate().skip(from) {
                    if predicate(event) {
                        return (index, event.clone());
                    }
                }
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for {label}; collected {} events, recent revisions={:?}",
                self.len(),
                self.events()
                    .iter()
                    .rev()
                    .take(8)
                    .map(|event| update_revision(&event.update))
                    .collect::<Vec<_>>()
            );
            let _ = tokio::time::timeout(remaining, version.changed()).await;
        }
    }
}

/// 발행 순서대로 갱신을 적용하며 revision 사슬과 Progress 항목 규칙을 검증한다.
struct OrderedObserver {
    snapshot: EngineSnapshot,
}

impl OrderedObserver {
    fn new(initial: EngineSnapshot) -> Self {
        Self { snapshot: initial }
    }

    fn apply(&mut self, timed: &TimedUpdate) {
        let previous_revision = self.snapshot.revision;
        match &timed.update {
            EngineUpdate::Snapshot(next) => {
                assert_eq!(
                    next.revision,
                    previous_revision + 1,
                    "전체 Snapshot revision은 직전 발행({previous_revision})에서 정확히 1 커져야 한다: next={next:?}"
                );
                self.snapshot = next.clone();
            }
            EngineUpdate::Progress(progress) => {
                assert_eq!(
                    progress.revision,
                    previous_revision + 1,
                    "Progress revision은 직전 발행({previous_revision})에서 정확히 1 커져야 한다: {progress:?}"
                );
                assert_eq!(
                    progress.base_revision, previous_revision,
                    "Progress.baseRevision은 바로 앞 발행 revision({previous_revision})과 같아야 한다: {progress:?}"
                );
                assert!(
                    !progress.jobs.is_empty(),
                    "값이 바뀐 작업이 없으면 Progress를 발행하지 않는다: {progress:?}"
                );
                let mut seen = HashSet::new();
                for entry in &progress.jobs {
                    assert!(
                        seen.insert(entry.id.as_str()),
                        "한 Progress에 같은 작업이 두 번 실렸다: {progress:?}"
                    );
                    let job_position = self.snapshot.jobs.iter().position(|job| job.id == entry.id);
                    let Some(job_index) = job_position else {
                        let current = self
                            .snapshot
                            .jobs
                            .iter()
                            .map(|job| (job.id.clone(), job.status))
                            .collect::<Vec<_>>();
                        panic!(
                            "revision {} Progress가 현재 상태에 없는 작업 {}를 가리킨다(끝난 작업이나 없어진 작업을 되살리면 안 된다): 현재 jobs={:?}",
                            progress.revision, entry.id, current
                        );
                    };
                    let job = &mut self.snapshot.jobs[job_index];
                    assert_eq!(
                        job.status,
                        JobStatus::Downloading,
                        "Progress는 받는 중인 작업만 바꿔야 하는데 {}는 {:?}이다: {progress:?}",
                        entry.id,
                        job.status
                    );
                    let previous = job.progress;
                    assert_ne!(
                        entry.progress, previous,
                        "Progress는 바뀐 작업만 담는다: {}의 progress가 직전 값({previous:?})과 같다: {progress:?}",
                        entry.id
                    );
                    assert!(
                        entry.progress.completed >= previous.completed,
                        "{}의 완료 수가 뒤로 갔다: {} -> {} ({progress:?})",
                        entry.id,
                        previous.completed,
                        entry.progress.completed
                    );
                    assert_eq!(
                        entry.progress.total, previous.total,
                        "받는 중에 total이 바뀌면 안 된다: {} {:?} -> {:?}",
                        entry.id, previous.total, entry.progress.total
                    );
                    job.progress = entry.progress;
                }
                self.snapshot.revision = progress.revision;
            }
        }
    }
}

fn replay_events(initial: &EngineSnapshot, events: &[TimedUpdate]) -> OrderedObserver {
    let mut observer = OrderedObserver::new(initial.clone());
    for event in events {
        observer.apply(event);
    }
    observer
}

/// 응답 revision과 같은 갱신이 수집되었는지 기다리고, 그다음 갱신으로 사슬을 확인한다.
async fn wait_for_revision(
    log: &EventLog,
    from: usize,
    revision: u64,
    label: &str,
    timeout: Duration,
) -> (usize, TimedUpdate) {
    log.wait_for_from(from, label, timeout, |event| {
        update_revision(&event.update) == revision
    })
    .await
}

async fn assert_next_update_chains(
    log: &EventLog,
    previous_index: usize,
    previous_revision: u64,
    label: &str,
) -> (usize, TimedUpdate) {
    let (next_index, next) = log
        .wait_for_from(
            previous_index + 1,
            &format!("update after {label}"),
            STALL_TIMEOUT,
            |_| true,
        )
        .await;
    let next_revision = update_revision(&next.update);
    assert_eq!(
        next_revision,
        previous_revision + 1,
        "{label} 뒤 첫 갱신 revision이 정확히 1 커야 한다: 이전={previous_revision}, 다음={next_revision}"
    );
    if let EngineUpdate::Progress(progress) = &next.update {
        assert_eq!(
            progress.base_revision, previous_revision,
            "{label} 뒤 Progress.baseRevision이 직전 revision과 달라졌다: {progress:?}"
        );
    }
    (next_index, next)
}

/// 최근 Progress tick 간격(최근 4개 간격의 최솟값)을 구한다.
///
/// 진행률 발행은 앱 전체 125ms 간격이지만 느린 CI에서는 tick 자체가 밀릴 수 있다.
/// 그래서 고정된 절대 상한 대신 최근 tick 간격을 기준으로 "즉시 발행"과 "다음
/// tick까지 대기"를 상대적으로 가른다. 최솟값을 쓰면 다른 국면 사이의 긴 공백이
/// 섞여 상한이 지나치게 느슨해지는 것을 막고, 표본이 없으면 계약 간격 125ms를 쓴다.
fn recent_progress_tick_gap(log: &EventLog, before: Instant) -> Duration {
    let times: Vec<Instant> = log
        .events()
        .iter()
        .filter(|event| event.at <= before && matches!(&event.update, EngineUpdate::Progress(_)))
        .map(|event| event.at)
        .collect();
    let gaps: Vec<Duration> = times
        .windows(2)
        .map(|pair| pair[1].duration_since(pair[0]))
        .collect();
    let recent_start = gaps.len().saturating_sub(4);
    gaps[recent_start..]
        .iter()
        .copied()
        .min()
        .unwrap_or(Duration::from_millis(125))
}

/// 상태 변경 Snapshot이 다음 진행률 tick을 기다리지 않고 즉시 도착했는지 본다.
///
/// 호출 전에 명령마다 신선한 Progress tick을 기다리므로, 정상 구현은 tick 간격과
/// 관계없이 명령 처리 직후 발행해 수 ms~수십 ms 안에 도착한다. tick까지 미루는
/// 구현은 신선한 tick 직후 명령을 시작해도 다음 tick까지 약 tick 간격만큼 늦는다.
/// 임계값은 tick 간격의 0.6배(0.5~0.75 사이)로 두어 두 경우를 가르고, 부하
/// 스파이크로 한 번 늦어진 표본은 통과시키되 같은 수집기에서 두 번째 지연부터
/// 실패시켜 상태 변경을 tick까지 미루는 구현을 잡는다.
fn assert_prompt_snapshot(log: &EventLog, label: &str, started: Instant, arrived_at: Instant) {
    let delay = arrived_at.duration_since(started);
    let tick_gap = recent_progress_tick_gap(log, started);
    let limit = tick_gap * 3 / 5;
    if delay > limit {
        let late = log.record_late_prompt_snapshot();
        assert!(
            late <= 1,
            "{label} Snapshot이 진행률 tick을 기다린 것으로 보인다: delay={delay:?}, 최근 Progress tick 간격={tick_gap:?}, 허용 상한={limit:?} (지연 표본 {late}회)"
        );
    }
}

/// 지난·중복 갱신을 추적기에 적용해도 버려지고 상태가 그대로인지 확인한다.
fn assert_discarded(
    tracker: &mut SnapshotTracker,
    update: EngineUpdate,
    expected: &EngineSnapshot,
    label: &str,
) {
    let applied = tracker.apply(update, || {
        panic!("{label}: revision <= own은 재동기화하지 않는다")
    });
    assert!(!applied, "{label}: 지난 갱신은 버려야 한다");
    assert_eq!(
        tracker.snapshot, *expected,
        "{label}: 지난 갱신이 최종 상태를 바꿨다"
    );
}

// ---------------------------------------------------------------------------
// 계약 1: 다작업·많은 Slide 동시 다운로드의 초당 갱신 수와 수렴
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_jobs_emit_bounded_progress_updates_and_converge() {
    let harness = EngineHarness::start().await;
    // 작업끼리의 진행률 발행과 수렴을 보는 시험이라 Slide는 하나씩 받는다.
    save_slide_limit(&harness.engine, 1).await;
    let site = &harness.site;
    let (first_article, second_article) = (9_940_100u64, 9_940_101u64);
    let slide_bytes = large_webp(32 * 1024);
    // 32KB를 8청크(15ms)로 보내 한 Slide가 약 130~140ms다. 20개 A가 먼저 끝나고
    // 28개 B가 약 1초 더 이어져, 두 작업이 함께 바뀌는 구간과 B 단독 구간을 본다.
    publish_chunked_article(
        site,
        first_article,
        20,
        &slide_bytes,
        8,
        Duration::from_millis(15),
    );
    publish_chunked_article(
        site,
        second_article,
        28,
        &slide_bytes,
        8,
        Duration::from_millis(15),
    );

    let updates = harness.engine.subscribe_updates();
    let (log, collector) = EventLog::spawn(updates);
    let initial = harness.engine.snapshot();

    let input = format!(
        "{} {}",
        article_url(site, first_article),
        article_url(site, second_article)
    );
    let submitted = harness
        .engine
        .submit_text(&input)
        .await
        .expect("submit two Articles");
    assert_eq!(submitted.added.len(), 2);
    let first_id = job_id_for(&submitted.snapshot, first_article);
    let second_id = job_id_for(&submitted.snapshot, second_article);

    wait_for_all_terminal(&harness.engine, 2, "both concurrent jobs").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let events = log.events();
    collector.abort();
    let final_snapshot = harness.engine.snapshot();

    // OrderedObserver가 revision +1, baseRevision, 바뀐 작업만, 완료 수 비감소,
    // 받는 중인 작업만을 검증하고, 재구성 결과가 최종 스냅샷과 같은지 본다.
    let observer = replay_events(&initial, &events);
    assert_eq!(
        observer.snapshot, final_snapshot,
        "모든 갱신을 적용한 상태가 엔진 최종 스냅샷과 달라졌다"
    );
    for job in &final_snapshot.jobs {
        assert_eq!(job.status, JobStatus::Completed, "{job:?}");
        assert_eq!(
            job.progress.completed,
            job.progress.total.unwrap_or(0),
            "모든 Slide가 완료로 집계되어야 한다: {job:?}"
        );
        assert_eq!(
            job.progress.bytes_per_second, None,
            "완료 스냅샷의 속도는 null이어야 한다: {job:?}"
        );
    }
    assert_eq!(job(&final_snapshot, &first_id).progress.total, Some(20));
    assert_eq!(job(&final_snapshot, &second_id).progress.total, Some(28));

    let progress_times: Vec<Instant> = events
        .iter()
        .filter_map(|event| matches!(&event.update, EngineUpdate::Progress(_)).then_some(event.at))
        .collect();
    assert!(
        progress_times.len() >= 20,
        "Progress 갱신이 너무 적다: {}회",
        progress_times.len()
    );
    // 어느 1초 구간에서도 Progress 갱신은 10회를 넘지 않는다(앱 전체 125ms 간격).
    for (index, start) in progress_times.iter().enumerate() {
        let count = progress_times[index..]
            .iter()
            .take_while(|&&at| at.duration_since(*start) < Duration::from_secs(1))
            .count();
        assert!(
            count <= 10,
            "1초 구간에 Progress 갱신이 {count}회 나왔다(상한 10회): index {index}"
        );
    }

    let first_terminal_index = events
        .iter()
        .position(|event| {
            matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.status.is_terminal()))
        })
        .expect("터미널 Snapshot을 받지 못했다");
    let first_terminal_snapshot = match &events[first_terminal_index].update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    let finished_id = first_terminal_snapshot
        .jobs
        .iter()
        .find(|job| job.status.is_terminal())
        .expect("terminal job")
        .id
        .clone();
    let remaining_id = if finished_id == first_id {
        second_id.clone()
    } else {
        first_id.clone()
    };
    assert_eq!(
        job(first_terminal_snapshot, &remaining_id).status,
        JobStatus::Downloading,
        "짧은 작업이 끝난 직후 긴 작업은 아직 받는 중이어야 한다"
    );

    // 값이 계속 바뀌는 구간(첫 터미널 Snapshot 전)의 초당 4회 하한과 상한.
    let active_progress: Vec<&TimedUpdate> = events[..first_terminal_index]
        .iter()
        .filter(|event| matches!(&event.update, EngineUpdate::Progress(_)))
        .collect();
    assert!(
        active_progress.len() >= 12,
        "값이 바뀌는 동안 Progress 갱신이 너무 적다: {}회",
        active_progress.len()
    );
    let active_span = active_progress
        .last()
        .expect("active progress")
        .at
        .duration_since(active_progress.first().expect("active progress").at);
    assert!(
        active_span >= Duration::from_millis(1800),
        "값이 바뀌는 구간이 1.8초 이상이어야 한다: {active_span:?} ({}회)",
        active_progress.len()
    );
    let rate = active_progress.len() as f64 / active_span.as_secs_f64();
    // 125ms 간격 이론값 8회/s의 절반을 하한으로 두어 tick이 밀린 CI에서도 통과하게 한다.
    assert!(
        rate >= 4.0,
        "값이 바뀌는 구간은 초당 4회 이상이어야 한다: {rate:.2}/s ({active_span:?}, {}회)",
        active_progress.len()
    );
    let max_active_gap = active_progress
        .windows(2)
        .map(|pair| pair[1].at.duration_since(pair[0].at))
        .max()
        .unwrap_or_default();
    assert!(
        max_active_gap <= Duration::from_millis(750),
        "값이 바뀌는 구간에서 갱신이 {max_active_gap:?} 멈췄다(정상 125ms)"
    );

    // 두 작업 모두 값이 바뀌는 동안 Progress에 실리고, 받는 중에는 속도가 양수다.
    let mut saw_first = false;
    let mut saw_second = false;
    for event in &active_progress {
        if let EngineUpdate::Progress(update) = &event.update {
            for entry in &update.jobs {
                saw_first |= entry.id == first_id;
                saw_second |= entry.id == second_id;
                assert!(
                    entry.progress.bytes_per_second.is_some_and(|bps| bps > 0),
                    "받는 중인데 속도가 없거나 0이다: {entry:?}"
                );
            }
        }
    }
    assert!(
        saw_first && saw_second,
        "두 작업 모두 값이 바뀌는 동안 Progress에 실려야 한다"
    );

    // 첫 작업이 끝난 뒤에는 끝난 작업을 다시 싣지 않고 남은 작업만 잇는다.
    let tail_progress: Vec<&TimedUpdate> = events[first_terminal_index + 1..]
        .iter()
        .filter(|event| matches!(&event.update, EngineUpdate::Progress(_)))
        .collect();
    assert!(
        !tail_progress.is_empty(),
        "한 작업이 끝난 뒤에도 남은 작업의 진행률 갱신이 이어져야 한다"
    );
    for event in &tail_progress {
        if let EngineUpdate::Progress(update) = &event.update {
            assert!(
                update.jobs.iter().all(|entry| entry.id != finished_id),
                "끝난 작업 {finished_id}이 Progress에 다시 나타났다: {update:?}"
            );
            assert!(
                update.jobs.iter().any(|entry| entry.id == remaining_id),
                "남은 작업 {remaining_id}이 Progress에 빠졌다: {update:?}"
            );
        }
    }
    let tail_times: Vec<Instant> = tail_progress.iter().map(|event| event.at).collect();
    if tail_times.len() >= 2 {
        let span = tail_times[tail_times.len() - 1].duration_since(tail_times[0]);
        if span >= Duration::from_millis(800) {
            let tail_rate = tail_times.len() as f64 / span.as_secs_f64();
            assert!(
                tail_rate >= 4.0,
                "남은 작업 단독 구간 갱신률이 초당 4회 미만이다: {tail_rate:.2}/s ({span:?}, {}회)",
                tail_times.len()
            );
        }
    }

    harness.engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 계약 2·6: 진행률 간격 도중 상태 변경의 즉시 전체 Snapshot 전달과 응답 완전성
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn state_changes_are_delivered_immediately_as_full_snapshots_between_progress_ticks() {
    let harness = EngineHarness::start().await;
    // B 28장·C 8장이 진행률 tick 뒤에도 받는 중이라고 보는 계산이 한 번에 한 Slide를 받는다는 전제에 기댄다.
    save_slide_limit(&harness.engine, 1).await;
    let site = &harness.site;
    let (a_article, b_article, c_article) = (9_940_200u64, 9_940_201u64, 9_940_202u64);
    let slide_bytes = large_webp(16 * 1024);
    // pause·C 제출·cancel 시점마다 신선한 Progress tick을 기다릴 수 있도록 B와 C의
    // Slide 수를 넉넉히 둔다. B가 28장, C가 8장이라 마지막 tick 대기 중에도 받는
    // 작업이 남아 tick이 멈추지 않는다.
    publish_chunked_article(
        site,
        a_article,
        10,
        &slide_bytes,
        8,
        Duration::from_millis(14),
    );
    publish_chunked_article(
        site,
        b_article,
        28,
        &slide_bytes,
        8,
        Duration::from_millis(14),
    );
    publish_chunked_article(
        site,
        c_article,
        8,
        &slide_bytes,
        8,
        Duration::from_millis(14),
    );

    let updates = harness.engine.subscribe_updates();
    let (log, collector) = EventLog::spawn(updates);

    let submitted = harness
        .engine
        .submit_text(&format!(
            "{} {}",
            article_url(site, a_article),
            article_url(site, b_article)
        ))
        .await
        .expect("submit A and B");
    assert_eq!(submitted.added.len(), 2);
    let a_id = job_id_for(&submitted.snapshot, a_article);
    let b_id = job_id_for(&submitted.snapshot, b_article);
    wait_for_engine_snapshot(
        &harness.engine,
        "A와 B가 첫 Slide를 검증하고 속도를 내며 내려받는 상태",
        |snapshot| {
            snapshot.jobs.len() == 2
                && snapshot.jobs.iter().all(|job| {
                    job.status == JobStatus::Downloading && job.progress.bytes_per_second.is_some()
                })
                && job(snapshot, &a_id).progress.completed >= 1
                && job(snapshot, &b_id).progress.completed >= 1
        },
    )
    .await;

    // (1) Progress tick 직후 pause_job: 응답은 모든 작업과 현재 속도를 담고, pause
    //     Snapshot이 즉시 나가 그 revision이 다음 Progress의 baseRevision과 맞물린다.
    log.wait_for_from(
        log.len(),
        "fresh Progress before pause",
        STALL_TIMEOUT,
        |event| {
            matches!(&event.update, EngineUpdate::Progress(update) if update.jobs.iter().any(|entry| (entry.id == a_id || entry.id == b_id) && entry.progress.bytes_per_second.is_some()))
        },
    )
    .await;
    let pause_before = log.len();
    let pause_started = Instant::now();
    let pause_resp = harness.engine.pause_job(&a_id).await.expect("pause A");
    assert_eq!(
        pause_resp.jobs.len(),
        2,
        "pause 응답은 모든 작업을 담아야 한다"
    );
    let paused_a = job(&pause_resp, &a_id);
    assert_eq!(
        (
            paused_a.status,
            paused_a.progress.bytes_per_second,
            paused_a.progress.completed >= 1
        ),
        (JobStatus::Paused, None, true),
        "pause 응답의 A: {paused_a:?}"
    );
    assert!(paused_a.error.is_none());
    assert_eq!(job(&pause_resp, &b_id).status, JobStatus::Downloading);
    assert!(
        job(&pause_resp, &b_id).progress.bytes_per_second.is_some(),
        "pause 응답은 받는 중인 B의 현재 속도를 담아야 한다"
    );
    assert_eq!(
        job(&harness.engine.snapshot(), &a_id)
            .progress
            .bytes_per_second,
        None
    );

    let (pause_event_index, pause_event) = log
        .wait_for_from(
            pause_before,
            "full Snapshot for pause A",
            STALL_TIMEOUT,
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == a_id && job.status == JobStatus::Paused && job.progress.bytes_per_second.is_none())),
        )
        .await;
    let pause_snapshot = match &pause_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_prompt_snapshot(&log, "pause", pause_started, pause_event.at);
    assert!(pause_resp.revision >= pause_snapshot.revision);
    assert_eq!(
        job(pause_snapshot, &a_id),
        paused_a,
        "pause 응답과 발행 Snapshot의 A 상태가 달라졌다"
    );
    assert_eq!(pause_snapshot.jobs.len(), 2);
    assert_eq!(job(pause_snapshot, &b_id).status, JobStatus::Downloading);
    assert!(job(pause_snapshot, &b_id)
        .progress
        .bytes_per_second
        .is_some());
    let (pause_resp_index, _) = wait_for_revision(
        &log,
        pause_before,
        pause_resp.revision,
        "event at pause response revision",
        STALL_TIMEOUT,
    )
    .await;
    assert!(pause_resp_index >= pause_event_index);
    let (after_pause_index, after_pause) =
        assert_next_update_chains(&log, pause_resp_index, pause_resp.revision, "pause A").await;
    let after_pause_progress = match &after_pause.update {
        EngineUpdate::Progress(update) => update,
        other => panic!("pause 뒤 첫 갱신은 B의 Progress여야 한다: {other:?}"),
    };
    assert_eq!(
        after_pause_progress.base_revision, pause_resp.revision,
        "pause 응답 revision이 다음 Progress baseRevision과 맞아야 한다"
    );
    assert!(
        after_pause_progress
            .jobs
            .iter()
            .all(|entry| entry.id != a_id)
            && after_pause_progress
                .jobs
                .iter()
                .any(|entry| entry.id == b_id),
        "pause 뒤 Progress는 B만 담아야 한다: {after_pause_progress:?}"
    );

    // pause 직후에도 B의 Progress는 이어지고 A의 속도는 null로 남는다.
    // 250ms 같은 절대 시간에 기대지 않고, pause 뒤 첫 Progress 다음에도 B의
    // Progress가 도착하는지 조건으로 확인한다.
    log.wait_for_from(
        after_pause_index + 1,
        "pause 뒤 다음 B Progress",
        STALL_TIMEOUT,
        |event| {
            matches!(
                &event.update,
                EngineUpdate::Progress(update)
                    if update.jobs.iter().all(|entry| entry.id != a_id)
                        && update.jobs.iter().any(|entry| entry.id == b_id)
            )
        },
    )
    .await;
    assert_eq!(
        job(&harness.engine.snapshot(), &a_id)
            .progress
            .bytes_per_second,
        None
    );

    // (2) pause로 빈 슬롯이 생긴 상태에서 C 제출: 응답은 모든 작업을 담고 발행
    //     Snapshot과 같으며 즉시 온다. 직전 B의 신선한 Progress tick 뒤에 시작한다.
    log.wait_for_from(
        log.len(),
        "fresh Progress before C submission",
        STALL_TIMEOUT,
        |event| matches!(&event.update, EngineUpdate::Progress(update) if update.jobs.iter().any(|entry| entry.id == b_id && entry.progress.bytes_per_second.is_some())),
    )
    .await;
    let before_submit_c = log.len();
    let submit_c_started = Instant::now();
    let submit_c = harness
        .engine
        .submit_text(&article_url(site, c_article))
        .await
        .expect("submit C");
    assert_eq!(submit_c.added.len(), 1);
    let c_id = job_id_for(&submit_c.snapshot, c_article);
    assert_eq!(
        submit_c.snapshot.jobs.len(),
        3,
        "submit 응답은 모든 작업을 담아야 한다"
    );
    assert_eq!(job(&submit_c.snapshot, &a_id).status, JobStatus::Paused);
    assert_eq!(
        job(&submit_c.snapshot, &a_id).progress.bytes_per_second,
        None
    );
    assert_eq!(
        job(&submit_c.snapshot, &b_id).status,
        JobStatus::Downloading
    );
    assert!(
        job(&submit_c.snapshot, &b_id)
            .progress
            .bytes_per_second
            .is_some(),
        "submit 응답에 B의 현재 속도가 있어야 한다"
    );
    assert_eq!(job(&submit_c.snapshot, &c_id).status, JobStatus::Resolving);
    assert_eq!(
        job(&submit_c.snapshot, &c_id).progress.bytes_per_second,
        None
    );
    let (submit_c_index, submit_c_event) = wait_for_revision(
        &log,
        before_submit_c,
        submit_c.snapshot.revision,
        "Snapshot for C submission",
        STALL_TIMEOUT,
    )
    .await;
    assert!(
        matches!(&submit_c_event.update, EngineUpdate::Snapshot(snapshot) if snapshot == &submit_c.snapshot),
        "C 제출 응답 스냅샷과 발행 Snapshot이 달라졌다"
    );
    assert_prompt_snapshot(&log, "C submission", submit_c_started, submit_c_event.at);
    assert_next_update_chains(
        &log,
        submit_c_index,
        submit_c.snapshot.revision,
        "C submission",
    )
    .await;

    // C가 Downloading이 되어 속도가 실린 Progress까지 온다. Downloading 상태 변화는
    // Snapshot이어야 하며, 이후 B와 C가 받는 동안 Progress tick이 이어진다.
    log.wait_for_from(
        submit_c_index + 1,
        "Progress with C's speed",
        STALL_TIMEOUT,
        |event| matches!(&event.update, EngineUpdate::Progress(update) if update.jobs.iter().any(|entry| entry.id == c_id && entry.progress.bytes_per_second.is_some())),
    )
    .await;

    // (3) cancel_job: 응답 완전성, 즉시 Snapshot, 응답 revision과 다음 갱신 사슬.
    //     직전 B 또는 C의 신선한 Progress tick 뒤에 시작한다.
    log.wait_for_from(
        log.len(),
        "fresh Progress before cancel A",
        STALL_TIMEOUT,
        |event| matches!(&event.update, EngineUpdate::Progress(update) if update.jobs.iter().any(|entry| (entry.id == b_id || entry.id == c_id) && entry.progress.bytes_per_second.is_some())),
    )
    .await;
    let before_cancel = log.len();
    let cancel_started = Instant::now();
    let cancel_resp = harness.engine.cancel_job(&a_id).await.expect("cancel A");
    assert_eq!(
        cancel_resp.jobs.len(),
        3,
        "cancel 응답은 모든 작업을 담아야 한다"
    );
    let cancelled_a = job(&cancel_resp, &a_id);
    assert_eq!(
        (cancelled_a.status, cancelled_a.progress.bytes_per_second),
        (JobStatus::Cancelled, None),
        "cancel 응답의 A: {cancelled_a:?}"
    );
    assert!(cancelled_a.error.is_none());
    assert_eq!(job(&cancel_resp, &b_id).status, JobStatus::Downloading);
    assert!(
        job(&cancel_resp, &b_id).progress.bytes_per_second.is_some(),
        "cancel 응답은 받는 중인 B의 현재 속도를 담아야 한다"
    );
    assert!(
        matches!(
            job(&cancel_resp, &c_id).status,
            JobStatus::Downloading | JobStatus::Completed
        ),
        "cancel 응답에 C의 현재 상태가 담겨야 한다"
    );
    let (cancel_event_index, cancel_event) = log
        .wait_for_from(
            before_cancel,
            "full Snapshot for cancel A",
            STALL_TIMEOUT,
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == a_id && job.status == JobStatus::Cancelled && job.progress.bytes_per_second.is_none())),
        )
        .await;
    let cancel_snapshot = match &cancel_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_prompt_snapshot(&log, "cancel A", cancel_started, cancel_event.at);
    assert!(cancel_resp.revision >= cancel_snapshot.revision);
    assert_eq!(job(cancel_snapshot, &a_id), cancelled_a);
    let (cancel_resp_index, _) = wait_for_revision(
        &log,
        before_cancel,
        cancel_resp.revision,
        "event at cancel response revision",
        STALL_TIMEOUT,
    )
    .await;
    assert!(cancel_resp_index >= cancel_event_index);
    assert_next_update_chains(&log, cancel_resp_index, cancel_resp.revision, "cancel A").await;

    // 남은 B와 C가 끝난 뒤 전체 순서를 검증한다: 일시정지/취소된 A가 Progress에
    // 실리지 않음, 완료 수와 최종 상태 일치.
    wait_for_all_terminal(&harness.engine, 3, "A cancelled, B and C completed").await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let events = log.events();
    collector.abort();
    let final_snapshot = harness.engine.snapshot();
    assert_eq!(
        (
            job(&final_snapshot, &a_id).status,
            job(&final_snapshot, &a_id).progress.bytes_per_second
        ),
        (JobStatus::Cancelled, None)
    );
    assert_eq!(
        (
            job(&final_snapshot, &b_id).status,
            job(&final_snapshot, &b_id).progress.completed,
            job(&final_snapshot, &b_id).progress.bytes_per_second
        ),
        (JobStatus::Completed, 28, None)
    );
    assert_eq!(
        (
            job(&final_snapshot, &c_id).status,
            job(&final_snapshot, &c_id).progress.completed,
            job(&final_snapshot, &c_id).progress.bytes_per_second
        ),
        (JobStatus::Completed, 8, None)
    );
    assert!(
        progress_updates(&events).iter().any(|update| {
            update.revision > cancel_snapshot.revision
                && update.jobs.iter().all(|entry| entry.id != a_id)
        }),
        "취소 뒤에도 B/C Progress가 이어지고 A는 빠져야 한다"
    );

    harness.engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 첫 Slide 검증 즉시 전달
// ---------------------------------------------------------------------------

/// 첫 Slide의 검증 기록이 커밋되면 다음 진행률 간격까지 기다리지 않고 바로
/// completed > 0을 알려야 한다. 진행률 ticker가 우연히 깨어나 통과하지 않도록
/// Tokio 시간을 멈추고 runtime이 쉬지 않게 둔 채, 첫 Slide 검증 뒤 worker가
/// 두 번째 Slide 요청을 보낼 때까지 기다린다.
#[tokio::test(start_paused = true)]
async fn first_verified_slide_is_published_without_waiting_for_the_progress_interval() {
    let harness = EngineHarness::start().await;
    // 두 번째 Slide 요청을 첫 Slide 검증의 신호로 쓰므로 Slide를 하나씩 받는다.
    save_slide_limit(&harness.engine, 1).await;
    let site = &harness.site;
    let article_id = 9_940_250u64;
    let paths = publish_article(site, article_id, 2);
    let second_gate = site.hold_response(&paths[1]);

    // 시간이 멈춘 상태에서 runtime이 idle이 되면 Tokio가 125ms ticker를
    // 깨울 수 있으므로, 시험이 끝날 때까지 항상 실행 가능한 작업을 둔다.
    let keep_busy = tokio::spawn(async {
        loop {
            tokio::task::yield_now().await;
        }
    });
    let mut updates = harness.engine.subscribe_updates();
    let submitted = harness
        .engine
        .submit_text(&article_url(site, article_id))
        .await
        .expect("submit two-slide Article");
    assert_eq!(submitted.added.len(), 1);
    let job_id = submitted.added[0].job_id.clone();

    // 두 번째 Slide 요청은 첫 Slide 검증 기록이 커밋된 뒤 worker가 다음
    // Slide로 넘어갔다는 뜻이다. 응답은 게이트에 붙잡아 둔다.
    let deadline = Instant::now() + Duration::from_secs(5);
    while request_count(site, &paths[1]) == 0 {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the second Slide request after the first Slide was verified"
        );
        tokio::task::yield_now().await;
    }

    let mut observed = Vec::new();
    while let Ok(update) = updates.try_recv() {
        observed.push(update);
    }
    keep_busy.abort();
    second_gate.release();
    harness.engine.shutdown().await;

    let first_slide_seen = observed.iter().any(|update| match update {
        EngineUpdate::Snapshot(snapshot) => snapshot.jobs.iter().any(|job| {
            job.id == job_id && job.progress.completed == 1 && job.progress.total == Some(2)
        }),
        EngineUpdate::Progress(progress) => progress.jobs.iter().any(|entry| {
            entry.id == job_id && entry.progress.completed == 1 && entry.progress.total == Some(2)
        }),
    });
    assert!(
        first_slide_seen,
        "첫 Slide 검증 기록이 커밋되면 진행률 간격을 기다리지 않고 completed=1을 알려야 한다: {observed:?}"
    );
}

// ---------------------------------------------------------------------------
// 계약 3·4: revision 사슬, 놓친 갱신 뒤 수렴, 지연·중복 갱신 방어
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn revision_chain_recovers_missed_updates_and_ignores_stale_progress() {
    let harness = EngineHarness::start().await;
    // 연속된 Progress 갱신 사이의 revision 사슬을 보는 시험이라 하나씩 받는다.
    save_slide_limit(&harness.engine, 1).await;
    let site = &harness.site;
    let (a_article, b_article, c_article) = (9_940_300u64, 9_940_301u64, 9_940_302u64);
    let slide_bytes = large_webp(16 * 1024);
    publish_chunked_article(
        site,
        a_article,
        16,
        &slide_bytes,
        8,
        Duration::from_millis(14),
    );
    publish_chunked_article(
        site,
        b_article,
        10,
        &slide_bytes,
        8,
        Duration::from_millis(14),
    );
    publish_chunked_article(
        site,
        c_article,
        5,
        &slide_bytes,
        8,
        Duration::from_millis(14),
    );

    let updates = harness.engine.subscribe_updates();
    let (log, collector) = EventLog::spawn(updates);
    let initial = harness.engine.snapshot();
    let (mut tracker, mut tracker_updates) = track_snapshots(&harness.engine);

    let submitted = harness
        .engine
        .submit_text(&format!(
            "{} {}",
            article_url(site, a_article),
            article_url(site, b_article)
        ))
        .await
        .expect("submit A and B");
    assert_eq!(submitted.added.len(), 2);
    let a_id = job_id_for(&submitted.snapshot, a_article);
    let b_id = job_id_for(&submitted.snapshot, b_article);

    advance_tracker_until(
        &mut tracker,
        &harness.engine,
        &mut tracker_updates,
        "both jobs downloading with speed after their first Slide",
        Duration::from_secs(8),
        |snapshot| {
            snapshot.jobs.len() == 2
                && snapshot.jobs.iter().all(|job| {
                    job.status == JobStatus::Downloading
                        && job.progress.bytes_per_second.is_some()
                        && job.progress.completed >= 1
                })
        },
    )
    .await;

    // UI 소비자가 중간 Progress 3개를 놓친 상황: 받기는 하지만 적용하지 않는다.
    let tracker_before_miss = tracker.snapshot.revision;
    let mut skipped = Vec::new();
    while skipped.len() < 3 {
        let update = tokio::time::timeout(Duration::from_secs(5), tracker_updates.recv())
            .await
            .expect("timed out skipping an update")
            .expect("update channel closed while skipping");
        match &update {
            EngineUpdate::Progress(progress) => skipped.push(progress.revision),
            other => panic!("건너뛰는 동안 Progress만 와야 한다: {other:?}"),
        }
    }
    assert_eq!(
        skipped,
        vec![
            tracker_before_miss + 1,
            tracker_before_miss + 2,
            tracker_before_miss + 3
        ],
        "건너뛴 Progress revision이 연속이어야 한다"
    );

    // 놓친 뒤 첫 갱신은 baseRevision > 추적기 revision이므로 engine.snapshot()으로 재동기화한다.
    let next_update = tokio::time::timeout(Duration::from_secs(5), tracker_updates.recv())
        .await
        .expect("timed out waiting after missed progress")
        .expect("update channel closed after missed progress");
    let next_progress = match &next_update {
        EngineUpdate::Progress(progress) => progress.clone(),
        other => panic!("놓친 뒤 첫 갱신은 Progress여야 한다(두 작업이 아직 받는 중): {other:?}"),
    };
    assert!(
        next_progress.base_revision > tracker_before_miss,
        "놓친 갱신 뒤 baseRevision이 추적기 revision보다 커야 한다"
    );
    let resyncs = std::cell::Cell::new(0usize);
    let applied = tracker.apply(next_update, || {
        resyncs.set(resyncs.get() + 1);
        harness.engine.snapshot()
    });
    assert!(
        applied && resyncs.get() == 1,
        "baseRevision > own이면 engine.snapshot()으로 재동기화해야 한다"
    );
    assert!(
        tracker.snapshot.revision >= next_progress.revision && tracker.snapshot.jobs.len() == 2
    );

    // 슬롯 2개가 A/B로 찬 동안 C를 제출해 대기열에 둔다. A를 취소하면 C가 빈 슬롯을 차지한다.
    let submit_c = harness
        .engine
        .submit_text(&article_url(site, c_article))
        .await
        .expect("submit C while A and B download");
    assert_eq!(submit_c.added.len(), 1);
    let submitted_c_id = job_id_for(&submit_c.snapshot, c_article);
    assert_eq!(
        job(&submit_c.snapshot, &submitted_c_id).status,
        JobStatus::Queued
    );

    tokio::time::sleep(Duration::from_millis(120)).await;
    drain_tracker_pending(&mut tracker, &harness.engine, &mut tracker_updates);
    let before_cancel = harness.engine.snapshot();
    assert_eq!(job(&before_cancel, &a_id).status, JobStatus::Downloading);
    let cancelled = harness.engine.cancel_job(&a_id).await.expect("cancel A");
    assert_eq!(
        (
            job(&cancelled, &a_id).status,
            job(&cancelled, &a_id).progress.bytes_per_second
        ),
        (JobStatus::Cancelled, None)
    );

    advance_tracker_until(
        &mut tracker,
        &harness.engine,
        &mut tracker_updates,
        "A cancelled and B, C completed",
        STALL_TIMEOUT,
        |snapshot| {
            snapshot.jobs.len() == 3
                && job(snapshot, &a_id).status == JobStatus::Cancelled
                && snapshot
                    .jobs
                    .iter()
                    .filter(|job| job.id != a_id)
                    .all(|job| job.status == JobStatus::Completed)
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    drain_tracker_pending(&mut tracker, &harness.engine, &mut tracker_updates);
    let terminal_snapshot = harness.engine.snapshot();
    assert_eq!(
        tracker.snapshot, terminal_snapshot,
        "모든 갱신을 적용한 추적기가 엔진 터미널 스냅샷과 달라졌다"
    );
    let c_id = job_id_for(&terminal_snapshot, c_article);
    assert_eq!(c_id, submitted_c_id);
    assert_eq!(
        (
            job(&terminal_snapshot, &b_id).progress.completed,
            job(&terminal_snapshot, &c_id).progress.completed
        ),
        (10, 5)
    );

    log.wait_for_from(
        0,
        "collector caught up to terminal revision",
        Duration::from_secs(3),
        |event| update_revision(&event.update) == terminal_snapshot.revision,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let events_before_remove = log.events();

    // 끝난/취소된 작업에 대한 이전 Progress·중복·같은 revision 갱신은 추적기가 버린다.
    let old_progress: Vec<JobProgressUpdate> = progress_updates(&events_before_remove)
        .into_iter()
        .cloned()
        .collect();
    assert!(!old_progress.is_empty());
    let stale_b = old_progress
        .iter()
        .find(|update| {
            update
                .jobs
                .iter()
                .any(|entry| entry.id == b_id && entry.progress.completed < 10)
        })
        .expect("B 완료 전 Progress")
        .clone();
    let stale_a = old_progress
        .iter()
        .find(|update| update.jobs.iter().any(|entry| entry.id == a_id))
        .expect("A 받는 중 Progress")
        .clone();
    let mut stale_tracker = SnapshotTracker {
        snapshot: terminal_snapshot.clone(),
        missed: 0,
    };
    assert_discarded(
        &mut stale_tracker,
        EngineUpdate::Progress(stale_b),
        &terminal_snapshot,
        "stale B progress",
    );
    assert_discarded(
        &mut stale_tracker,
        EngineUpdate::Progress(stale_a),
        &terminal_snapshot,
        "stale A progress",
    );
    assert_eq!(
        (
            job(&stale_tracker.snapshot, &b_id).status,
            job(&stale_tracker.snapshot, &b_id).progress.completed,
            job(&stale_tracker.snapshot, &a_id).status
        ),
        (JobStatus::Completed, 10, JobStatus::Cancelled),
        "지난 Progress가 끝난 작업을 되돌렸다"
    );

    let duplicate_last = events_before_remove
        .last()
        .expect("last event")
        .update
        .clone();
    assert_discarded(
        &mut stale_tracker,
        duplicate_last,
        &terminal_snapshot,
        "duplicate snapshot",
    );
    let last_revision = terminal_snapshot.revision;
    let same_revision_stale = JobProgressUpdate {
        base_revision: last_revision.saturating_sub(1),
        revision: last_revision,
        jobs: vec![JobProgressEntry {
            id: b_id.clone(),
            progress: progress(1, Some(10), Some(1)),
        }],
    };
    assert_discarded(
        &mut stale_tracker,
        EngineUpdate::Progress(same_revision_stale),
        &terminal_snapshot,
        "same revision progress",
    );

    // baseRevision이 자기 revision보다 크면 오래된 표본이어도 snapshot()으로 재동기화한다.
    let mut gap_tracker = SnapshotTracker {
        snapshot: terminal_snapshot.clone(),
        missed: 0,
    };
    let mut reloads = 0usize;
    let future_revision = last_revision + 5;
    gap_tracker.apply(
        EngineUpdate::Progress(JobProgressUpdate {
            base_revision: future_revision - 1,
            revision: future_revision,
            jobs: vec![JobProgressEntry {
                id: b_id.clone(),
                progress: progress(0, Some(10), Some(1)),
            }],
        }),
        || {
            reloads += 1;
            terminal_snapshot.clone()
        },
    );
    assert_eq!(
        (reloads, &gap_tracker.snapshot),
        (1, &terminal_snapshot),
        "baseRevision > own이면 재동기화해야 한다"
    );

    // A(취소)와 B(완료)를 목록에서 제거한다. C는 완료 상태로 남긴다.
    let removed_a = harness.engine.remove_job(&a_id).await.expect("remove A");
    assert!(removed_a.jobs.iter().all(|job| job.id != a_id));
    let removed_b = harness.engine.remove_job(&b_id).await.expect("remove B");
    assert!(removed_b.jobs.iter().all(|job| job.id != b_id));
    wait_for_engine_snapshot(
        &harness.engine,
        "only completed C remains after removals",
        |snapshot| {
            snapshot.jobs.len() == 1
                && snapshot.jobs[0].id == c_id
                && snapshot.jobs[0].status == JobStatus::Completed
        },
    )
    .await;
    tokio::time::sleep(Duration::from_millis(120)).await;
    drain_tracker_pending(&mut tracker, &harness.engine, &mut tracker_updates);
    let final_snapshot = harness.engine.snapshot();
    assert_eq!(
        tracker.snapshot, final_snapshot,
        "제거 갱신까지 적용한 추적기가 최종 스냅샷과 달라졌다"
    );
    assert_eq!(
        (
            final_snapshot.jobs.len(),
            final_snapshot.jobs[0].progress.completed,
            final_snapshot.jobs[0].progress.bytes_per_second
        ),
        (1, 5, None)
    );

    // 없어진 A/B와 끝난 C의 오래된 Progress를 최종 상태에 적용해도 되살아나거나 되돌아가지 않는다.
    let mut stale_after_remove = SnapshotTracker {
        snapshot: final_snapshot.clone(),
        missed: 0,
    };
    for stale in old_progress {
        assert_discarded(
            &mut stale_after_remove,
            EngineUpdate::Progress(stale),
            &final_snapshot,
            "stale progress after remove",
        );
    }
    assert!(
        stale_after_remove
            .snapshot
            .jobs
            .iter()
            .all(|job| job.id != a_id && job.id != b_id),
        "끝난 작업이나 없어진 작업이 다시 나타났다"
    );
    assert_eq!(stale_after_remove.snapshot.jobs[0].progress.completed, 5);

    log.wait_for_from(
        0,
        "collector caught up after removals",
        Duration::from_secs(3),
        |event| update_revision(&event.update) == final_snapshot.revision,
    )
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let all_events = log.events();
    let observer = replay_events(&initial, &all_events);
    assert_eq!(
        observer.snapshot, final_snapshot,
        "제거 뒤 전체 발행 순서 재구성이 최종 스냅샷과 달라졌다"
    );
    assert_eq!(
        final_snapshot.revision,
        all_events
            .last()
            .map(|event| update_revision(&event.update))
            .expect("last event")
    );

    collector.abort();
    harness.engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 계약 5: 큰 Slide 하나의 본문 바이트만 센 속도와 문서 요청 제외
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_large_slow_slide_reports_body_only_speed_while_completed_stays_zero() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let article_id = 9_940_400u64;
    let slide_total = 220 * 1024usize;
    let paths = publish_article(site, article_id, 1);
    let slide_path = &paths[0];
    site.serve(
        slide_path,
        TestResponse::bytes(large_webp(slide_total)).chunks(22, Duration::from_millis(110)),
    );
    // 문서 두 개를 각각 400KB로 키운다. Slide 하나(220KB)보다 커서 문서 바이트가
    // 속도에 섞이면 아래 상한을 확실히 넘는다.
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![site.url(slide_path)];
    let padding = format!("<!--{}-->", "x".repeat(400 * 1024));
    let article_html = format!("{}{padding}", article.article_html());
    let viewer_html = format!("{}{padding}", article.viewer_html());
    assert!(article_html.len() > slide_total && viewer_html.len() > slide_total);
    site.serve_html(&format!("/articles/{article_id}"), article_html);
    site.serve_html(&viewer_path(article_id), viewer_html);

    let updates = harness.engine.subscribe_updates();
    let (log, collector) = EventLog::spawn(updates);
    let submitted = harness
        .engine
        .submit_text(&article_url(site, article_id))
        .await
        .expect("submit large slow Slide Article");
    assert_eq!(submitted.added.len(), 1);
    let job_id = submitted.added[0].job_id.clone();

    // 첫 Slide 본문을 받기 전 Downloading 스냅샷: completed 0, total 1, 속도 null.
    let (downloading_index, downloading_event) = log
        .wait_for_from(
            0,
            "Downloading Snapshot before the first Slide byte",
            Duration::from_secs(8),
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == job_id && job.status == JobStatus::Downloading)),
        )
        .await;
    let downloading_snapshot = match &downloading_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_eq!(
        job(downloading_snapshot, &job_id).progress,
        progress(0, Some(1), None)
    );

    let (terminal_index, terminal_event) = log
        .wait_for_from(
            downloading_index + 1,
            "Completed Snapshot for the large slow Slide",
            STALL_TIMEOUT,
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == job_id && job.status == JobStatus::Completed)),
        )
        .await;
    let terminal_snapshot = match &terminal_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_eq!(
        job(terminal_snapshot, &job_id).progress,
        progress(1, Some(1), None),
        "완료 스냅샷은 completed == total, 속도 null이어야 한다"
    );
    let events = log.events();
    collector.abort();

    let progress_events = progress_updates(&events[..=terminal_index]);
    let mut completed_zero = Vec::new();
    let mut all_speeds = Vec::new();
    for update in &progress_events {
        assert_eq!(
            update.jobs.len(),
            1,
            "작업 하나이므로 Progress에는 그 작업만 실려야 한다: {update:?}"
        );
        let entry = &update.jobs[0];
        assert_eq!(entry.id, job_id);
        assert!(
            entry.progress.completed <= 1 && entry.progress.total == Some(1),
            "한 Slide 작업의 진행률 범위: {entry:?}"
        );
        if let Some(bps) = entry.progress.bytes_per_second {
            assert!(bps > 0, "받는 동안 속도는 양수여야 한다: {entry:?}");
            all_speeds.push(bps);
            if entry.progress.completed == 0 {
                completed_zero.push(bps);
            }
        }
    }
    assert!(
        completed_zero.len() >= 6,
        "Slide가 아직 검증되지 않은 동안 속도가 실린 Progress가 충분해야 한다: {}회",
        completed_zero.len()
    );
    let max_speed = *all_speeds.iter().max().expect("속도 표본");
    // Slide 220KB를 약 2.4초에 나눠 보낸다. 3초 고정 창 평균의 최댓값은 약
    // 220KB/3 ≈ 75KB/s다. 문서 두 개(각 400KB)가 섞이면 210KB/s 이상으로 뛰므로
    // 상한 180KB/s로 구분한다. 하한 20KB/s는 예상 최댓값의 약 1/4로 CI 지연을 허용한다.
    assert!(
        (20_000..=180_000).contains(&max_speed),
        "속도가 Slide 본문 범위를 벗어났다(문서 혼입 의심): max={max_speed} B/s, 표본 {all_speeds:?}"
    );
    assert_eq!(
        (
            request_count(site, &format!("/articles/{article_id}")),
            request_count(site, &viewer_path(article_id)),
            request_count(site, slide_path)
        ),
        (1, 1, 1),
        "Article·viewer 문서와 Slide를 각각 한 번만 요청해야 한다"
    );

    let last = events.last().expect("last event");
    assert!(
        matches!(&last.update, EngineUpdate::Snapshot(snapshot) if snapshot == terminal_snapshot),
        "마지막 갱신은 완료 Snapshot이어야 한다"
    );

    harness.engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 계약 5: 시작 전(queued/resolving, 바이트 없음) 속도 null과 불변 시 무발행
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn speed_is_none_before_any_slide_bytes_and_unchanged_progress_emits_nothing() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let (first_article, second_article, third_article) = (9_940_800u64, 9_940_801u64, 9_940_802u64);
    let slide_bytes = large_webp(16 * 1024);
    let chunk_gap = Duration::from_millis(20);

    // 첫 작업: 문서와 Slide 응답을 게이트로 잡아 첫 바이트 전 상태를 오래 관찰한다.
    let first_paths = publish_chunked_article(site, first_article, 1, &slide_bytes, 4, chunk_gap);
    let first_article_path = format!("/articles/{first_article}");
    let first_viewer_path = viewer_path(first_article);
    let first_doc_gates = [
        site.hold_response(&first_article_path),
        site.hold_response(&first_viewer_path),
    ];
    let first_slide_gate = site.hold_response(&first_paths[0]);

    // 두 번째 작업은 문서만 게이트로 잡는다. 세 번째는 슬롯이 없어 Queued.
    publish_chunked_article(site, second_article, 1, &slide_bytes, 4, chunk_gap);
    let second_article_path = format!("/articles/{second_article}");
    let second_viewer_path = viewer_path(second_article);
    let second_doc_gates = [
        site.hold_response(&second_article_path),
        site.hold_response(&second_viewer_path),
    ];
    publish_chunked_article(site, third_article, 1, &slide_bytes, 4, chunk_gap);

    let updates = harness.engine.subscribe_updates();
    let (log, collector) = EventLog::spawn(updates);

    let submitted = harness
        .engine
        .submit_text(&format!(
            "{} {} {}",
            article_url(site, first_article),
            article_url(site, second_article),
            article_url(site, third_article)
        ))
        .await
        .expect("submit three Articles");
    assert_eq!(submitted.added.len(), 3);
    let first_id = job_id_for(&submitted.snapshot, first_article);
    let second_id = job_id_for(&submitted.snapshot, second_article);
    let third_id = job_id_for(&submitted.snapshot, third_article);
    let initial_state = harness.engine.snapshot();
    assert_eq!(
        (
            job(&initial_state, &first_id).status,
            job(&initial_state, &second_id).status,
            job(&initial_state, &third_id).status
        ),
        (
            JobStatus::Resolving,
            JobStatus::Resolving,
            JobStatus::Queued
        )
    );
    for id in [&first_id, &second_id, &third_id] {
        assert_eq!(
            job(&initial_state, id).progress.bytes_per_second,
            None,
            "바이트를 받기 전에는 속도가 null이어야 한다: {id}"
        );
        assert_eq!(job(&initial_state, id).progress.completed, 0);
    }
    assert_eq!(job(&initial_state, &third_id).progress.total, None);
    let initial_events = log.events();
    assert!(
        observed_speeds(&initial_events, &first_id).is_empty()
            && progress_updates(&initial_events).is_empty(),
        "초기 갱신에 속도나 Progress가 실리면 안 된다"
    );

    // 첫 작업 문서 게이트만 풀어 Downloading이 되게 하고 Slide 응답 게이트에서 멈춘다.
    for gate in first_doc_gates {
        gate.release();
    }
    let downloading = wait_for_engine_snapshot(
        &harness.engine,
        "first job Downloading before its Slide bytes",
        |snapshot| {
            job(snapshot, &first_id).status == JobStatus::Downloading
                && job(snapshot, &first_id).progress.total == Some(1)
        },
    )
    .await;
    assert_eq!(
        job(&downloading, &first_id).progress,
        progress(0, Some(1), None)
    );
    assert_eq!(
        (
            job(&downloading, &second_id).status,
            job(&downloading, &third_id).status
        ),
        (JobStatus::Resolving, JobStatus::Queued)
    );
    wait_for_condition("first job Slide request waiting on the gate", || {
        request_count(site, &first_paths[0]) == 1
    })
    .await;

    // 값이 그대로인 400ms 동안 새 갱신(Progress 포함)이 없어야 한다.
    let (downloading_index, _) = log
        .wait_for_from(
            0,
            "Downloading Snapshot for first job",
            Duration::from_secs(5),
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == first_id && job.status == JobStatus::Downloading)),
        )
        .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let quiet_start = log.len();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let waiting_events = log.events();
    assert_eq!(
        waiting_events.len(),
        quiet_start,
        "값이 바뀌지 않는 동안에는 Progress를 포함해 새 갱신이 없어야 한다"
    );
    assert!(waiting_events[downloading_index + 1..]
        .iter()
        .all(|event| matches!(&event.update, EngineUpdate::Snapshot(_))));
    assert_eq!(
        job(&harness.engine.snapshot(), &first_id).progress,
        progress(0, Some(1), None),
        "첫 Slide 바이트를 받기 전에는 속도가 null이어야 한다"
    );

    // 게이트를 풀어 세 작업 모두 완료시킨다.
    first_slide_gate.release();
    for gate in second_doc_gates {
        gate.release();
    }
    let final_snapshot =
        wait_for_all_terminal(&harness.engine, 3, "all three jobs after gates release").await;
    collector.abort();
    for job in &final_snapshot.jobs {
        assert_eq!(
            (
                job.status,
                job.progress.completed,
                job.progress.bytes_per_second
            ),
            (JobStatus::Completed, 1, None)
        );
    }

    harness.engine.shutdown().await;
}

// ---------------------------------------------------------------------------
// 계약 5: 일시정지·보류·완료·실패·취소 뒤 속도 초기화와 이전 Slide 바이트 제외
// ---------------------------------------------------------------------------

/// 일시정지·재개: 멈춘 동안 속도를 지우고, 재개 뒤 새 Slide 바이트만 센다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn pause_and_resume_clear_speed_and_skip_previous_slide_bytes() {
    let harness = EngineHarness::start().await;
    let site = &harness.site;
    let article_id = 9_940_500u64;
    let (first_total, second_total) = (300 * 1024usize, 36 * 1024usize);
    let paths = publish_article(site, article_id, 2);
    let first_path = &paths[0];
    let second_path = &paths[1];
    site.serve(first_path, TestResponse::bytes(large_webp(first_total)));
    site.serve(
        second_path,
        TestResponse::bytes(large_webp(second_total)).chunks(9, Duration::from_millis(45)),
    );
    let second_gate = site.hold_response(second_path);

    let updates = harness.engine.subscribe_updates();
    let (log, collector) = EventLog::spawn(updates);
    let submitted = harness
        .engine
        .submit_text(&article_url(site, article_id))
        .await
        .expect("submit Article");
    assert_eq!(submitted.added.len(), 1);
    let job_id = submitted.added[0].job_id.clone();

    // Slide 1 검증이 끝나 completed 1·속도 Some이 되고, Slide 2 요청은 게이트에서 기다린다.
    wait_for_condition("Slide 1 verified and its speed visible", || {
        let snapshot = harness.engine.snapshot();
        snapshot.jobs.iter().any(|job| {
            job.id == job_id
                && job.status == JobStatus::Downloading
                && job.progress.completed == 1
                && job.progress.bytes_per_second.is_some()
        })
    })
    .await;
    wait_for_condition("Slide 2 request waiting on the gate", || {
        request_count(site, second_path) == 1
    })
    .await;
    let before_pause = harness.engine.snapshot();
    let before_pause_job = job(&before_pause, &job_id);
    assert_eq!(
        (
            before_pause_job.status,
            before_pause_job.progress.completed,
            before_pause_job.progress.total
        ),
        (JobStatus::Downloading, 1, Some(2))
    );
    let speed_before_pause = before_pause_job
        .progress
        .bytes_per_second
        .expect("pause 전에는 속도가 있어야 한다");
    assert!(
        speed_before_pause > 50_000,
        "300KB Slide 1의 속도가 너무 낮다: {speed_before_pause} B/s"
    );

    // (1) pause: 응답·발행 Snapshot 모두 속도를 지우고, 일시정지 동안 null로 남는다.
    let pause_before = log.len();
    let pause_resp = harness.engine.pause_job(&job_id).await.expect("pause job");
    assert_eq!(pause_resp.jobs.len(), 1);
    let paused_job = job(&pause_resp, &job_id);
    assert_eq!(
        (
            paused_job.status,
            paused_job.progress.completed,
            paused_job.progress.total,
            paused_job.progress.bytes_per_second
        ),
        (JobStatus::Paused, 1, Some(2), None),
        "pause 응답: {paused_job:?}"
    );
    assert_eq!(
        job(&harness.engine.snapshot(), &job_id)
            .progress
            .bytes_per_second,
        None
    );
    let (pause_event_index, pause_event) = log
        .wait_for_from(
            pause_before,
            "full Snapshot for pause",
            Duration::from_secs(5),
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == job_id && job.status == JobStatus::Paused && job.progress.bytes_per_second.is_none())),
        )
        .await;
    let pause_snapshot = match &pause_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_eq!(
        (pause_snapshot.revision, job(pause_snapshot, &job_id)),
        (pause_resp.revision, paused_job),
        "pause 응답과 발행 Snapshot의 작업 상태가 달라졌다"
    );
    second_gate.release();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let paused_after = harness.engine.snapshot();
    assert_eq!(
        (
            job(&paused_after, &job_id).status,
            job(&paused_after, &job_id).progress.bytes_per_second
        ),
        (JobStatus::Paused, None),
        "일시정지 동안 속도가 다시 나타나면 안 된다"
    );
    let paused_events = log.events();
    assert!(
        observed_speeds(&paused_events[pause_event_index + 1..], &job_id).is_empty(),
        "일시정지 동안 속도가 실린 갱신이 나오면 안 된다"
    );

    // (2) resume: 응답은 속도 null, 재개 뒤 새 Slide 바이트 전까지 null이다.
    let resume_gate = site.hold_response(second_path);
    let resume_before = log.len();
    let resume_resp = harness
        .engine
        .resume_job(&job_id)
        .await
        .expect("resume job");
    assert_eq!(resume_resp.jobs.len(), 1);
    let resumed_job = job(&resume_resp, &job_id);
    assert!(
        matches!(resumed_job.status, JobStatus::Queued | JobStatus::Resolving)
            && resumed_job.progress.bytes_per_second.is_none(),
        "resume 응답: {resumed_job:?}"
    );
    let (resume_event_index, resume_event) = log
        .wait_for_from(
            resume_before,
            "Snapshot at resume response revision",
            Duration::from_secs(5),
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.revision == resume_resp.revision),
        )
        .await;
    let resume_snapshot = match &resume_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_eq!(
        (
            resume_snapshot.revision,
            job(resume_snapshot, &job_id).status,
            job(resume_snapshot, &job_id).progress.bytes_per_second
        ),
        (resume_resp.revision, resumed_job.status, None),
        "resume 응답 revision과 발행 Snapshot이 달라졌다"
    );
    assert_eq!(
        resume_snapshot.revision,
        pause_snapshot.revision + 1,
        "pause Snapshot 다음 발행 revision은 정확히 1 커야 한다"
    );

    let resumed_downloading = wait_for_engine_snapshot(
        &harness.engine,
        "resumed job Downloading before new Slide bytes",
        |snapshot| job(snapshot, &job_id).status == JobStatus::Downloading,
    )
    .await;
    assert_eq!(
        job(&resumed_downloading, &job_id).progress,
        progress(1, Some(2), None),
        "재개 직후 새 Slide 바이트를 받기 전에는 속도가 null이어야 한다"
    );
    wait_for_condition("second Slide request after resume on the gate", || {
        request_count(site, second_path) == 2
    })
    .await;
    log.wait_for_from(
        resume_event_index + 1,
        "Downloading Snapshot after resume",
        Duration::from_secs(5),
        |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == job_id && job.status == JobStatus::Downloading)),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let quiet_start = log.len();
    tokio::time::sleep(Duration::from_millis(350)).await;
    let quiet_events = log.events();
    assert!(
        observed_speeds(&quiet_events[quiet_start..], &job_id).is_empty(),
        "재개 뒤 새 바이트를 받기 전에는 속도가 실린 갱신이 나오면 안 된다"
    );
    assert_eq!(
        job(&harness.engine.snapshot(), &job_id).progress,
        progress(1, Some(2), None)
    );

    // (3) Slide 2 게이트를 풀어 천천히 받는다. 새 속도는 Slide 2 바이트만 반영해야 한다.
    resume_gate.release();
    let (terminal_index, terminal_event) = log
        .wait_for_from(
            quiet_start,
            "Completed Snapshot after resume",
            STALL_TIMEOUT,
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == job_id && job.status == JobStatus::Completed)),
        )
        .await;
    let terminal_snapshot = match &terminal_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_eq!(
        job(terminal_snapshot, &job_id).progress,
        progress(2, Some(2), None),
        "완료 스냅샷은 completed == total, 속도 null이어야 한다"
    );
    let events = log.events();
    collector.abort();

    let post_resume_speeds = observed_speeds(&events[quiet_start..=terminal_index], &job_id);
    assert!(
        !post_resume_speeds.is_empty(),
        "재개 뒤 Slide 2 바이트를 받기 시작하면 속도가 다시 계산되어야 한다"
    );
    let max_post_resume = *post_resume_speeds.iter().max().expect("post-resume speed");
    // Slide 2는 36KB를 약 0.4초에 보낸다(3초 창 최대 약 12KB/s). Slide 1(300KB, 약
    // 100KB/s)이 남아 있으면 상한 40KB/s를 넘으므로 구분된다. 하한 4KB/s는 1/3 여유다.
    assert!(
        (4_000..=40_000).contains(&max_post_resume),
        "재개 뒤 속도에 이전 Slide 1 바이트가 섞였거나 너무 낮다: max={max_post_resume} B/s, 표본 {post_resume_speeds:?}"
    );

    harness.engine.shutdown().await;
}

/// 보류(hold): 보류 중 속도를 지우고, 해제 뒤 이전 Slide 바이트를 다시 쓰지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hold_clears_speed_and_release_does_not_reuse_pre_hold_bytes() {
    let harness = EngineHarness::start().await;
    // Slide 1을 검증한 뒤 Slide 2의 챌린지로 보류를 거는 시험이라 하나씩 받는다.
    save_slide_limit(&harness.engine, 1).await;
    let site = &harness.site;
    let article_id = 9_940_600u64;
    let paths = publish_article(site, article_id, 2);
    let first_path = &paths[0];
    let second_path = &paths[1];
    // Slide 1은 천천히 받아 보류 전에 속도 표본을 만들고, Slide 2 첫 요청은 챌린지로 보류를 건다.
    site.serve(
        first_path,
        TestResponse::bytes(large_webp(300 * 1024)).chunks(6, Duration::from_millis(40)),
    );
    site.serve(
        second_path,
        TestResponse::bytes(large_webp(36 * 1024)).chunks(9, Duration::from_millis(45)),
    );
    site.challenge_path_next(second_path, 1);
    site.serve("/verify-ok", TestResponse::bytes(b"verified".to_vec()));

    let updates = harness.engine.subscribe_updates();
    let (log, collector) = EventLog::spawn(updates);
    let submitted = harness
        .engine
        .submit_text(&article_url(site, article_id))
        .await
        .expect("submit Article");
    assert_eq!(submitted.added.len(), 1);
    let job_id = submitted.added[0].job_id.clone();

    let (hold_index, hold_event) = log
        .wait_for_from(
            0,
            "Snapshot with queue hold",
            Duration::from_secs(8),
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.hold.is_some()),
        )
        .await;
    let hold_snapshot = match &hold_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    let hold = Some(QueueHold::ClearanceRequired { rejected: false });
    assert_eq!(
        hold_snapshot.hold, hold,
        "Slide 2 첫 요청의 챌린지는 Clearance 보류를 걸어야 한다"
    );
    let hold_job = job(hold_snapshot, &job_id);
    assert_eq!(
        (
            hold_job.status,
            hold_job.progress.completed,
            hold_job.progress.bytes_per_second
        ),
        (JobStatus::Downloading, 1, None),
        "보류 Snapshot: {hold_job:?}"
    );
    let held_now = harness.engine.snapshot();
    assert_eq!(
        (
            held_now.hold,
            job(&held_now, &job_id).progress.bytes_per_second
        ),
        (hold, None),
        "보류 중 snapshot(): {held_now:?}"
    );

    // 보류 전에는 속도가 Some으로 보였어야 초기화 검증이 의미 있다.
    let pre_hold_events = log.events();
    let pre_hold_speeds = observed_speeds(&pre_hold_events[..hold_index], &job_id);
    assert!(
        pre_hold_speeds.iter().any(|&bps| bps > 0),
        "보류 전 Slide 1 속도 표본이 있어야 한다: {pre_hold_speeds:?}"
    );

    // 보류 중 300ms 동안 속도가 실린 갱신이 나오지 않는다.
    let hold_wait = log.len();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let during_hold = log.events();
    assert!(
        observed_speeds(&during_hold[hold_wait..], &job_id).is_empty(),
        "보류 중 속도가 실린 갱신이 나오면 안 된다"
    );
    let held_again = harness.engine.snapshot();
    assert_eq!(
        (
            held_again.hold,
            job(&held_again, &job_id).progress.bytes_per_second
        ),
        (hold, None),
        "보류 동안 속도가 남아 있으면 안 된다"
    );

    // 세션을 설치해 보류를 풀면 전체 Snapshot이 즉시 나오고 속도는 여전히 null이다.
    install_verified_session(
        &harness.transport,
        &site.url("/verify-ok"),
        "progress-hold-session",
    )
    .await;
    let (release_index, release_event) = log
        .wait_for_from(
            hold_index + 1,
            "Snapshot with hold cleared",
            Duration::from_secs(8),
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.hold.is_none()),
        )
        .await;
    let release_snapshot = match &release_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_eq!(
        job(release_snapshot, &job_id).progress.bytes_per_second,
        None,
        "보류가 풀린 직후에도 이전 속도가 남으면 안 된다"
    );
    assert_eq!(harness.engine.snapshot().hold, None);

    let (terminal_index, terminal_event) = log
        .wait_for_from(
            release_index + 1,
            "Completed Snapshot after hold release",
            STALL_TIMEOUT,
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == job_id && job.status == JobStatus::Completed)),
        )
        .await;
    let terminal_snapshot = match &terminal_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_eq!(
        job(terminal_snapshot, &job_id).progress,
        progress(2, Some(2), None),
        "완료 스냅샷은 completed == total, 속도 null이어야 한다"
    );
    let events = log.events();
    collector.abort();

    let post_release_speeds = observed_speeds(&events[release_index + 1..=terminal_index], &job_id);
    assert!(
        !post_release_speeds.is_empty(),
        "보류 해제 뒤 Slide 2 바이트를 받기 시작하면 새 속도가 계산되어야 한다"
    );
    let max_after_release = *post_release_speeds
        .iter()
        .max()
        .expect("post-release speed");
    // Slide 2는 36KB를 약 0.4초에 보낸다(3초 창 최대 약 12KB/s). 보류 전 Slide 1
    // 바이트(300KB, 약 100KB/s)가 남아 있으면 상한 40KB/s를 넘는다.
    assert!(
        (4_000..=40_000).contains(&max_after_release),
        "보류 해제 뒤 속도에 보류 전 바이트가 섞였거나 너무 낮다: max={max_after_release} B/s, 표본 {post_release_speeds:?}"
    );
    assert_eq!(
        (
            request_count(site, second_path),
            request_count(site, first_path)
        ),
        (2, 1),
        "챌린지 뒤 같은 Slide를 한 번 다시 요청하고 Slide 1은 한 번만 요청해야 한다"
    );
    assert_eq!(
        harness.clearance.calls(),
        1,
        "챌린지 알림은 한 번이어야 한다"
    );

    harness.engine.shutdown().await;
}

/// 완료·실패·취소: 종료된 작업의 속도는 null이고 다시 나타나지 않는다.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn completion_failure_and_cancellation_all_clear_speed() {
    let harness = EngineHarness::start().await;
    // Slide 1의 속도를 본 뒤 Slide 2의 실패로 작업을 끝내는 시험이라 하나씩 받는다.
    save_slide_limit(&harness.engine, 1).await;
    let site = &harness.site;

    // 실패할 작업: Slide 1은 천천히 받아 속도를 만들고 Slide 2는 404다.
    let fail_article = 9_940_701u64;
    let fail_paths = publish_article(site, fail_article, 2);
    site.serve(
        &fail_paths[0],
        TestResponse::bytes(large_webp(90 * 1024)).chunks(9, Duration::from_millis(40)),
    );
    site.serve(&fail_paths[1], TestResponse::status(404));

    // 취소할 작업: 큰 Slide 하나를 천천히 받는 중에 취소한다.
    let cancel_article = 9_940_702u64;
    publish_chunked_article(
        site,
        cancel_article,
        1,
        &large_webp(240 * 1024),
        24,
        Duration::from_millis(40),
    );

    // 완료할 작업: Slide 하나를 천천히 받아 완료한다.
    let complete_article = 9_940_703u64;
    publish_chunked_article(
        site,
        complete_article,
        1,
        &large_webp(90 * 1024),
        9,
        Duration::from_millis(40),
    );

    let updates = harness.engine.subscribe_updates();
    let (log, collector) = EventLog::spawn(updates);

    // (1) 실패: Slide 1로 속도가 Some으로 보이다가 Slide 2 404로 실패한다.
    let fail_submitted = harness
        .engine
        .submit_text(&article_url(site, fail_article))
        .await
        .expect("submit failing Article");
    let fail_id = fail_submitted.added[0].job_id.clone();
    let (fail_index, fail_event) = log
        .wait_for_from(
            0,
            "Failed Snapshot",
            STALL_TIMEOUT,
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == fail_id && job.status == JobStatus::Failed)),
        )
        .await;
    let fail_snapshot = match &fail_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    let failed_job = job(fail_snapshot, &fail_id);
    assert_eq!(
        failed_job.error.as_ref().map(|error| error.code),
        Some(ErrorCode::NotFound),
        "Slide 2 404는 NotFound 실패여야 한다: {failed_job:?}"
    );
    assert_eq!(
        (
            failed_job.progress.completed,
            failed_job.progress.bytes_per_second
        ),
        (1, None),
        "실패 스냅샷의 속도는 null이어야 한다: {failed_job:?}"
    );
    let fail_events = log.events();
    let fail_speeds = observed_speeds(&fail_events[..=fail_index], &fail_id);
    assert!(
        fail_speeds.iter().any(|&bps| bps > 0),
        "실패 전에 속도가 Some으로 보였어야 한다: {fail_speeds:?}"
    );

    // (2) 취소: 속도가 Some으로 보이는 중에 cancel_job → 응답·즉시 Snapshot 모두 null.
    let cancel_submitted = harness
        .engine
        .submit_text(&article_url(site, cancel_article))
        .await
        .expect("submit cancellable Article");
    let cancel_id = cancel_submitted.added[0].job_id.clone();
    log.wait_for_from(
        fail_index + 1,
        "Progress with speed before cancel",
        Duration::from_secs(8),
        |event| matches!(&event.update, EngineUpdate::Progress(update) if update.jobs.iter().any(|entry| entry.id == cancel_id && entry.progress.bytes_per_second.is_some())),
    )
    .await;
    let cancel_before = log.len();
    let cancel_resp = harness
        .engine
        .cancel_job(&cancel_id)
        .await
        .expect("cancel job");
    assert_eq!(
        cancel_resp.jobs.len(),
        2,
        "cancel 응답은 호출 시점의 모든 작업을 담아야 한다: {:?}",
        cancel_resp.jobs
    );
    let cancelled_job = job(&cancel_resp, &cancel_id);
    assert_eq!(
        (
            cancelled_job.status,
            cancelled_job.progress.bytes_per_second
        ),
        (JobStatus::Cancelled, None),
        "cancel 응답의 속도는 null이어야 한다: {cancelled_job:?}"
    );
    assert_eq!(
        job(&harness.engine.snapshot(), &cancel_id)
            .progress
            .bytes_per_second,
        None
    );
    let (cancel_index, cancel_event) = log
        .wait_for_from(
            cancel_before,
            "full Snapshot for cancel",
            Duration::from_secs(5),
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == cancel_id && job.status == JobStatus::Cancelled && job.progress.bytes_per_second.is_none())),
        )
        .await;
    let cancel_snapshot = match &cancel_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_eq!(job(cancel_snapshot, &cancel_id), cancelled_job);
    assert!(cancel_resp.revision >= cancel_snapshot.revision);
    let (cancel_resp_index, _) = wait_for_revision(
        &log,
        cancel_before,
        cancel_resp.revision,
        "event at cancel response revision",
        Duration::from_secs(5),
    )
    .await;
    assert!(cancel_resp_index >= cancel_index);
    tokio::time::sleep(Duration::from_millis(250)).await;
    let cancelled_later = harness.engine.snapshot();
    assert_eq!(
        (
            job(&cancelled_later, &cancel_id).status,
            job(&cancelled_later, &cancel_id).progress.bytes_per_second
        ),
        (JobStatus::Cancelled, None),
        "취소 뒤 속도가 다시 나타나면 안 된다"
    );
    assert!(
        observed_speeds(&log.events()[cancel_index + 1..], &cancel_id).is_empty(),
        "취소 뒤 속도가 실린 갱신이 나오면 안 된다"
    );

    // (3) 완료: 속도가 Some으로 보이다가 완료 Snapshot에서 null.
    let complete_start = log.len();
    let complete_submitted = harness
        .engine
        .submit_text(&article_url(site, complete_article))
        .await
        .expect("submit completing Article");
    let complete_id = complete_submitted.added[0].job_id.clone();
    let (complete_index, complete_event) = log
        .wait_for_from(
            complete_start,
            "Completed Snapshot",
            STALL_TIMEOUT,
            |event| matches!(&event.update, EngineUpdate::Snapshot(snapshot) if snapshot.jobs.iter().any(|job| job.id == complete_id && job.status == JobStatus::Completed)),
        )
        .await;
    let complete_snapshot = match &complete_event.update {
        EngineUpdate::Snapshot(snapshot) => snapshot,
        _ => unreachable!(),
    };
    assert_eq!(
        job(complete_snapshot, &complete_id).progress,
        progress(1, Some(1), None),
        "완료 스냅샷은 completed == total, 속도 null이어야 한다"
    );
    let complete_events = log.events();
    let complete_speeds = observed_speeds(&complete_events[..=complete_index], &complete_id);
    assert!(
        complete_speeds.iter().any(|&bps| bps > 0),
        "완료 전에 속도가 Some으로 보였어야 한다: {complete_speeds:?}"
    );

    tokio::time::sleep(Duration::from_millis(120)).await;
    let final_snapshot = harness.engine.snapshot();
    collector.abort();
    for (id, status, completed) in [
        (&fail_id, JobStatus::Failed, 1),
        (&cancel_id, JobStatus::Cancelled, 0),
        (&complete_id, JobStatus::Completed, 1),
    ] {
        let job = job(&final_snapshot, id);
        assert_eq!(
            (
                job.status,
                job.progress.completed,
                job.progress.bytes_per_second
            ),
            (status, completed, None),
            "종료 작업 {id}의 최종 속도는 null이어야 한다: {job:?}"
        );
    }

    harness.engine.shutdown().await;
}
