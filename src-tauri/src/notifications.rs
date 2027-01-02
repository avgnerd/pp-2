//! 완료 알림과 처음 숨길 때 안내.
//!
//! 완료 판단은 창·시계·알림 표시와 분리한 [`CompletionNotifier`]가 맡는다.
//! 엔진의 누적 완료 카운터를 감시하는 `tauri::async_runtime` 작업이 차이값을
//! 넘기고, 실제 트레이 알림은 [`Notifications::show_completion`]이
//! `spawn_blocking` 안에서 띄운다. 처음 숨길 때 안내도 같은 트레이 알림 경로를
//! 쓰며, 데이터 폴더의 표식 파일로 한 번만 띄운다.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use hentaipaw_engine::DownloaderEngine;
use tauri::async_runtime::{self, spawn_blocking};

pub(crate) const COMPLETION_TITLE: &str = "다운로드 완료";
pub(crate) const HIDE_HINT_TITLE: &str = "다운로드를 계속합니다";
pub(crate) const HIDE_HINT_BODY: &str =
    "창을 닫아도 트레이에서 계속 받습니다. 앱을 끝내려면 트레이 메뉴에서 종료를 눌러 주세요.";

const COMPLETION_INTERVAL: Duration = Duration::from_secs(30);
const HIDE_HINT_MARKER_FILE_NAME: &str = ".hide-hint-shown";

/// `tray-icon` 0.27.0의 `TrayIcon::new`가 전역 카운터(1부터 시작)에서 받는
/// 알림 영역 아이콘 식별자다. 공개 API가 아니므로 이 앱이
/// `TrayIconBuilder::with_id`로 트레이 아이콘을 하나만 만들고 다른 아이콘을
/// 먼저 만들지 않는다는 전제 위에 쓴다. 전제가 깨지면
/// `Shell_NotifyIconW(NIM_MODIFY)`가 실패를 반환하고 호출 경로가 로그를 남긴다.
#[cfg(windows)]
const TRAY_ICON_UID: u32 = 1;

pub(crate) fn completion_body(count: u64) -> String {
    format!("작품 {count}개를 다운로드했습니다.")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompletionNotification {
    pub(crate) count: u64,
}

#[derive(Debug, Default)]
pub(crate) struct CompletionNotifier {
    pending: u64,
    last_shown: Option<Duration>,
    deadline: Option<Duration>,
}

impl CompletionNotifier {
    /// 완료를 알게 된 순간의 판단. 메인 창이 활성 창이면 그 완료는 버린다.
    pub(crate) fn on_completions(
        &mut self,
        now: Duration,
        count: u64,
        window_active: bool,
    ) -> Option<CompletionNotification> {
        if window_active || count == 0 {
            return None;
        }
        self.pending += count;
        self.show_if_due(now, false)
    }

    /// 묶어 둔 알림을 띄울 차례의 판단. 메인 창이 활성 창이면 묶음을 버린다.
    pub(crate) fn on_timer(
        &mut self,
        now: Duration,
        window_active: bool,
    ) -> Option<CompletionNotification> {
        self.show_if_due(now, window_active)
    }

    pub(crate) fn next_deadline(&self) -> Option<Duration> {
        self.deadline
    }

    fn show_if_due(
        &mut self,
        now: Duration,
        window_active: bool,
    ) -> Option<CompletionNotification> {
        if self.pending == 0 {
            self.deadline = None;
            return None;
        }
        if let Some(last_shown) = self.last_shown {
            let allowed_at = last_shown + COMPLETION_INTERVAL;
            if now < allowed_at {
                self.deadline = Some(allowed_at);
                return None;
            }
        }
        if window_active {
            // 띄울 차례에 창이 활성이면 묶음을 버리고, 마지막 표시 시각은
            // 바꾸지 않아 30초 간격을 쓰지 않는다.
            self.pending = 0;
            self.deadline = None;
            return None;
        }
        let count = self.pending;
        self.pending = 0;
        self.last_shown = Some(now);
        self.deadline = None;
        Some(CompletionNotification { count })
    }
}

pub(crate) fn observe_completed_count(last_seen: &mut u64, observed: u64) -> u64 {
    let delta = observed.saturating_sub(*last_seen);
    *last_seen = observed;
    delta
}

pub(crate) struct Notifications {
    tray_hwnd: AtomicIsize,
    main_hwnd: AtomicIsize,
    data_root: PathBuf,
    hide_hint_lock: Mutex<()>,
}

impl Notifications {
    pub(crate) fn new(data_root: PathBuf) -> Self {
        Self {
            tray_hwnd: AtomicIsize::new(0),
            main_hwnd: AtomicIsize::new(0),
            data_root,
            hide_hint_lock: Mutex::new(()),
        }
    }

    pub(crate) fn set_tray_window(&self, hwnd: isize) {
        self.tray_hwnd.store(hwnd, Ordering::SeqCst);
    }

    pub(crate) fn set_main_window(&self, hwnd: isize) {
        self.main_hwnd.store(hwnd, Ordering::SeqCst);
    }

    pub(crate) fn main_window_is_active(&self) -> bool {
        #[cfg(windows)]
        {
            let hwnd = self.main_hwnd.load(Ordering::SeqCst);
            if hwnd == 0 {
                return false;
            }
            let foreground =
                unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
            foreground as isize == hwnd
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub(crate) fn on_main_window_hidden(self: &Arc<Self>) {
        let notifications = Arc::clone(self);
        spawn_blocking(move || notifications.show_hide_hint());
    }

    fn show_hide_hint(&self) {
        self.show_hide_hint_if_due(|| {
            self.show_tray(HIDE_HINT_TITLE, HIDE_HINT_BODY)
                .map_err(|error| {
                    eprintln!("HentaiPaw Downloader: could not show the hide hint: {error}");
                })
                .is_ok()
        });
    }

    fn show_hide_hint_if_due(&self, show: impl FnOnce() -> bool) {
        let _guard = self
            .hide_hint_lock
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let marker = self.data_root.join(HIDE_HINT_MARKER_FILE_NAME);
        if marker.exists() {
            return;
        }
        if !show() {
            return;
        }
        if let Err(error) = create_marker(&marker) {
            eprintln!(
                "HentaiPaw Downloader: could not record that the hide hint was shown: {error}"
            );
        }
    }

    pub(crate) fn show_completion(&self, count: u64) {
        let body = completion_body(count);
        if let Err(error) = self.show_tray(COMPLETION_TITLE, &body) {
            eprintln!("HentaiPaw Downloader: could not show the completion notification: {error}");
        }
    }

    fn show_tray(&self, title: &str, body: &str) -> Result<(), String> {
        let hwnd = self.tray_hwnd.load(Ordering::SeqCst);
        show_tray_notification(hwnd, title, body)
    }
}

fn create_marker(marker: &Path) -> std::io::Result<()> {
    use std::fs::OpenOptions;
    match OpenOptions::new().write(true).create_new(true).open(marker) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(windows)]
fn show_tray_notification(hwnd: isize, title: &str, body: &str) -> Result<(), String> {
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_INFO, NIIF_INFO, NIM_MODIFY, NOTIFYICONDATAW,
    };

    if hwnd == 0 {
        return Err("the tray icon window is not available".to_string());
    }
    // SAFETY: 모든 필드를 0으로 초기화한 뒤 아래에서 크기와 사용하는 필드만
    // 채운다. 문자열 배열은 0으로 끝나고, 구조체는 호출 동안 유효하다.
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd as windows_sys::Win32::Foundation::HWND;
    data.uID = TRAY_ICON_UID;
    data.uFlags = NIF_INFO;
    copy_utf16(&mut data.szInfoTitle, title);
    copy_utf16(&mut data.szInfo, body);
    data.dwInfoFlags = NIIF_INFO;
    // SAFETY: data는 유효한 NOTIFYICONDATAW이며 기존 트레이 아이콘을 고치는
    // NIM_MODIFY 호출이다.
    let shown = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    if shown != 0 {
        Ok(())
    } else {
        Err(format!(
            "Shell_NotifyIconW returned FALSE: {}",
            std::io::Error::last_os_error()
        ))
    }
}

#[cfg(windows)]
fn copy_utf16(destination: &mut [u16], text: &str) {
    let last = destination.len().saturating_sub(1);
    for (slot, unit) in destination.iter_mut().take(last).zip(text.encode_utf16()) {
        *slot = unit;
    }
}

#[cfg(not(windows))]
fn show_tray_notification(_hwnd: isize, _title: &str, _body: &str) -> Result<(), String> {
    Err("tray notifications are only supported on Windows".to_string())
}

pub(crate) fn spawn_completion_watcher(
    engine: DownloaderEngine,
    notifications: Arc<Notifications>,
) {
    async_runtime::spawn(async move {
        let mut snapshots = engine.subscribe();
        let start = tokio::time::Instant::now();
        let mut last_seen = 0u64;
        let mut notifier = CompletionNotifier::default();
        loop {
            let observed = engine.completed_count();
            let delta = observe_completed_count(&mut last_seen, observed);
            if delta > 0 {
                let now = tokio::time::Instant::now().duration_since(start);
                let active = notifications.main_window_is_active();
                if let Some(notification) = notifier.on_completions(now, delta, active) {
                    let notifications = Arc::clone(&notifications);
                    spawn_blocking(move || notifications.show_completion(notification.count));
                }
            }
            if let Some(deadline) = notifier.next_deadline() {
                tokio::select! {
                    changed = snapshots.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep_until(start + deadline) => {
                        let now = tokio::time::Instant::now().duration_since(start);
                        let active = notifications.main_window_is_active();
                        if let Some(notification) = notifier.on_timer(now, active) {
                            let notifications = Arc::clone(&notifications);
                            spawn_blocking(move || {
                                notifications.show_completion(notification.count);
                            });
                        }
                    }
                }
            } else if snapshots.changed().await.is_err() {
                break;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use super::*;

    const SEC: Duration = Duration::from_secs(1);

    #[test]
    fn completions_within_thirty_seconds_are_bundled_into_the_next_notification() {
        let mut notifier = CompletionNotifier::default();

        assert_eq!(
            notifier.on_completions(Duration::ZERO, 1, false),
            Some(CompletionNotification { count: 1 })
        );
        assert_eq!(notifier.on_completions(5 * SEC, 1, false), None);
        assert_eq!(notifier.on_completions(20 * SEC, 2, false), None);
        assert_eq!(notifier.next_deadline(), Some(30 * SEC));
        assert_eq!(
            notifier.on_timer(30 * SEC, false),
            Some(CompletionNotification { count: 3 })
        );
        assert_eq!(notifier.next_deadline(), None);

        assert_eq!(notifier.on_completions(31 * SEC, 1, false), None);
        assert_eq!(notifier.next_deadline(), Some(60 * SEC));
        assert_eq!(
            notifier.on_timer(60 * SEC, false),
            Some(CompletionNotification { count: 1 })
        );
    }

    #[test]
    fn skipped_observations_do_not_lose_or_double_count_completions() {
        let mut notifier = CompletionNotifier::default();
        let mut last_seen = 0;
        let mut shown = Vec::new();

        for (seconds, observed) in [(0u64, 3u64), (5, 3), (10, 4)] {
            let delta = observe_completed_count(&mut last_seen, observed);
            if let Some(notification) =
                notifier.on_completions(Duration::from_secs(seconds), delta, false)
            {
                shown.push((seconds, notification.count));
            }
        }
        let deadline_before_timer = notifier.next_deadline();
        if let Some(notification) = notifier.on_timer(30 * SEC, false) {
            shown.push((30, notification.count));
        }

        assert_eq!(shown, vec![(0, 3), (30, 1)]);
        assert_eq!(last_seen, 4);
        assert_eq!(
            shown.iter().map(|(_, count)| count).sum::<u64>(),
            4,
            "관찰 사이의 완료를 합친 개수는 늘어난 누적 완료 수와 같아야 한다"
        );
        assert_eq!(deadline_before_timer, Some(30 * SEC));
    }

    #[test]
    fn a_discarded_batch_does_not_use_the_thirty_second_interval() {
        let mut notifier = CompletionNotifier::default();

        assert_eq!(notifier.on_completions(Duration::ZERO, 1, true), None);
        assert_eq!(notifier.next_deadline(), None);
        assert_eq!(
            notifier.on_completions(SEC, 2, false),
            Some(CompletionNotification { count: 2 })
        );
        assert_eq!(notifier.on_completions(2 * SEC, 1, true), None);
        assert_eq!(notifier.on_completions(3 * SEC, 2, false), None);
        assert_eq!(notifier.next_deadline(), Some(31 * SEC));
        assert_eq!(notifier.on_completions(5 * SEC, 1, true), None);
        assert_eq!(notifier.next_deadline(), Some(31 * SEC));

        assert_eq!(notifier.on_timer(31 * SEC, true), None);
        assert_eq!(notifier.next_deadline(), None);
        assert_eq!(
            notifier.on_completions(32 * SEC, 1, false),
            Some(CompletionNotification { count: 1 })
        );
    }

    #[test]
    fn the_hide_hint_is_shown_once_per_data_folder_even_after_restart() {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_root = temp.path().join("data");
        fs::create_dir_all(&data_root).expect("create data root");

        let first = Notifications::new(data_root.clone());
        let mut shown = 0;
        first.show_hide_hint_if_due(|| {
            shown += 1;
            true
        });
        assert_eq!(shown, 1);

        let restarted = Notifications::new(data_root);
        let mut shown_after_restart = 0;
        restarted.show_hide_hint_if_due(|| {
            shown_after_restart += 1;
            true
        });
        assert_eq!(
            shown_after_restart, 0,
            "안내는 다시 시작한 뒤에도 되풀이하지 않는다"
        );

        let other_root = temp.path().join("other-data");
        fs::create_dir_all(&other_root).expect("create other data root");
        let other = Notifications::new(other_root);
        let mut shown_other = 0;
        other.show_hide_hint_if_due(|| {
            shown_other += 1;
            true
        });
        assert_eq!(shown_other, 1, "데이터 폴더마다 한 번 띄운다");
    }

    #[test]
    fn a_failed_hide_hint_display_is_not_recorded() {
        let temp = tempfile::tempdir().expect("tempdir");
        let data_root = temp.path().join("data");
        fs::create_dir_all(&data_root).expect("create data root");
        let notifications = Notifications::new(data_root);

        let mut shown = 0;
        notifications.show_hide_hint_if_due(|| {
            shown += 1;
            false
        });
        assert_eq!(shown, 1);
        notifications.show_hide_hint_if_due(|| {
            shown += 1;
            true
        });
        assert_eq!(
            shown, 2,
            "표시에 실패하면 기록하지 않아 다음 숨김에서 다시 시도한다"
        );

        let mut shown_again = 0;
        notifications.show_hide_hint_if_due(|| {
            shown_again += 1;
            true
        });
        assert_eq!(shown_again, 0, "성공한 뒤에는 다시 띄우지 않는다");
    }
}
