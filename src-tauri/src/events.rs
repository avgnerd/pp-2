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
    fn name(&self) -> &'static str {
        match self {
            Self::Changed(_) => JOBS_CHANGED_EVENT,
            Self::Progress(_) => JOBS_PROGRESS_EVENT,
        }
    }

    /// 이 이벤트가 나타내는 엔진 revision.
    fn revision(&self) -> u64 {
        match self {
            Self::Changed(snapshot) => snapshot.revision,
            Self::Progress(progress) => progress.revision,
        }
    }
}

/// 브리지의 전달 상태. 마지막으로 성공적으로 보낸 revision만 들고 있다.
#[derive(Debug)]
pub(crate) struct JobsBridge {
    last_sent: Option<u64>,
}

impl JobsBridge {
    /// 아직 아무 갱신도 보내지 않은 상태로 시작한다.
    pub(crate) fn new() -> Self {
        Self { last_sent: None }
    }

    /// 현재 전체 상태를 한 번 읽어 마지막으로 성공적으로 보낸 revision보다
    /// 새로울 때만 `jobs-changed`로 보낸다. 초기 스냅샷, broadcast lag 복구,
    /// 스냅샷 대체가 모두 이 경로를 쓴다.
    pub(crate) fn send_snapshot(
        &mut self,
        current_snapshot: impl FnOnce() -> EngineSnapshot,
        emit: impl FnOnce(&JobsEvent) -> bool,
    ) {
        let snapshot = current_snapshot();
        if self.last_sent.is_some_and(|last| snapshot.revision <= last) {
            return;
        }
        self.send(JobsEvent::Changed(snapshot), emit);
    }

    /// 엔진 갱신 하나를 처리한다.
    ///
    /// - `Snapshot`: 마지막보다 새 revision일 때만 `jobs-changed`로 보낸다.
    /// - `Progress`: 이미 보낸 revision 이하면 버린다. `base_revision`이 마지막으로
    ///   보낸 revision과 이어지면 `jobs-progress`로 보낸다. 그 밖의 경우(초기값 없음
    ///   또는 중간 갱신을 놓침)에는 `current_snapshot`으로 현재 전체 상태를 한 번
    ///   읽어 `jobs-changed`로 대체한다. 이렇게 해야 `base_revision` 뒤의 상태 변경을
    ///   진행률만으로 건너뛰지 않는다.
    pub(crate) fn dispatch(
        &mut self,
        update: EngineUpdate,
        current_snapshot: impl FnOnce() -> EngineSnapshot,
        emit: impl FnOnce(&JobsEvent) -> bool,
    ) {
        match update {
            // 갱신에 실린 스냅샷을 그대로 쓰고 현재 상태를 다시 읽지 않는다.
            EngineUpdate::Snapshot(snapshot) => self.send_snapshot(|| snapshot, emit),
            EngineUpdate::Progress(progress) => {
                if self.last_sent.is_some_and(|last| last >= progress.revision) {
                    return;
                }
                if self.last_sent == Some(progress.base_revision) {
                    self.send(JobsEvent::Progress(progress), emit);
                } else {
                    self.send_snapshot(current_snapshot, emit);
                }
            }
        }
    }

    /// `emit`이 `true`를 돌려준 경우에만 보낸 것으로 인정하고 다음 갱신의 기준
    /// revision을 올린다.
    fn send(&mut self, event: JobsEvent, emit: impl FnOnce(&JobsEvent) -> bool) {
        let revision = event.revision();
        if emit(&event) {
            self.last_sent = Some(revision);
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
            rate_limit: None,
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

    fn recording_emit(sent: &mut Vec<JobsEvent>) -> impl FnOnce(&JobsEvent) -> bool + '_ {
        |event| {
            sent.push(event.clone());
            true
        }
    }

    fn counted_snapshot(
        reads: &Cell<usize>,
        revision: u64,
    ) -> impl FnOnce() -> EngineSnapshot + '_ {
        move || {
            reads.set(reads.get() + 1);
            snapshot(revision)
        }
    }

    #[test]
    fn initial_snapshot_and_lag_recovery_send_jobs_changed() {
        // 초기 전체 스냅샷은 revision 0이어도 jobs-changed로 보낸다.
        let mut bridge = JobsBridge::new();
        let mut sent = Vec::new();
        let reads = Cell::new(0);
        bridge.send_snapshot(counted_snapshot(&reads, 0), recording_emit(&mut sent));
        assert_eq!(reads.get(), 1);
        assert_eq!(sent, vec![changed(0)]);
        assert_eq!(sent[0].name(), JOBS_CHANGED_EVENT);

        // broadcast lag 복구는 현재 스냅샷을 한 번 읽어 마지막보다 새면 보낸다.
        bridge.send_snapshot(counted_snapshot(&reads, 7), recording_emit(&mut sent));
        assert_eq!(reads.get(), 2);
        assert_eq!(sent, vec![changed(0), changed(7)]);
        assert_eq!(sent[1].name(), JOBS_CHANGED_EVENT);

        // 마지막보다 새롭지 않은 스냅샷은 다시 보내지 않는다.
        bridge.send_snapshot(counted_snapshot(&reads, 7), |_| {
            panic!("새롭지 않은 lag 복구 스냅샷은 보내지 않는다")
        });
        assert_eq!(reads.get(), 3);
        assert_eq!(sent, vec![changed(0), changed(7)]);

        // 복구한 revision에 이어지는 진행률은 스냅샷을 다시 읽지 않고 보낸다.
        bridge.dispatch(
            EngineUpdate::Progress(progress(7, 8)),
            || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
            recording_emit(&mut sent),
        );
        assert_eq!(sent, vec![changed(0), changed(7), progress_event(7, 8)]);
        assert_eq!(sent[2].name(), JOBS_PROGRESS_EVENT);
    }

    #[test]
    fn progress_chain_and_snapshot_fallback() {
        // base가 이어지는 진행률과 전체 스냅샷이 순서대로 나간다.
        let mut bridge = JobsBridge::new();
        let mut sent = Vec::new();
        bridge.send_snapshot(|| snapshot(2), recording_emit(&mut sent));
        bridge.dispatch(
            EngineUpdate::Progress(progress(2, 3)),
            || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
            recording_emit(&mut sent),
        );
        bridge.dispatch(
            EngineUpdate::Snapshot(snapshot(4)),
            || panic!("스냅샷 갱신은 현재 스냅샷을 읽지 않는다"),
            recording_emit(&mut sent),
        );
        bridge.dispatch(
            EngineUpdate::Progress(progress(4, 5)),
            || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
            recording_emit(&mut sent),
        );
        assert_eq!(
            sent,
            vec![
                changed(2),
                progress_event(2, 3),
                changed(4),
                progress_event(4, 5)
            ]
        );
        assert_eq!(
            sent.iter().map(|event| event.name()).collect::<Vec<_>>(),
            vec![
                JOBS_CHANGED_EVENT,
                JOBS_PROGRESS_EVENT,
                JOBS_CHANGED_EVENT,
                JOBS_PROGRESS_EVENT
            ]
        );

        // base 2 뒤에 상태 변경(스냅샷 4)이 있었고 진행률 3을 놓친 상황: 진행률 5는
        // base가 4라 이어 붙일 수 없으므로 현재 전체 상태를 한 번 읽어 대체한다.
        // 진행률만 보내 상태 변경을 건너뛰지 않는다.
        let mut bridge = JobsBridge::new();
        let mut sent = Vec::new();
        bridge.send_snapshot(|| snapshot(2), recording_emit(&mut sent));
        let reads = Cell::new(0);
        bridge.dispatch(
            EngineUpdate::Progress(progress(4, 5)),
            counted_snapshot(&reads, 5),
            recording_emit(&mut sent),
        );
        assert_eq!(reads.get(), 1);
        assert_eq!(sent, vec![changed(2), changed(5)]);
        assert_eq!(sent[1].name(), JOBS_CHANGED_EVENT);

        // 대체한 스냅샷 5가 기준이 되어 이어지는 진행률은 스냅샷을 다시 읽지 않는다.
        bridge.dispatch(
            EngineUpdate::Progress(progress(5, 6)),
            || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
            recording_emit(&mut sent),
        );
        assert_eq!(sent, vec![changed(2), changed(5), progress_event(5, 6)]);

        // 초기 전체 스냅샷 없이 온 진행률도 현재 스냅샷으로 대체한다.
        let mut bridge = JobsBridge::new();
        let mut sent = Vec::new();
        let reads = Cell::new(0);
        bridge.dispatch(
            EngineUpdate::Progress(progress(0, 1)),
            counted_snapshot(&reads, 1),
            recording_emit(&mut sent),
        );
        assert_eq!(reads.get(), 1);
        assert_eq!(sent, vec![changed(1)]);
        assert_eq!(sent[0].name(), JOBS_CHANGED_EVENT);

        // 대체한 스냅샷 1이 기준이 되어 다음 진행률은 스냅샷 재읽기 없이 나간다.
        bridge.dispatch(
            EngineUpdate::Progress(progress(1, 2)),
            || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
            recording_emit(&mut sent),
        );
        assert_eq!(sent, vec![changed(1), progress_event(1, 2)]);
        assert_eq!(sent[1].name(), JOBS_PROGRESS_EVENT);
    }

    #[test]
    fn stale_and_duplicate_updates_are_ignored() {
        let mut bridge = JobsBridge::new();
        let mut sent = Vec::new();
        bridge.send_snapshot(|| snapshot(3), recording_emit(&mut sent));

        // 마지막으로 보낸 revision과 같거나 더 오래된 스냅샷은 버린다.
        for stale in [3, 2] {
            bridge.dispatch(
                EngineUpdate::Snapshot(snapshot(stale)),
                || panic!("스냅샷 갱신은 현재 스냅샷을 읽지 않는다"),
                |_| panic!("오래된 스냅샷은 보내지 않는다: revision {stale}"),
            );
        }

        // 이미 보낸 revision 이하인 진행률은 현재 스냅샷도 읽지 않고 버린다.
        for (base, revision) in [(2, 3), (2, 2), (3, 3)] {
            bridge.dispatch(
                EngineUpdate::Progress(progress(base, revision)),
                || panic!("오래된 진행률은 현재 스냅샷을 읽지 않는다"),
                |_| panic!("오래된 진행률은 보내지 않는다: {base}->{revision}"),
            );
        }
        assert_eq!(sent, vec![changed(3)]);

        // 진짜로 새 스냅샷만 통과한다.
        bridge.dispatch(
            EngineUpdate::Snapshot(snapshot(4)),
            || panic!("스냅샷 갱신은 현재 스냅샷을 읽지 않는다"),
            recording_emit(&mut sent),
        );
        assert_eq!(sent, vec![changed(3), changed(4)]);

        // 진행률 revision은 새롭지만 base가 맞지 않고 현재 스냅샷도 새롭지 않으면
        // 오래된 상태로 되돌리지 않도록 보내지 않는다. 현재 스냅샷은 한 번 읽는다.
        bridge.send_snapshot(|| snapshot(5), recording_emit(&mut sent));
        let reads = Cell::new(0);
        bridge.dispatch(
            EngineUpdate::Progress(progress(3, 6)),
            counted_snapshot(&reads, 5),
            |_| panic!("새롭지 않은 현재 스냅샷은 보내지 않는다"),
        );
        assert_eq!(reads.get(), 1);
        assert_eq!(sent, vec![changed(3), changed(4), changed(5)]);

        // 버린 진행률은 기준을 바꾸지 않아 base 5에 이어지는 진행률이 그대로 나간다.
        bridge.dispatch(
            EngineUpdate::Progress(progress(5, 6)),
            || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
            recording_emit(&mut sent),
        );
        assert_eq!(
            sent,
            vec![changed(3), changed(4), changed(5), progress_event(5, 6)]
        );
        assert_eq!(sent[3].name(), JOBS_PROGRESS_EVENT);
    }

    #[test]
    fn failed_emits_do_not_advance_last_sent() {
        let mut bridge = JobsBridge::new();
        let mut sent = Vec::new();
        let reads = Cell::new(0);
        let failed_emits = Cell::new(0);

        // 초기 스냅샷 전송 실패: 기준 revision이 없다.
        bridge.send_snapshot(counted_snapshot(&reads, 3), |_| {
            failed_emits.set(failed_emits.get() + 1);
            false
        });
        assert_eq!(reads.get(), 1);
        assert_eq!(failed_emits.get(), 1);
        assert!(sent.is_empty());

        // 실패한 뒤 첫 진행률은 base가 3이어도 기준이 없으므로 스냅샷으로 대체한다.
        bridge.dispatch(
            EngineUpdate::Progress(progress(3, 4)),
            counted_snapshot(&reads, 4),
            recording_emit(&mut sent),
        );
        assert_eq!(reads.get(), 2);
        assert_eq!(sent, vec![changed(4)]);

        // 진행률 전송 실패: 기준은 4에 머문다.
        bridge.dispatch(
            EngineUpdate::Progress(progress(4, 5)),
            || panic!("base가 이어지는 진행률은 현재 스냅샷을 읽지 않는다"),
            |event| {
                assert_eq!(event, &progress_event(4, 5));
                failed_emits.set(failed_emits.get() + 1);
                false
            },
        );
        assert_eq!(failed_emits.get(), 2);
        assert_eq!(sent, vec![changed(4)]);

        // 다음 진행률은 base가 5라 이어 붙일 수 없으므로 현재 스냅샷(6)으로 대체한다.
        bridge.dispatch(
            EngineUpdate::Progress(progress(5, 6)),
            counted_snapshot(&reads, 6),
            recording_emit(&mut sent),
        );
        assert_eq!(reads.get(), 3);
        assert_eq!(sent, vec![changed(4), changed(6)]);

        // 스냅샷 갱신 전송 실패: 기준은 6에 머문다.
        bridge.dispatch(
            EngineUpdate::Snapshot(snapshot(7)),
            || panic!("스냅샷 갱신은 현재 스냅샷을 읽지 않는다"),
            |event| {
                assert_eq!(event, &changed(7));
                failed_emits.set(failed_emits.get() + 1);
                false
            },
        );
        assert_eq!(failed_emits.get(), 3);
        assert_eq!(sent, vec![changed(4), changed(6)]);

        // 실패한 스냅샷 7 뒤의 진행률 8은 base가 기준과 맞지 않아 스냅샷으로 대체된다.
        bridge.dispatch(
            EngineUpdate::Progress(progress(7, 8)),
            counted_snapshot(&reads, 8),
            recording_emit(&mut sent),
        );
        assert_eq!(reads.get(), 4);
        assert_eq!(sent, vec![changed(4), changed(6), changed(8)]);
        assert_eq!(sent[2].name(), JOBS_CHANGED_EVENT);
    }
}
