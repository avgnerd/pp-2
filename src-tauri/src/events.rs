//! 엔진 갱신을 메인 창 이벤트로 바꾸는 경계.
//!
//! 엔진은 전체 상태(`EngineUpdate::Snapshot`)와 진행률·속도만 바뀐 갱신
//! (`EngineUpdate::Progress`)을 보낸다. 화면은 전체 상태를 `jobs-changed`로,
//! 진행률 갱신을 `jobs-progress`로 받는다. 이 모듈은 마지막으로 성공적으로 보낸
//! `revision`을 추적해 오래된 갱신을 버리고, 중간 갱신을 놓쳤거나 이어 붙일 수
//! 없으면 엔진의 현재 전체 상태로 복구할지 판단한다.

use hentaipaw_engine::{EngineSnapshot, EngineUpdate, JobProgressUpdate};
use tauri::{AppHandle, Emitter, EventTarget};

use crate::window::MAIN_WINDOW_LABEL;
use crate::{JOBS_CHANGED_EVENT, JOBS_PROGRESS_EVENT};

/// 메인 창으로 보낼 이벤트 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum JobsEvent {
    /// 전체 상태 스냅샷(`jobs-changed`).
    Changed(EngineSnapshot),
    /// 진행률·속도 갱신(`jobs-progress`).
    Progress(JobProgressUpdate),
}

impl JobsEvent {
    /// 이 이벤트를 보낼 Tauri 이벤트 이름.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Changed(_) => JOBS_CHANGED_EVENT,
            Self::Progress(_) => JOBS_PROGRESS_EVENT,
        }
    }

    /// 이 이벤트가 나타내는 엔진 revision.
    pub(crate) fn revision(&self) -> u64 {
        match self {
            Self::Changed(snapshot) => snapshot.revision,
            Self::Progress(progress) => progress.revision,
        }
    }
}

/// 마지막으로 성공적으로 보낸 revision과 다음 갱신을 비교해 보낼 이벤트를 정한다.
///
/// - `Snapshot`: 마지막보다 새 revision일 때만 `jobs-changed`로 보낸다.
/// - `Progress`: 이미 보낸 revision이면 버린다. `base_revision`이 마지막으로 보낸
///   revision과 이어지면 `jobs-progress`로 보낸다. 그 밖의 경우(초기값 없음 또는
///   중간 갱신을 놓침)에는 `current_snapshot`으로 현재 전체 상태를 읽어 마지막보다
///   새 경우에만 `jobs-changed`로 보낸다. 이렇게 해야 `base_revision` 뒤의 상태
///   변경을 진행률만으로 건너뛰지 않는다.
pub(crate) fn plan_jobs_event(
    last_sent: Option<u64>,
    update: EngineUpdate,
    current_snapshot: impl FnOnce() -> EngineSnapshot,
) -> Option<JobsEvent> {
    match update {
        EngineUpdate::Snapshot(snapshot) => plan_snapshot_event(last_sent, snapshot),
        EngineUpdate::Progress(progress) => {
            if last_sent.is_some_and(|last| last >= progress.revision) {
                return None;
            }
            if last_sent == Some(progress.base_revision) {
                Some(JobsEvent::Progress(progress))
            } else {
                let snapshot = current_snapshot();
                plan_snapshot_event(last_sent, snapshot)
            }
        }
    }
}

/// 전체 상태 스냅샷이 마지막으로 보낸 revision보다 새로울 때만 이벤트로 만든다.
fn plan_snapshot_event(last_sent: Option<u64>, snapshot: EngineSnapshot) -> Option<JobsEvent> {
    if last_sent.is_some_and(|last| snapshot.revision <= last) {
        None
    } else {
        Some(JobsEvent::Changed(snapshot))
    }
}

/// 브리지의 전달 상태. 마지막으로 성공적으로 보낸 revision만 들고 있다.
#[derive(Debug, Default)]
pub(crate) struct JobsBridge {
    last_sent: Option<u64>,
}

impl JobsBridge {
    /// 아직 아무 갱신도 보내지 않은 상태로 시작한다.
    pub(crate) fn new() -> Self {
        Self { last_sent: None }
    }

    /// 지금까지 성공적으로 보낸 마지막 revision.
    #[cfg(test)]
    fn last_sent(&self) -> Option<u64> {
        self.last_sent
    }

    /// 구독 직후 읽은 초기 전체 상태를 보낸다. 보내기에 성공했을 때만
    /// `last_sent`를 올린다.
    pub(crate) fn send_initial(
        &mut self,
        snapshot: EngineSnapshot,
        emit: impl FnOnce(&JobsEvent) -> bool,
    ) -> Option<u64> {
        self.deliver(plan_snapshot_event(self.last_sent, snapshot), emit)
    }

    /// 엔진 갱신 하나를 처리한다. `emit`이 `true`를 돌려준 경우에만 보낸 것으로
    /// 인정하고 다음 갱신의 기준 revision을 올린다.
    pub(crate) fn dispatch(
        &mut self,
        update: EngineUpdate,
        current_snapshot: impl FnOnce() -> EngineSnapshot,
        emit: impl FnOnce(&JobsEvent) -> bool,
    ) -> Option<u64> {
        self.deliver(
            plan_jobs_event(self.last_sent, update, current_snapshot),
            emit,
        )
    }

    /// broadcast가 밀려 중간 갱신을 놓쳤을 때 현재 전체 상태로 복구한다.
    pub(crate) fn recover_from_lag(
        &mut self,
        current_snapshot: impl FnOnce() -> EngineSnapshot,
        emit: impl FnOnce(&JobsEvent) -> bool,
    ) -> Option<u64> {
        let snapshot = current_snapshot();
        self.deliver(plan_snapshot_event(self.last_sent, snapshot), emit)
    }

    fn deliver(
        &mut self,
        event: Option<JobsEvent>,
        emit: impl FnOnce(&JobsEvent) -> bool,
    ) -> Option<u64> {
        let event = event?;
        let revision = event.revision();
        if emit(&event) {
            self.last_sent = Some(revision);
            Some(revision)
        } else {
            None
        }
    }
}

/// 메인 창에 이벤트를 보낸다. 실패하면 기존 스타일로 로그를 남기고 `false`를
/// 돌려줘 브리지가 `last_sent`를 올리지 않게 한다.
pub(crate) fn emit_to_main_window(app_handle: &AppHandle, event: &JobsEvent) -> bool {
    // jobs-changed와 jobs-progress는 모두 메인 창에만 보낸다. 인증 창에는 이벤트를
    // 들을 capability가 없다.
    let result = match event {
        JobsEvent::Changed(snapshot) => app_handle.emit_to(
            EventTarget::labeled(MAIN_WINDOW_LABEL),
            JOBS_CHANGED_EVENT,
            snapshot,
        ),
        JobsEvent::Progress(progress) => app_handle.emit_to(
            EventTarget::labeled(MAIN_WINDOW_LABEL),
            JOBS_PROGRESS_EVENT,
            progress,
        ),
    };
    match result {
        Ok(()) => true,
        Err(error) => {
            eprintln!("Failed to emit {}: {error}", event.name());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn snapshot(revision: u64) -> EngineSnapshot {
        EngineSnapshot {
            revision,
            jobs: Vec::new(),
            hold: None,
        }
    }

    fn progress(base_revision: u64, revision: u64) -> JobProgressUpdate {
        JobProgressUpdate {
            base_revision,
            revision,
            jobs: Vec::new(),
        }
    }

    fn changed(revision: u64) -> JobsEvent {
        JobsEvent::Changed(snapshot(revision))
    }

    fn progress_event(base_revision: u64, revision: u64) -> JobsEvent {
        JobsEvent::Progress(progress(base_revision, revision))
    }

    #[test]
    fn initial_snapshot_is_emitted_as_jobs_changed() {
        // revision 0인 초기 상태도 한 번 보낸다.
        assert_eq!(
            plan_jobs_event(None, EngineUpdate::Snapshot(snapshot(0)), || {
                panic!("초기 스냅샷은 현재 상태를 다시 읽지 않는다")
            }),
            Some(changed(0))
        );
        assert_eq!(changed(0).name(), JOBS_CHANGED_EVENT);

        let mut bridge = JobsBridge::new();
        let sent = Cell::new(None);
        let revision = bridge.send_initial(snapshot(4), |event| {
            assert_eq!(event.name(), JOBS_CHANGED_EVENT);
            sent.set(Some(event.revision()));
            true
        });
        assert_eq!(revision, Some(4));
        assert_eq!(sent.get(), Some(4));
        assert_eq!(bridge.last_sent(), Some(4));
    }

    #[test]
    fn progress_whose_base_matches_last_sent_is_emitted_as_jobs_progress() {
        let mut bridge = JobsBridge::new();
        assert_eq!(bridge.send_initial(snapshot(3), |_| true), Some(3));

        let mut sent = Vec::new();
        let revision = bridge.dispatch(
            EngineUpdate::Progress(progress(3, 4)),
            || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
            |event| {
                sent.push(event.clone());
                true
            },
        );
        assert_eq!(revision, Some(4));
        assert_eq!(sent, vec![progress_event(3, 4)]);
        assert_eq!(sent[0].name(), JOBS_PROGRESS_EVENT);
        assert_eq!(bridge.last_sent(), Some(4));
    }

    #[test]
    fn progress_with_mismatched_base_falls_back_to_current_snapshot() {
        let mut bridge = JobsBridge::new();
        assert_eq!(bridge.send_initial(snapshot(3), |_| true), Some(3));

        let snapshot_reads = Cell::new(0);
        let mut sent = Vec::new();
        let revision = bridge.dispatch(
            EngineUpdate::Progress(progress(1, 4)),
            || {
                snapshot_reads.set(snapshot_reads.get() + 1);
                snapshot(5)
            },
            |event| {
                sent.push(event.clone());
                true
            },
        );
        assert_eq!(snapshot_reads.get(), 1);
        assert_eq!(revision, Some(5));
        assert_eq!(sent, vec![changed(5)]);
        assert_eq!(sent[0].name(), JOBS_CHANGED_EVENT);
        assert_eq!(bridge.last_sent(), Some(5));
    }

    #[test]
    fn progress_right_after_subscribe_without_initial_snapshot_falls_back_to_snapshot() {
        let mut bridge = JobsBridge::new();
        let mut sent = Vec::new();
        let revision = bridge.dispatch(
            EngineUpdate::Progress(progress(0, 1)),
            || snapshot(1),
            |event| {
                sent.push(event.clone());
                true
            },
        );
        assert_eq!(revision, Some(1));
        assert_eq!(sent, vec![changed(1)]);
        assert_eq!(bridge.last_sent(), Some(1));
    }

    #[test]
    fn stale_and_duplicate_revisions_are_ignored() {
        // 스냅샷: 마지막으로 보낸 revision과 같거나 더 오래되면 보내지 않는다.
        for stale in [3, 2] {
            assert_eq!(
                plan_jobs_event(Some(3), EngineUpdate::Snapshot(snapshot(stale)), || panic!(
                    "오래된 스냅샷은 현재 상태를 다시 읽지 않는다"
                ),),
                None,
                "snapshot revision {stale}"
            );
        }

        // 진행률: 이미 보낸 revision 이하면 버리고 현재 스냅샷도 읽지 않는다.
        for (base, revision) in [(2, 3), (2, 2)] {
            assert_eq!(
                plan_jobs_event(
                    Some(3),
                    EngineUpdate::Progress(progress(base, revision)),
                    || panic!("오래된 진행률은 현재 상태를 다시 읽지 않는다"),
                ),
                None,
                "progress {base}->{revision}"
            );
        }

        // 진짜로 새 스냅샷만 통과한다.
        assert_eq!(
            plan_jobs_event(Some(3), EngineUpdate::Snapshot(snapshot(4)), || {
                panic!("스냅샷 판단에는 현재 상태가 필요 없다")
            }),
            Some(changed(4))
        );

        // 진행률 revision은 새롭지만 base가 맞지 않고 현재 스냅샷도 새롭지 않으면
        // 오래된 상태로 되돌리지 않도록 보내지 않는다.
        assert_eq!(
            plan_jobs_event(
                Some(5),
                EngineUpdate::Progress(progress(3, 6)),
                || snapshot(5),
            ),
            None
        );
    }

    #[test]
    fn state_change_after_base_is_never_skipped_by_progress() {
        // base 2 뒤에 상태 변경(스냅샷 4)이 있었고 진행률 3을 놓친 상황: 진행률 5는
        // base가 4라 이어 붙일 수 없으므로 현재 전체 상태로 복구한다.
        let snapshot_reads = Cell::new(0);
        let event = plan_jobs_event(Some(2), EngineUpdate::Progress(progress(4, 5)), || {
            snapshot_reads.set(snapshot_reads.get() + 1);
            snapshot(5)
        });
        assert_eq!(snapshot_reads.get(), 1);
        assert_eq!(event, Some(changed(5)));
        assert_ne!(event, Some(progress_event(4, 5)));

        // 상태 변경 스냅샷 4를 이미 받은 뒤 늦게 도착한 진행률 3은 무시하고,
        // base 4에 이어지는 진행률 5는 진행률 이벤트로 보낸다.
        assert_eq!(
            plan_jobs_event(Some(4), EngineUpdate::Progress(progress(2, 3)), || panic!(
                "오래된 진행률은 현재 상태를 다시 읽지 않는다"
            ),),
            None
        );
        assert_eq!(
            plan_jobs_event(Some(4), EngineUpdate::Progress(progress(4, 5)), || panic!(
                "base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"
            ),),
            Some(progress_event(4, 5))
        );

        // 브리지를 통해서도 진행률 -> 상태 변경 -> 다음 진행률이 순서대로 나간다.
        let mut bridge = JobsBridge::new();
        assert_eq!(bridge.send_initial(snapshot(2), |_| true), Some(2));
        let mut sent = Vec::new();
        assert_eq!(
            bridge.dispatch(
                EngineUpdate::Progress(progress(2, 3)),
                || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
                |event| {
                    sent.push(event.clone());
                    true
                },
            ),
            Some(3)
        );
        assert_eq!(
            bridge.dispatch(
                EngineUpdate::Snapshot(snapshot(4)),
                || panic!("스냅샷 판단에는 현재 상태가 필요 없다"),
                |event| {
                    sent.push(event.clone());
                    true
                },
            ),
            Some(4)
        );
        assert_eq!(
            bridge.dispatch(
                EngineUpdate::Progress(progress(4, 5)),
                || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
                |event| {
                    sent.push(event.clone());
                    true
                },
            ),
            Some(5)
        );
        assert_eq!(
            sent,
            vec![progress_event(2, 3), changed(4), progress_event(4, 5)]
        );
    }

    #[test]
    fn lagged_broadcast_recovers_with_current_snapshot() {
        let mut bridge = JobsBridge::new();
        assert_eq!(bridge.send_initial(snapshot(3), |_| true), Some(3));

        let snapshot_reads = Cell::new(0);
        let mut sent = Vec::new();
        let revision = bridge.recover_from_lag(
            || {
                snapshot_reads.set(snapshot_reads.get() + 1);
                snapshot(7)
            },
            |event| {
                sent.push(event.clone());
                true
            },
        );
        assert_eq!(snapshot_reads.get(), 1);
        assert_eq!(revision, Some(7));
        assert_eq!(sent, vec![changed(7)]);
        assert_eq!(sent[0].name(), JOBS_CHANGED_EVENT);
        assert_eq!(bridge.last_sent(), Some(7));

        // 현재 스냅샷이 마지막으로 보낸 revision보다 새롭지 않으면 다시 보내지 않는다.
        let revision = bridge.recover_from_lag(
            || snapshot(7),
            |_| panic!("새롭지 않은 스냅샷은 보내지 않는다"),
        );
        assert_eq!(revision, None);
        assert_eq!(bridge.last_sent(), Some(7));

        // 복구한 revision에 이어지는 진행률은 진행률 이벤트로 보낸다.
        assert_eq!(
            bridge.dispatch(
                EngineUpdate::Progress(progress(7, 8)),
                || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
                |_| true,
            ),
            Some(8)
        );
        assert_eq!(bridge.last_sent(), Some(8));
    }

    #[test]
    fn failed_emits_do_not_advance_last_sent() {
        let mut bridge = JobsBridge::new();

        // 초기 스냅샷 전송 실패: 기준 revision이 없다.
        assert_eq!(bridge.send_initial(snapshot(3), |_| false), None);
        assert_eq!(bridge.last_sent(), None);

        // 실패한 뒤 첫 진행률은 base가 3이어도 기준이 없으므로 스냅샷으로 복구한다.
        let mut sent = Vec::new();
        let revision = bridge.dispatch(
            EngineUpdate::Progress(progress(3, 4)),
            || snapshot(4),
            |event| {
                sent.push(event.clone());
                true
            },
        );
        assert_eq!(revision, Some(4));
        assert_eq!(sent, vec![changed(4)]);
        assert_eq!(bridge.last_sent(), Some(4));

        // 진행률 전송 실패: 기준은 4에 머문다.
        assert_eq!(
            bridge.dispatch(
                EngineUpdate::Progress(progress(4, 5)),
                || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
                |_| false,
            ),
            None
        );
        assert_eq!(bridge.last_sent(), Some(4));

        // 다음 진행률은 base가 5라 이어 붙일 수 없으므로 현재 스냅샷(6)으로 복구한다.
        let mut sent = Vec::new();
        let revision = bridge.dispatch(
            EngineUpdate::Progress(progress(5, 6)),
            || snapshot(6),
            |event| {
                sent.push(event.clone());
                true
            },
        );
        assert_eq!(revision, Some(6));
        assert_eq!(sent, vec![changed(6)]);
        assert_eq!(bridge.last_sent(), Some(6));
    }
}
