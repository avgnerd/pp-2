//! 결과물을 여는 외부 경계.
//!
//! 엔진은 작업에 기록된 경로만 고르고, 그 자리의 존재·종류·접근 가능성을
//! 확인한 뒤 주입된 [`OutputOpener`]로 연다. 시험은 가짜 구현을 주입해 실제
//! 탐색기나 다른 프로그램을 띄우지 않는다.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::error::{EngineError, ErrorCode};
use crate::model::{DownloadJob, JobStatus};

/// 기록된 결과물을 여는 외부 경계.
pub trait OutputOpener: Send + Sync {
    /// `path`를 Windows 기본 방식으로 연다.
    fn open(&self, path: &Path) -> io::Result<()>;
}

/// 작업에 기록된 결과물 가운데 열 대상.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RecordedOutput {
    Folder(PathBuf),
    Archive(PathBuf),
}

impl RecordedOutput {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Folder(path) | Self::Archive(path) => path,
        }
    }
}

/// 작업의 현재 상태에서 열 대상 경로를 고른다. 폴더 기록이 있으면 폴더,
/// 없으면 `.cbz`다.
///
/// 없는 작업이나 완료되지 않았거나 결과물 기록이 없는 작업은 기록된 경로가
/// 없으므로 `path` 없는 [`ErrorCode::OutputMissing`]이다.
pub(crate) fn recorded_output(
    job: Option<&DownloadJob>,
    job_id: &str,
) -> Result<RecordedOutput, EngineError> {
    let Some(job) = job else {
        return Err(EngineError::new(
            ErrorCode::OutputMissing,
            format!("Download Job {job_id} does not exist."),
        ));
    };
    if job.status != JobStatus::Completed {
        return Err(EngineError::new(
            ErrorCode::OutputMissing,
            format!("Download Job {job_id} has no completed output."),
        ));
    }
    if let Some(folder) = &job.output_folder {
        return Ok(RecordedOutput::Folder(folder.clone()));
    }
    if let Some(archive) = &job.output_archive {
        return Ok(RecordedOutput::Archive(archive.clone()));
    }
    Err(EngineError::new(
        ErrorCode::OutputMissing,
        format!("Download Job {job_id} has no recorded output location."),
    ))
}

/// 기록된 경로가 그 자리에 올바른 종류로 있는지 확인하고 여는 동작을 맡긴다.
///
/// 이 함수는 blocking thread에서 실행되어야 한다. 경로 확인의 어떤 실패(없음·
/// 종류 다름·접근 불가)는 `output_missing`이고 기록된 경로를 싣는다. 여는 동작
/// 자체의 실패는 `io_error`이며 같은 경로를 싣는다.
pub(crate) fn open_recorded_output(
    output: &RecordedOutput,
    opener: &dyn OutputOpener,
) -> Result<(), EngineError> {
    let path = output.path();
    let subject = match output {
        RecordedOutput::Folder(_) => "the recorded output folder",
        RecordedOutput::Archive(_) => "the recorded .cbz file",
    };
    let metadata = fs::metadata(path).map_err(|error| {
        output_missing_error(path, format!("{subject} cannot be reached: {error}"))
    })?;
    match output {
        RecordedOutput::Folder(_) if !metadata.is_dir() => {
            return Err(output_missing_error(
                path,
                format!("{subject} is not a folder"),
            ));
        }
        RecordedOutput::Archive(_) if !metadata.is_file() => {
            return Err(output_missing_error(
                path,
                format!("{subject} is not a file"),
            ));
        }
        RecordedOutput::Folder(_) | RecordedOutput::Archive(_) => {}
    }
    opener.open(path).map_err(|error| {
        EngineError::new(
            ErrorCode::IoError,
            format!("Could not open {}: {error}", path.display()),
        )
        .with_path(path.to_string_lossy())
    })
}

fn output_missing_error(path: &Path, detail: String) -> EngineError {
    EngineError::new(
        ErrorCode::OutputMissing,
        format!(
            "The output at {} could not be opened: {detail}.",
            path.display()
        ),
    )
    .with_path(path.to_string_lossy())
}
