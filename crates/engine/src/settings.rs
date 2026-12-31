//! Settings의 download root 검증.
//!
//! 저장은 실제로 폴더를 사용해 봐야 한다. 필요한 폴더를 만들고, 그 안에 고유한
//! 이름의 하위 폴더를 만든 뒤 파일을 쓰기·sync·삭제하고, 마지막으로 하위 폴더를
//! 지운다. 다운로드가 Article 하위 폴더를 만들기 때문에 파일만 만들 수 있는
//! 폴더는 충분하지 않다. 어느 단계든 실패하면 [`ErrorCode`]로 보고한다.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::error::{EngineError, ErrorCode};
use crate::model::Settings;
use crate::naming;

const PROBE_FILE_PREFIX: &str = ".hentaipaw-download-root-probe-";
static PROBE_SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub(crate) const DEFAULT_MAX_CONCURRENT_JOBS: u32 = 2;
pub(crate) const DEFAULT_MAX_CONCURRENT_SLIDES_PER_JOB: u32 = 4;
pub(crate) const DEFAULT_MAX_CONCURRENT_REQUESTS: u32 = 8;
pub(crate) const DEFAULT_LISTING_BATCH_PAGES: u32 = 10;

/// 앱 전체의 현재 동시 처리 한도 세 값을 검사한다.
///
/// 화면은 오류 코드만으로 어느 값이 거부됐는지 구분하므로 값마다 다른 코드를
/// 돌려준다. 이 검사는 저장 경로 미리보기에는 쓰지 않는다.
pub(crate) fn validate_concurrency_settings(settings: &Settings) -> Result<(), EngineError> {
    if !(1..=5).contains(&settings.max_concurrent_jobs) {
        return Err(EngineError::new(
            ErrorCode::MaxConcurrentJobsOutOfRange,
            format!(
                "The maximum number of concurrent Download Jobs must be between 1 and 5 (got {}).",
                settings.max_concurrent_jobs
            ),
        ));
    }
    if !(1..=10).contains(&settings.max_concurrent_slides_per_job) {
        return Err(EngineError::new(
            ErrorCode::MaxConcurrentSlidesPerJobOutOfRange,
            format!(
                "The maximum number of concurrent Slides per Download Job must be between 1 and 10 (got {}).",
                settings.max_concurrent_slides_per_job
            ),
        ));
    }
    if !(8..=12).contains(&settings.max_concurrent_requests) {
        return Err(EngineError::new(
            ErrorCode::MaxConcurrentRequestsOutOfRange,
            format!(
                "The maximum number of concurrent requests must be between 8 and 12 (got {}).",
                settings.max_concurrent_requests
            ),
        ));
    }
    Ok(())
}

/// 한 묶음의 **Listing** 쪽 수가 허용 범위(1~50) 안인지 검사한다.
pub(crate) fn validate_listing_batch_pages(settings: &Settings) -> Result<(), EngineError> {
    if !(1..=50).contains(&settings.listing_batch_pages) {
        return Err(EngineError::new(
            ErrorCode::ListingBatchPagesOutOfRange,
            format!(
                "The number of Listing pages loaded at once must be between 1 and 50 (got {}).",
                settings.listing_batch_pages
            ),
        ));
    }
    Ok(())
}

/// 저장과 미리보기에 공통인 출력 설정 검사.
///
/// 템플릿 문법, 다운로드 루트 절대 경로, 경로 길이 예산을 디스크를 건드리지
/// 않고 확인한다.
pub(crate) fn validate_output_settings(settings: &Settings) -> Result<(), EngineError> {
    naming::validate_output_template(&settings.output_template)?;
    validate_download_root_absolute(&settings.download_root)?;
    naming::validate_output_path_budget(&settings.download_root, &settings.output_template)
}

/// [`validate_output_settings`]를 통과한 다운로드 루트를 실제로 사용해 본다.
pub(crate) fn validate_download_root(path: &Path) -> Result<(), EngineError> {
    let display = path.to_string_lossy().into_owned();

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

/// 다운로드 루트가 비어 있지 않은 절대 경로인지만 본다. 디스크는 건드리지 않는다.
fn validate_download_root_absolute(path: &Path) -> Result<(), EngineError> {
    let display = path.to_string_lossy().into_owned();
    if path.as_os_str().is_empty() || !path.is_absolute() {
        return Err(root_error(
            ErrorCode::DownloadRootNotAbsolute,
            &display,
            format!("The download folder must be an absolute path, got {display:?}."),
        ));
    }
    Ok(())
}

/// 다운로드가 실제로 하는 일과 같은 형태로 하위 폴더 생성과 내부 파일 쓰기를
/// 확인한다. 가능한 실패 경로에서는 만든 파일과 하위 폴더를 지우려고 시도한다.
fn probe_write_access(path: &Path, display: &str) -> Result<(), EngineError> {
    for _ in 0..8 {
        let sequence = PROBE_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let probe_dir = path.join(format!(
            "{PROBE_FILE_PREFIX}{}-{nanos}-{sequence}.dir",
            std::process::id()
        ));
        match fs::create_dir(&probe_dir) {
            Ok(()) => return probe_inside_directory(&probe_dir, display),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(not_writable(
                    display,
                    format!("a probe subfolder could not be created ({error})"),
                ));
            }
        }
    }
    Err(not_writable(
        display,
        "a unique probe subfolder could not be created".to_string(),
    ))
}

fn probe_inside_directory(probe_dir: &Path, display: &str) -> Result<(), EngineError> {
    let probe_file = probe_dir.join("probe.tmp");
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe_file)
    {
        Ok(file) => file,
        Err(error) => {
            let _ = fs::remove_dir(probe_dir);
            return Err(not_writable(
                display,
                format!("a probe file inside the download folder could not be created ({error})"),
            ));
        }
    };
    let written = file
        .write_all(b"hentaipaw-download-root-write-probe\n")
        .and_then(|_| file.sync_all());
    drop(file);
    let removed_file = fs::remove_file(&probe_file);
    let removed_dir = fs::remove_dir(probe_dir);
    match (written, removed_file, removed_dir) {
        (Ok(()), Ok(()), Ok(())) => Ok(()),
        (Err(error), _, _) => {
            let _ = fs::remove_file(&probe_file);
            let _ = fs::remove_dir(probe_dir);
            Err(not_writable(
                display,
                format!("a probe file could not be written ({error})"),
            ))
        }
        (Ok(()), Err(error), _) => {
            let _ = fs::remove_file(&probe_file);
            let _ = fs::remove_dir(probe_dir);
            Err(not_writable(
                display,
                format!("a probe file could not be removed ({error})"),
            ))
        }
        (Ok(()), Ok(()), Err(error)) => Err(not_writable(
            display,
            format!("a probe subfolder could not be removed ({error})"),
        )),
    }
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
