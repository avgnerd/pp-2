use std::collections::VecDeque;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant as StdInstant};

use tokio::sync::{broadcast, watch};

use super::{Attempt, DownloaderEngine, Inner, State};
use crate::model::{
    EngineSnapshot, EngineUpdate, JobProgressEntry, JobProgressUpdate, JobStatus, RateLimitJobWait,
    RateLimitListingWait, RateLimitResolveWait, RateLimitState,
};
use crate::transport::RateLimitWaiter;

/// 앱 전체에 하나뿐인 진행률·속도 발행 간격.
///
/// 125ms마다 한 번만 계산·발행하므로 초당 갱신은 약 8회이며 계약의 10회 상한과
/// 4회 하한 사이에 여유가 있다. 상태 변경은 이 간격을 기다리지 않고 즉시
/// 발행한다.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(125);

/// 속도를 재는 최근 시간 창.
const SPEED_WINDOW: Duration = Duration::from_secs(3);

/// 한 작업이 받는 중인 **Slide** 본문 바이트로 최근 [`SPEED_WINDOW`] 평균 속도를
/// 계산한다.
///
/// 이미 받아 둔 **Slide**나 사이트 문서 요청은 여기에 들어오지 않는다. 받기
/// 시작·재개 전이나 일시정지·보류·종료 뒤에는 호출자가 이 추적기를 비우므로
/// 이전 속도가 남지 않는다.
#[derive(Debug, Default)]
pub(super) struct SpeedTracker {
    samples: VecDeque<(StdInstant, u64)>,
    window_total: u64,
    received_any: bool,
}

impl SpeedTracker {
    /// 이번 다운로드 기간에 받은 바이트를 더한다.
    fn record(&mut self, now: StdInstant, bytes: u64) {
        if bytes == 0 {
            return;
        }
        self.received_any = true;
        self.samples.push_back((now, bytes));
        self.window_total = self.window_total.saturating_add(bytes);
        self.prune(now);
    }

    fn prune(&mut self, now: StdInstant) {
        let Some(cutoff) = now.checked_sub(SPEED_WINDOW) else {
            return;
        };
        while let Some(&(at, bytes)) = self.samples.front() {
            if at > cutoff {
                break;
            }
            self.samples.pop_front();
            self.window_total = self.window_total.saturating_sub(bytes);
        }
    }

    /// 최근 창의 평균 바이트/초. 아직 아무 바이트도 받지 않았으면 `None`이다.
    fn bytes_per_second(&mut self, now: StdInstant) -> Option<u64> {
        self.prune(now);
        if !self.received_any {
            return None;
        }
        let window_ms = SPEED_WINDOW.as_millis().max(1);
        let per_second = u128::from(self.window_total) * 1000 / window_ms;
        Some(u64::try_from(per_second).unwrap_or(u64::MAX))
    }
}

impl DownloaderEngine {
    /// Latest complete view of all **Download Jobs**.
    pub fn snapshot(&self) -> EngineSnapshot {
        self.inner.snapshot()
    }

    /// 상태가 바뀐 전체 스냅샷만 순서대로 받는다. 진행률과 속도만 바뀐 갱신은
    /// 오지 않으므로 그런 갱신까지 보려면 [`Self::subscribe_updates`]를 쓴다.
    /// 관찰한 스냅샷의 `revision`은 이전 것보다 항상 크다.
    pub fn subscribe(&self) -> watch::Receiver<EngineSnapshot> {
        self.inner.snapshot_tx.subscribe()
    }

    /// 전체 스냅샷과 진행률 갱신을 발행 순서대로 받는다.
    ///
    /// 구독 시점 이후의 갱신만 오므로 먼저 구독한 뒤 [`Self::snapshot`]으로
    /// 현재 상태를 읽어야 한다. 구독 뒤 읽은 스냅샷보다 오래된 갱신은 버리면
    /// 된다. 수신자가 밀려 `Lagged`를 받으면 [`Self::snapshot`]으로 다시 맞춘다.
    pub fn subscribe_updates(&self) -> broadcast::Receiver<EngineUpdate> {
        self.inner.updates_tx.subscribe()
    }
}

impl Inner {
    pub(super) fn snapshot(&self) -> EngineSnapshot {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        self.snapshot_locked(&mut state)
    }

    /// 받는 중인 작업의 속도만 다시 계산해 상태에 반영한다. 보류 중이거나 받는
    /// 중이 아닌 작업의 속도는 지우고 추적기도 버린다.
    fn refresh_speeds_locked(&self, state: &mut State, now: StdInstant) {
        let hold_active = state.hold.is_some();
        let State { jobs, speed, .. } = state;
        for job in jobs.iter_mut() {
            if hold_active || job.status != JobStatus::Downloading {
                job.progress.bytes_per_second = None;
            } else {
                job.progress.bytes_per_second = speed
                    .get_mut(job.id.as_str())
                    .and_then(|tracker| tracker.bytes_per_second(now));
            }
        }
        if hold_active {
            speed.clear();
        } else {
            speed.retain(|id, _| {
                jobs.iter()
                    .any(|job| job.id == *id && job.status == JobStatus::Downloading)
            });
        }
    }

    /// 현재 상태의 완전한 스냅샷을 만든다. revision은 올리지 않으므로 발행하지
    /// 않고 읽기만 하는 `snapshot()`과 명령 응답이 쓴다.
    pub(super) fn snapshot_locked(&self, state: &mut State) -> EngineSnapshot {
        self.refresh_speeds_locked(state, StdInstant::now());
        EngineSnapshot {
            revision: state.revision,
            jobs: state.jobs.clone(),
            hold: state.hold.map(|hold| hold.kind),
            rate_limit: state.rate_limit.clone(),
        }
    }

    /// 전송 계층이 추적하는 요청 제한 대기 상태를 화면용 값으로 바꾼다.
    fn current_rate_limit(&self) -> Option<RateLimitState> {
        let waits = self.transport.rate_limit_waits();
        if waits.is_empty() {
            return None;
        }
        let mut jobs = Vec::new();
        let mut listings = Vec::new();
        let mut resolves = Vec::new();
        for wait in waits {
            match wait.waiter {
                RateLimitWaiter::Job(job_id) => jobs.push(RateLimitJobWait {
                    job_id,
                    resume_at: wait.resume_at.into(),
                }),
                RateLimitWaiter::Listing(request_id) => listings.push(RateLimitListingWait {
                    request_id,
                    resume_at: wait.resume_at.into(),
                }),
                RateLimitWaiter::Resolve(request_id) => resolves.push(RateLimitResolveWait {
                    request_id,
                    resume_at: wait.resume_at.into(),
                }),
            }
        }
        jobs.sort_by(|left, right| left.job_id.cmp(&right.job_id));
        listings.sort_by(|left, right| left.request_id.cmp(&right.request_id));
        resolves.sort_by(|left, right| left.request_id.cmp(&right.request_id));
        Some(RateLimitState {
            jobs,
            listings,
            resolves,
        })
    }

    /// 저장된 대기 상태를 지금 전송 계층의 대기 목록과 맞춘다. 값이 바뀌었으면
    /// `true`다. 호출자는 상태 잠금을 쥐고 있어야 한다.
    pub(super) fn sync_rate_limit_locked(&self, state: &mut State) -> bool {
        let current = self.current_rate_limit();
        if state.rate_limit == current {
            false
        } else {
            state.rate_limit = current;
            true
        }
    }

    /// 상태 변경 전체 스냅샷을 즉시 발행한다. 상태 잠금을 쥔 채 호출해야 하며
    /// 잠금은 발행이 끝날 때까지 유지해 revision 순서와 최신 상태 일치를
    /// 보장한다.
    fn publish_full_locked(&self, state: &mut State, now: StdInstant) -> EngineSnapshot {
        self.sync_rate_limit_locked(state);
        self.refresh_speeds_locked(state, now);
        state.revision += 1;
        let snapshot = EngineSnapshot {
            revision: state.revision,
            jobs: state.jobs.clone(),
            hold: state.hold.map(|hold| hold.kind),
            rate_limit: state.rate_limit.clone(),
        };
        state.published_progress = snapshot
            .jobs
            .iter()
            .map(|job| (job.id.clone(), job.progress))
            .collect();
        let _ = self
            .updates_tx
            .send(EngineUpdate::Snapshot(snapshot.clone()));
        self.snapshot_tx.send_replace(snapshot.clone());
        snapshot
    }

    pub(super) fn publish_locked(&self, state: &mut State) {
        let _ = self.publish_full_locked(state, StdInstant::now());
    }

    /// Publishes like [`Self::publish_locked`] and returns the snapshot to a
    /// caller that needs it.
    pub(super) fn publish_snapshot_locked(&self, state: &mut State) -> EngineSnapshot {
        self.publish_full_locked(state, StdInstant::now())
    }

    /// 진행률과 속도만 바뀐 작업이 있으면 다음 revision으로 진행률 갱신을
    /// 발행한다. 상태 변경 전체 스냅샷은 이 간격을 기다리지 않고 따로 발행되므로
    /// 이 갱신의 `base_revision` 뒤에는 진행률·속도 말고 다른 변경이 없다.
    fn flush_progress_tick(&self, now: StdInstant) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if self.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        self.refresh_speeds_locked(&mut state, now);
        let changed = {
            let State {
                jobs,
                published_progress,
                ..
            } = &mut *state;
            let mut changed = Vec::new();
            for job in jobs.iter() {
                if published_progress.get(&job.id) != Some(&job.progress) {
                    changed.push(JobProgressEntry {
                        id: job.id.clone(),
                        progress: job.progress,
                    });
                }
            }
            changed
        };
        if changed.is_empty() {
            return;
        }
        state.revision += 1;
        let revision = state.revision;
        for entry in &changed {
            state
                .published_progress
                .insert(entry.id.clone(), entry.progress);
        }
        let update = JobProgressUpdate {
            base_revision: revision - 1,
            revision,
            jobs: changed,
        };
        let _ = self.updates_tx.send(EngineUpdate::Progress(update));
    }

    /// **Slide** 본문에서 실제로 받은 바이트를 그 작업의 현재 시도에 더한다.
    ///
    /// 일시정지·취소됐거나, 작업 상태가 받는 중이 아니거나 보류 중이면 버린다.
    /// 문서 요청은 호출자가 이 함수를 부르지 않는다.
    pub(super) fn record_received_bytes(&self, attempt: &Arc<Attempt>, bytes: u64) {
        if attempt.is_cancelled() {
            return;
        }
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        if state.hold.is_some() {
            return;
        }
        let downloading = state
            .jobs
            .iter()
            .any(|job| job.id == attempt.job_id && job.status == JobStatus::Downloading);
        if !downloading {
            return;
        }
        state
            .speed
            .entry(attempt.job_id.clone())
            .or_default()
            .record(StdInstant::now(), bytes);
    }
}

/// 앱 전체에 하나뿐인 진행률·속도 발행기.
///
/// 매번 깨어난 시각에서 [`PROGRESS_INTERVAL`] 뒤를 다음 시각으로 잡아 간격이
/// 짧아지지 않게 한다(밀린 tick을 몰아서 보내지 않는다). 값이 바뀐 작업이 없으면
/// 아무것도 발행하지 않는다.
pub(super) async fn progress_ticker(inner: Arc<Inner>) {
    let mut next = tokio::time::Instant::now() + PROGRESS_INTERVAL;
    loop {
        tokio::time::sleep_until(next).await;
        next = tokio::time::Instant::now() + PROGRESS_INTERVAL;
        if inner.shutting_down.load(Ordering::SeqCst) {
            break;
        }
        inner.flush_progress_tick(StdInstant::now());
    }
}

/// 요청 제한 대기 상태가 바뀔 때만 전체 스냅샷을 발행한다.
///
/// 남은 시간이 줄어드는 것은 값이 아니므로(재개 시각만 싣는다) 여기서 발행하지
/// 않는다. 표지 요청은 추적 목록에 없으므로 스냅샷을 바꾸지 않는다.
pub(super) async fn publish_rate_limit_changes(
    inner: Arc<Inner>,
    mut changes: watch::Receiver<u64>,
) {
    loop {
        if changes.changed().await.is_err() {
            return;
        }
        if inner.shutting_down.load(Ordering::SeqCst) {
            return;
        }
        let mut state = inner.state.lock().expect("engine state mutex poisoned");
        if !inner.sync_rate_limit_locked(&mut state) {
            continue;
        }
        inner.publish_snapshot_locked(&mut state);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_tracker_drops_bytes_older_than_the_window_and_reports_zero_when_quiet() {
        let start = StdInstant::now();
        let mut tracker = SpeedTracker::default();
        assert_eq!(
            tracker.bytes_per_second(start),
            None,
            "아직 바이트를 받지 않았으면 속도가 없다"
        );

        tracker.record(start, 6000);
        assert_eq!(
            tracker.bytes_per_second(start),
            Some(2000),
            "3초 창의 평균은 6000바이트 / 3초다"
        );

        tracker.record(start + Duration::from_secs(2), 3000);
        assert_eq!(
            tracker.bytes_per_second(start + Duration::from_secs(2)),
            Some(3000),
            "창 안의 모든 바이트를 합쳐 평균낸다"
        );

        assert_eq!(
            tracker.bytes_per_second(start + Duration::from_secs(4)),
            Some(1000),
            "3초보다 오래된 첫 표본은 평균에서 빠진다"
        );
        assert_eq!(
            tracker.bytes_per_second(start + Duration::from_secs(6)),
            Some(0),
            "새 수신이 없으면 창이 비어 속도가 0으로 내려간다"
        );
    }
}
