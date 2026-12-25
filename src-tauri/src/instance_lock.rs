use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use thiserror::Error;

const LOCK_FILE_NAME: &str = ".instance.lock";

/// Windows `ERROR_SHARING_VIOLATION`, returned when another instance already
/// holds the lock file open with no sharing.
#[cfg(windows)]
const ERROR_SHARING_VIOLATION: i32 = 32;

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
}

impl InstanceLock {
    pub fn acquire(data_root: &Path) -> Result<Self, InstanceLockError> {
        let path = data_root.join(LOCK_FILE_NAME);
        match open_exclusive(&path) {
            Ok(file) => Ok(Self { _file: file }),
            Err(source) => {
                if is_already_locked(&source) {
                    Err(InstanceLockError::AlreadyRunning)
                } else {
                    Err(InstanceLockError::Open { path, source })
                }
            }
        }
    }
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
