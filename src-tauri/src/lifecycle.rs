//! 셸 수명주기 판단과 종료 순서.
//!
//! 창·트레이·메뉴 같은 Tauri 객체와 분리한 순수 판단을 둔다. 종료 요청은
//! [`AppLifecycle`]로 한 번만 받아들이고, 엔진 마무리 future가 끝난 뒤에만
//! 최종 종료 작업을 실행한다.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};

use hentaipaw_engine::{EngineSnapshot, JobStatus};

/// 메인 창의 `[X]`를 눌렀을 때 할 일.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    Hide,
    Minimize,
    Exit,
}

/// 진행 중인 **Download Job**이 하나라도 있는지.
///
/// 계약의 진행 중 작업은 `queued`, `resolving`, `downloading`이다.
pub fn has_active_jobs(snapshot: &EngineSnapshot) -> bool {
    snapshot.jobs.iter().any(|job| {
        matches!(
            job.status,
            JobStatus::Queued | JobStatus::Resolving | JobStatus::Downloading
        )
    })
}

/// `[X]`를 눌렀을 때의 판단. 진행 중인 작업이 그 순간 없으면 끝낸다.
/// 진행 중인 작업이 있으면 그 순간 알림 영역에 등록된 트레이 아이콘이 있을
/// 때만 숨기고, 없으면 최소화한다.
pub fn close_action(has_active_jobs: bool, tray_icon_registered: bool) -> CloseAction {
    if !has_active_jobs {
        CloseAction::Exit
    } else if tray_icon_registered {
        CloseAction::Hide
    } else {
        CloseAction::Minimize
    }
}

/// 트레이 메뉴의 `모두 일시정지`·`모두 재개` 활성 상태.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MenuAvailability {
    pub pause_all: bool,
    pub resume_all: bool,
}

/// 엔진의 `can_pause_all`·`can_resume_all`을 메뉴 활성 상태로 옮긴다.
pub fn menu_availability(can_pause_all: bool, can_resume_all: bool) -> MenuAvailability {
    MenuAvailability {
        pause_all: can_pause_all,
        resume_all: can_resume_all,
    }
}

/// 마지막으로 메뉴에 적용한 활성 상태. 같은 상태를 다시 적용하지 않는다.
#[derive(Debug, Default)]
pub struct MenuSync {
    applied: Option<MenuAvailability>,
}

impl MenuSync {
    /// 이전에 적용한 상태와 다를 때만 새 상태를 돌려준다.
    pub fn update(&mut self, desired: MenuAvailability) -> Option<MenuAvailability> {
        if self.applied == Some(desired) {
            return None;
        }
        self.applied = Some(desired);
        Some(desired)
    }
}

/// 앱의 종료 단계. 종료를 처음 시작한 요청만 통과시킨다.
#[derive(Debug, Default)]
pub struct AppLifecycle {
    exiting: AtomicBool,
}

impl AppLifecycle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_exiting(&self) -> bool {
        self.exiting.load(Ordering::SeqCst)
    }

    /// 종료를 처음 요청한 경우에만 참이다.
    pub fn try_begin_exit(&self) -> bool {
        self.exiting
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    /// 종료를 시작한 뒤에는 창을 다시 띄우지 않는다.
    pub fn allows_show(&self) -> bool {
        !self.is_exiting()
    }
}

/// 첫 종료 요청일 때만 `prepare`를 실행하고, 엔진 마무리 future가 끝난 뒤에
/// `finish`를 한 번 실행하는 작업을 예약한다.
pub fn begin_shutdown<P, S, F, E>(
    lifecycle: &AppLifecycle,
    prepare: P,
    shutdown: S,
    finish: F,
    spawn: E,
) -> bool
where
    P: FnOnce(),
    S: Future<Output = ()> + Send + 'static,
    F: FnOnce() + Send + 'static,
    E: FnOnce(Pin<Box<dyn Future<Output = ()> + Send + 'static>>),
{
    if !lifecycle.try_begin_exit() {
        return false;
    }
    prepare();
    let task: Pin<Box<dyn Future<Output = ()> + Send + 'static>> = Box::pin(async move {
        shutdown.await;
        finish();
    });
    spawn(task);
    true
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use hentaipaw_engine::{DownloadJob, EngineSnapshot, JobProgress, JobStatus, Url};
    use tokio::sync::Notify;

    use super::*;

    fn job(status: JobStatus) -> DownloadJob {
        DownloadJob {
            id: "job".to_string(),
            article_id: 1,
            source_url: "https://example.invalid/articles/1"
                .parse::<Url>()
                .expect("test URL"),
            status,
            progress: JobProgress::default(),
            metadata: None,
            output_folder: None,
            output_archive: None,
            error: None,
            is_replacement: false,
        }
    }

    fn snapshot(statuses: &[JobStatus]) -> EngineSnapshot {
        EngineSnapshot {
            revision: 1,
            jobs: statuses.iter().copied().map(job).collect(),
            hold: None,
            rate_limit: None,
        }
    }

    #[test]
    fn close_action_hides_with_tray_minimizes_without_it_and_exits_when_idle() {
        for status in [
            JobStatus::Queued,
            JobStatus::Resolving,
            JobStatus::Downloading,
        ] {
            let state = snapshot(&[status, JobStatus::Completed]);
            assert!(has_active_jobs(&state), "{status:?} is in-flight");
            assert_eq!(
                close_action(has_active_jobs(&state), true),
                CloseAction::Hide
            );
            assert_eq!(
                close_action(has_active_jobs(&state), false),
                CloseAction::Minimize
            );
        }

        for statuses in [
            vec![],
            vec![JobStatus::Paused],
            vec![JobStatus::Completed],
            vec![JobStatus::Failed],
            vec![JobStatus::Cancelled],
            vec![
                JobStatus::Paused,
                JobStatus::Completed,
                JobStatus::Failed,
                JobStatus::Cancelled,
            ],
        ] {
            let state = snapshot(&statuses);
            assert!(!has_active_jobs(&state), "{statuses:?} are not in-flight");
            assert_eq!(
                close_action(has_active_jobs(&state), true),
                CloseAction::Exit
            );
            assert_eq!(
                close_action(has_active_jobs(&state), false),
                CloseAction::Exit
            );
        }
    }

    #[test]
    fn menu_availability_follows_the_two_engine_flags_and_skips_unchanged_states() {
        for (can_pause_all, can_resume_all) in
            [(false, false), (true, false), (false, true), (true, true)]
        {
            let availability = menu_availability(can_pause_all, can_resume_all);
            assert_eq!(
                availability,
                MenuAvailability {
                    pause_all: can_pause_all,
                    resume_all: can_resume_all,
                }
            );
        }

        let mut sync = MenuSync::default();
        let idle = menu_availability(false, false);
        let running = menu_availability(true, false);
        let paused_by_all = menu_availability(false, true);
        assert_eq!(sync.update(idle), Some(idle));
        assert_eq!(sync.update(idle), None);
        assert_eq!(sync.update(running), Some(running));
        assert_eq!(sync.update(running), None);
        assert_eq!(sync.update(paused_by_all), Some(paused_by_all));
        assert_eq!(sync.update(paused_by_all), None);
    }

    #[tokio::test]
    async fn exit_waits_for_engine_shutdown_before_finishing() {
        let lifecycle = AppLifecycle::new();
        let shutdown_started = Arc::new(Notify::new());
        let release_shutdown = Arc::new(Notify::new());
        let finished = Arc::new(Notify::new());
        let finish_calls = Arc::new(AtomicUsize::new(0));

        let started = begin_shutdown(
            &lifecycle,
            || {},
            {
                let shutdown_started = Arc::clone(&shutdown_started);
                let release_shutdown = Arc::clone(&release_shutdown);
                async move {
                    shutdown_started.notify_one();
                    release_shutdown.notified().await;
                }
            },
            {
                let finish_calls = Arc::clone(&finish_calls);
                let finished = Arc::clone(&finished);
                move || {
                    finish_calls.fetch_add(1, Ordering::SeqCst);
                    finished.notify_one();
                }
            },
            |task| {
                tokio::spawn(task);
            },
        );
        assert!(started);
        assert_eq!(
            finish_calls.load(Ordering::SeqCst),
            0,
            "엔진 마무리가 끝나기 전에 프로세스를 끝내면 안 된다"
        );

        shutdown_started.notified().await;
        assert_eq!(finish_calls.load(Ordering::SeqCst), 0);
        release_shutdown.notify_one();
        tokio::time::timeout(Duration::from_secs(1), finished.notified())
            .await
            .expect("shutdown 뒤 finish가 실행돼야 한다");
        assert_eq!(finish_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn overlapping_exit_requests_run_shutdown_and_finish_once() {
        let lifecycle = AppLifecycle::new();
        let prepare_calls = Arc::new(AtomicUsize::new(0));
        let spawn_calls = Arc::new(AtomicUsize::new(0));
        let finish_calls = Arc::new(AtomicUsize::new(0));
        let release_shutdown = Arc::new(Notify::new());
        let finished = Arc::new(Notify::new());

        let request =
            |prepare: &Arc<AtomicUsize>, finish: &Arc<AtomicUsize>, finished: &Arc<Notify>| {
                let prepare = Arc::clone(prepare);
                let finish = Arc::clone(finish);
                let finished = Arc::clone(finished);
                let release_shutdown = Arc::clone(&release_shutdown);
                (
                    move || {
                        prepare.fetch_add(1, Ordering::SeqCst);
                    },
                    async move {
                        release_shutdown.notified().await;
                    },
                    move || {
                        finish.fetch_add(1, Ordering::SeqCst);
                        finished.notify_one();
                    },
                )
            };
        let (prepare, shutdown, finish_now) = request(&prepare_calls, &finish_calls, &finished);
        let first = begin_shutdown(&lifecycle, prepare, shutdown, finish_now, |task| {
            spawn_calls.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(task);
        });
        assert!(first);

        let (prepare, shutdown, finish_now) = request(&prepare_calls, &finish_calls, &finished);
        let second = begin_shutdown(&lifecycle, prepare, shutdown, finish_now, |task| {
            spawn_calls.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(task);
        });
        assert!(!second, "겹친 종료 요청은 무시해야 한다");
        assert_eq!(prepare_calls.load(Ordering::SeqCst), 1);
        assert_eq!(spawn_calls.load(Ordering::SeqCst), 1);
        assert_eq!(finish_calls.load(Ordering::SeqCst), 0);

        release_shutdown.notify_one();
        tokio::time::timeout(Duration::from_secs(1), finished.notified())
            .await
            .expect("종료가 한 번 끝나야 한다");
        assert_eq!(finish_calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_window_cannot_be_shown_after_exit_begins() {
        let lifecycle = AppLifecycle::new();
        assert!(lifecycle.allows_show());
        assert!(lifecycle.try_begin_exit());
        assert!(
            !lifecycle.allows_show(),
            "종료를 시작한 뒤에는 창을 다시 띄우면 안 된다"
        );
        assert!(lifecycle.is_exiting());
    }
}
