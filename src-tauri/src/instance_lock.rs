use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sha2::{Digest, Sha256};
use thiserror::Error;

const LOCK_FILE_NAME: &str = ".instance.lock";

/// Windows `ERROR_SHARING_VIOLATION`, returned when another instance already
/// holds the lock file open with no sharing.
#[cfg(windows)]
const ERROR_SHARING_VIOLATION: i32 = 32;

/// 재실행 알림용 이름 있는 이벤트의 접두사. 데이터 폴더마다 해시로 이름을 나눈다.
#[cfg(windows)]
const ACTIVATION_EVENT_PREFIX: &str = "Local\\HentaiPawDownloader.Instance.";

#[cfg(windows)]
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
#[cfg(windows)]
use windows_sys::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForSingleObject, INFINITE,
};

#[derive(Debug, Error)]
pub enum InstanceLockError {
    #[error("another instance already holds the lock for this data root")]
    AlreadyRunning,
    #[error("could not open the instance lock at {path}: {source}")]
    Open {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Exclusive, per-data-root single-instance lock.
///
/// The lock is an open file handle in `<data_root>\.instance.lock` created with
/// Windows share mode 0. The OS releases the lock when the process exits (even
/// on a crash), and a second process using the same data root cannot open the
/// file. Different data roots use different files, so they can run alongside
/// each other.
pub struct InstanceLock {
    _file: File,
    #[cfg(windows)]
    activation: Option<Arc<ActivationEvent>>,
}

impl InstanceLock {
    pub fn acquire(data_root: &Path) -> Result<Self, InstanceLockError> {
        let path = data_root.join(LOCK_FILE_NAME);
        // 잠금을 잡기 전에 이벤트를 만들어야 한다. 같은 데이터 폴더로 다시
        // 실행한 프로세스가 잠금 충돌을 본 뒤 알릴 대상이 항상 존재한다.
        #[cfg(windows)]
        let activation = match ActivationEvent::create(data_root) {
            Ok(event) => Some(Arc::new(event)),
            Err(error) => {
                // 이벤트를 만들지 못해도 잠금 판정은 바꾸지 않는다. 재실행 시
                // 창을 띄우는 기능만 빠진다.
                eprintln!(
                    "HentaiPaw Downloader: could not create the instance activation event: {error}"
                );
                None
            }
        };
        match open_exclusive(&path) {
            Ok(file) => Ok(Self {
                _file: file,
                #[cfg(windows)]
                activation,
            }),
            Err(source) => {
                if is_already_locked(&source) {
                    #[cfg(windows)]
                    if let Some(activation) = &activation {
                        if let Err(error) = activation.signal() {
                            eprintln!(
                                "HentaiPaw Downloader: could not notify the running instance: {error}"
                            );
                        }
                    }
                    Err(InstanceLockError::AlreadyRunning)
                } else {
                    Err(InstanceLockError::Open { path, source })
                }
            }
        }
    }

    /// 다른 프로세스가 같은 데이터 폴더로 다시 실행될 때 깨어나는 대기자.
    pub fn activation_waiter(&self) -> ActivationWaiter {
        ActivationWaiter {
            #[cfg(windows)]
            event: self.activation.clone(),
        }
    }
}

/// 첫 인스턴스가 재실행 알림을 기다리는 핸들.
#[derive(Clone)]
pub struct ActivationWaiter {
    #[cfg(windows)]
    event: Option<Arc<ActivationEvent>>,
}

impl ActivationWaiter {
    /// 다음 재실행 알림이 올 때까지 기다린다.
    pub fn wait(&self) -> std::io::Result<()> {
        #[cfg(windows)]
        {
            match &self.event {
                Some(event) => event.wait(),
                None => Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "instance activation event is unavailable",
                )),
            }
        }
        #[cfg(not(windows))]
        {
            Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "instance activation is only supported on Windows",
            ))
        }
    }
}

#[cfg(windows)]
struct ActivationEvent {
    handle: HANDLE,
}

#[cfg(windows)]
// SAFETY: 커널 이벤트 핸들은 여러 스레드에서 신호를 보내고 기다리는 데 쓸 수 있다.
unsafe impl Send for ActivationEvent {}
#[cfg(windows)]
// SAFETY: 커널 이벤트 핸들은 여러 스레드에서 신호를 보내고 기다리는 데 쓸 수 있다.
unsafe impl Sync for ActivationEvent {}

#[cfg(windows)]
impl ActivationEvent {
    fn create(data_root: &Path) -> std::io::Result<Self> {
        let name = activation_event_name(data_root);
        // SAFETY: UTF-16 이름은 NUL로 끝나며 호출 동안 살아 있다. 기본 보안
        // 설명자를 쓰므로 같은 사용자 세션의 다른 인스턴스가 같은 이벤트를 연다.
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self { handle })
    }

    fn signal(&self) -> std::io::Result<()> {
        // SAFETY: handle은 이 구조체가 소유한 살아 있는 이벤트 핸들이다.
        if unsafe { SetEvent(self.handle) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    fn wait(&self) -> std::io::Result<()> {
        // SAFETY: handle은 이 구조체가 소유한 살아 있는 이벤트 핸들이다.
        let result = unsafe { WaitForSingleObject(self.handle, INFINITE) };
        if result == WAIT_OBJECT_0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    #[cfg(test)]
    fn wait_for(&self, timeout: std::time::Duration) -> std::io::Result<bool> {
        let millis = timeout.as_millis().min(u128::from(u32::MAX)) as u32;
        // SAFETY: handle은 이 구조체가 소유한 살아 있는 이벤트 핸들이다.
        let result = unsafe { WaitForSingleObject(self.handle, millis) };
        if result == WAIT_OBJECT_0 {
            Ok(true)
        } else if result == windows_sys::Win32::Foundation::WAIT_TIMEOUT {
            Ok(false)
        } else {
            Err(std::io::Error::last_os_error())
        }
    }
}

#[cfg(windows)]
impl Drop for ActivationEvent {
    fn drop(&mut self) {
        // SAFETY: handle은 이 구조체가 소유하며 여기서 마지막으로 쓴다.
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

/// 같은 데이터 폴더는 같은 이벤트 이름을, 다른 폴더는 다른 이름을 쓰도록
/// 정규화한 경로를 해시한다.
#[cfg(windows)]
fn activation_event_name(data_root: &Path) -> Vec<u16> {
    use std::fmt::Write as _;

    let canonical = std::fs::canonicalize(data_root).unwrap_or_else(|_| data_root.to_path_buf());
    let digest = Sha256::digest(canonical.to_string_lossy().as_bytes());
    let mut name = String::from(ACTIVATION_EVENT_PREFIX);
    for byte in digest {
        let _ = write!(name, "{byte:02x}");
    }
    name.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn open_exclusive(path: &Path) -> std::io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;

    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(path)
}

#[cfg(not(windows))]
fn open_exclusive(path: &Path) -> std::io::Result<File> {
    // HentaiPaw Downloader is a Windows desktop app; this fallback exists only
    // so the crate still type-checks on other hosts.
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
}

#[cfg(windows)]
fn is_already_locked(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(ERROR_SHARING_VIOLATION)
}

#[cfg(not(windows))]
fn is_already_locked(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::WouldBlock
}

#[cfg(all(test, windows))]
mod tests {
    use std::time::Duration;

    use windows_sys::Win32::System::Threading::CreateMutexW;

    use super::*;

    struct NamedMutex {
        handle: HANDLE,
    }

    impl NamedMutex {
        fn lock(name: &[u16]) -> Self {
            // SAFETY: UTF-16 이름은 NUL로 끝나며 호출 동안 살아 있다.
            let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
            assert!(
                !handle.is_null(),
                "could not create collision mutex: {}",
                std::io::Error::last_os_error()
            );
            Self { handle }
        }
    }

    impl Drop for NamedMutex {
        fn drop(&mut self) {
            // SAFETY: handle은 이 구조체가 소유하며 여기서 마지막으로 쓴다.
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }

    fn root(temp: &tempfile::TempDir, name: &str) -> PathBuf {
        let path = temp.path().join(name);
        std::fs::create_dir_all(&path).expect("create data root");
        path
    }

    #[test]
    fn event_creation_failure_does_not_prevent_starting() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = root(&temp, "free");
        let _collision = NamedMutex::lock(&activation_event_name(&root));
        let lock = InstanceLock::acquire(&root)
            .expect("event creation failure must not be reported as a lock failure");
        assert!(
            lock.activation_waiter().wait().is_err(),
            "without an activation event, waiting for reactivation is unavailable"
        );
    }

    #[test]
    fn event_creation_failure_still_reports_already_running() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = root(&temp, "locked");
        let _collision = NamedMutex::lock(&activation_event_name(&root));
        let _held =
            open_exclusive(&root.join(LOCK_FILE_NAME)).expect("hold the instance lock file");
        assert!(matches!(
            InstanceLock::acquire(&root),
            Err(InstanceLockError::AlreadyRunning)
        ));
    }

    #[test]
    fn a_second_acquire_for_the_same_root_signals_the_holder() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = root(&temp, "same");
        let first = InstanceLock::acquire(&root).expect("first lock");
        assert!(matches!(
            InstanceLock::acquire(&root),
            Err(InstanceLockError::AlreadyRunning)
        ));
        assert!(
            first
                .activation
                .as_ref()
                .expect("activation event")
                .wait_for(Duration::from_secs(1))
                .expect("wait"),
            "same data root re-launch must signal the first instance"
        );
    }

    #[test]
    fn a_second_acquire_for_another_root_does_not_signal_the_first() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root_a = root(&temp, "a");
        let root_b = root(&temp, "b");
        let first = InstanceLock::acquire(&root_a).expect("first lock");
        let other = InstanceLock::acquire(&root_b).expect("other-root lock");
        assert!(matches!(
            InstanceLock::acquire(&root_b),
            Err(InstanceLockError::AlreadyRunning)
        ));
        assert!(
            !first
                .activation
                .as_ref()
                .expect("activation event")
                .wait_for(Duration::ZERO)
                .expect("poll first"),
            "another data root must not wake the first instance"
        );
        assert!(
            other
                .activation
                .as_ref()
                .expect("activation event")
                .wait_for(Duration::from_secs(1))
                .expect("wait other"),
            "the holder for the same data root must be woken"
        );
    }
}
