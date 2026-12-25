//! Validation for the download root in Settings.
//!
//! Saving must really use the folder: create it when missing, write a small
//! probe file, remove it again, and report a specific [`ErrorCode`] when any
//! step fails.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{EngineError, ErrorCode};

const PROBE_FILE_PREFIX: &str = ".hentaipaw-download-root-probe-";
static PROBE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(crate) fn validate_download_root(path: &Path) -> Result<(), EngineError> {
    let display = path.to_string_lossy().into_owned();
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return Err(root_error(
            ErrorCode::DownloadRootNotAbsolute,
            &display,
            format!("The download folder must be an absolute path, got {display:?}."),
        ));
    }

    match fs::metadata(path) {
        Ok(metadata) => {
            if !metadata.is_dir() {
                return Err(root_error(
                    ErrorCode::DownloadRootNotAFolder,
                    &display,
                    format!(
                        "The download folder path exists but is not a folder (it is a file): {display}."
                    ),
                ));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if let Err(create_error) = fs::create_dir_all(path) {
                return Err(root_error(
                    ErrorCode::DownloadRootUnavailable,
                    &display,
                    format!(
                        "The download folder {display} is unavailable: its drive or parent folder cannot be reached or created ({create_error})."
                    ),
                ));
            }
        }
        Err(error) => {
            return Err(root_error(
                ErrorCode::DownloadRootUnavailable,
                &display,
                format!(
                    "The download folder {display} is unavailable: its drive or parent folder cannot be reached ({error})."
                ),
            ));
        }
    }

    probe_write_access(path, &display)
}

fn probe_write_access(path: &Path, display: &str) -> Result<(), EngineError> {
    for _ in 0..8 {
        let sequence = PROBE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let probe_path = path.join(format!(
            "{PROBE_FILE_PREFIX}{}-{nanos}-{sequence}.tmp",
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&probe_path)
        {
            Ok(mut file) => {
                let written = file
                    .write_all(b"hentaipaw-download-root-write-probe\n")
                    .and_then(|_| file.sync_all());
                drop(file);
                let removed = fs::remove_file(&probe_path);
                return match (written, removed) {
                    (Ok(()), Ok(())) => Ok(()),
                    (Err(error), _) => {
                        let _ = fs::remove_file(&probe_path);
                        Err(not_writable(
                            display,
                            format!("a probe file could not be written ({error})"),
                        ))
                    }
                    (Ok(()), Err(error)) => Err(not_writable(
                        display,
                        format!("a probe file could not be removed ({error})"),
                    )),
                };
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(not_writable(
                    display,
                    format!("a probe file could not be created ({error})"),
                ));
            }
        }
    }
    Err(not_writable(
        display,
        "a unique probe file could not be created".to_string(),
    ))
}

fn not_writable(display: &str, detail: String) -> EngineError {
    root_error(
        ErrorCode::DownloadRootNotWritable,
        display,
        format!("The download folder {display} is not writable: {detail}."),
    )
}

fn root_error(code: ErrorCode, path: &str, message: String) -> EngineError {
    EngineError::new(code, message).with_path(path)
}
