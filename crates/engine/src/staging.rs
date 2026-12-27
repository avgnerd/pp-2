//! **Slide** staging과 최종 폴더 공개를 한곳에 모은 모듈.
//!
//! **Download Job**은 `<download root>\.hentaipaw-staging\<무작위 이름>`에
//! **Slide**를 `.part` 파일로 쓰고 크기와 IEEE `CRC-32`를 계산한 뒤, 완료된
//! 파일만 이름을 바꾼다. 모든 **Slide**가 검증되면 staging 폴더를 기존 대상을
//! 덮어쓰지 않는 이름 바꾸기로 최종 폴더에 공개한다.
//!
//! 이 모듈은 파일과 디렉터리만 다룬다. SQLite 기록과 엔진 상태 갱신은
//! 호출자(`engine.rs`)가 맡는다. 파일 작업 동안 DB 연결 잠금이나 상태
//! 잠금을 쥐지 않는다는 규칙도 호출자의 것이다.

use std::collections::hash_map::RandomState;
use std::collections::HashSet;
use std::fs::{self, File};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use url::Url;

use crate::error::{EngineError, ErrorCode};

/// **Slide** staging 폴더를 담는 download root 아래 폴더 이름.
pub(crate) const STAGING_PARENT_NAME: &str = ".hentaipaw-staging";

/// Windows 공유 위반 이름 바꾸기 재시도의 전체 한도.
const SHARING_RETRY_BUDGET: Duration = Duration::from_secs(3);
const SHARING_RETRY_INITIAL: Duration = Duration::from_millis(10);
const SHARING_RETRY_MAX: Duration = Duration::from_millis(100);
const WRITE_CHUNK_SIZE: usize = 64 * 1024;

/// SQLite에 기록된 **Slide** 한 개의 순서, URL, 파일 이름, 검증 사실.
///
/// `byte_count`와 `crc32`는 둘 다 `Some`일 때만 검증됨이다. 하나만 있는
/// 레코드는 손상된 저장소로 취급한다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlideRecord {
    pub(crate) index: u32,
    pub(crate) url: Url,
    pub(crate) filename: String,
    pub(crate) byte_count: Option<u64>,
    pub(crate) crc32: Option<u32>,
}

impl SlideRecord {
    pub(crate) fn is_verified(&self) -> bool {
        self.byte_count.is_some() && self.crc32.is_some()
    }
}

/// 파일 쓰기와 이름 바꾸기가 실제로 남긴 검증 값.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WrittenSlide {
    pub(crate) byte_count: u64,
    pub(crate) crc32: u32,
}

/// staging 폴더에서 다시 확인한 검증 기록의 운명.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StagingValidation {
    /// 기록된 크기와 `CRC-32`가 디스크와 계속 맞는 **Slide** 인덱스.
    pub(crate) verified: Vec<u32>,
    /// 검증 기록이 있지만 파일이 없거나 내용이 달라 기록을 지워야 하는 인덱스.
    pub(crate) rejected: Vec<u32>,
}

/// 완료 직전 크기 재확인에서 찾은 첫 번째 불일치.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlideMismatch {
    pub(crate) index: u32,
    pub(crate) filename: String,
    pub(crate) path: PathBuf,
    pub(crate) detail: String,
}

/// 최종 폴더로 옮기려는 시도의 결과.
pub(crate) enum FolderMove {
    Moved,
    /// 그 사이 같은 이름의 대상이 생겼다. 다음 이름을 골라야 한다.
    TargetExists,
    Failed(EngineError),
}

fn io_error(message: impl Into<String>) -> EngineError {
    EngineError::new(ErrorCode::IoError, message)
}

fn slide_io_error(index: u32, path: &Path, message: impl Into<String>) -> EngineError {
    io_error(message)
        .with_path(path.to_string_lossy())
        .with_slide_index(index)
}

/// download root 아래 staging 부모 폴더 경로.
pub(crate) fn staging_parent(download_root: &Path) -> PathBuf {
    download_root.join(STAGING_PARENT_NAME)
}

/// 작업마다 새로 만드는 무작위 이름을 포함한 staging 폴더 경로를 만든다.
///
/// 폴더는 아직 만들지 않는다. 호출자는 이 경로를 먼저 DB에 기록한 뒤
/// [`create_staging_folder`]로 폴더를 만든다. 같은 download root를 쓰는 두
/// 앱 데이터 폴더도 프로세스마다 다른 무작위 값을 얻으므로 겹치지 않는다.
pub(crate) fn allocate_staging_folder(download_root: &Path, job_id: &str) -> PathBuf {
    let random = RandomState::new().build_hasher().finish();
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let mut second = RandomState::new().build_hasher();
    second.write_u128(elapsed);
    second.write(std::process::id().to_le_bytes().as_slice());
    let mix = second.finish();
    staging_parent(download_root).join(format!("{job_id}-{random:016x}{mix:016x}"))
}

/// staging 폴더와 필요한 부모 폴더를 만든다.
pub(crate) fn create_staging_folder(folder: &Path) -> Result<(), EngineError> {
    fs::create_dir_all(folder).map_err(|error| {
        io_error(format!(
            "Could not create the staging folder {}: {error}",
            folder.display()
        ))
        .with_path(folder.to_string_lossy())
    })
}

/// download root 자체에 접근할 수 있는지 확인한다.
///
/// 분리된 드라이브처럼 접근할 수 없는 root를 "staging 없음"으로 오해해
/// 검증 기록을 지우지 않기 위해, 기록된 **Slide Sequence**가 있는 작업의
/// 복구는 이 확인을 먼저 한다.
pub(crate) fn ensure_download_root_accessible(download_root: &Path) -> Result<(), EngineError> {
    match fs::metadata(download_root) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(io_error(format!(
            "The download root {} is not a folder.",
            download_root.display()
        ))
        .with_path(download_root.to_string_lossy())),
        Err(error) => Err(io_error(format!(
            "Could not access the download root {}: {error}",
            download_root.display()
        ))
        .with_path(download_root.to_string_lossy())),
    }
}

/// 기록된 staging 폴더가 디스크에 있는지 확인한다.
///
/// `NotFound`만 "없음"으로 본다. 권한 오류 같은 다른 실패는 기록을 지우지
/// 않도록 오류로 전파한다.
pub(crate) fn staging_folder_exists(folder: &Path) -> Result<bool, EngineError> {
    match fs::metadata(folder) {
        Ok(metadata) if metadata.is_dir() => Ok(true),
        Ok(_) => Err(io_error(format!(
            "The recorded staging path {} is not a folder.",
            folder.display()
        ))
        .with_path(folder.to_string_lossy())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(io_error(format!(
            "Could not inspect the staging folder {}: {error}",
            folder.display()
        ))
        .with_path(folder.to_string_lossy())),
    }
}

/// 기록된 검증 값을 사용해 staging의 **Slide** 파일을 다시 확인한다.
///
/// 읽기만 한다. 레코드 정리와 파일 삭제는 호출자가 DB 기록을 먼저 지운 뒤
/// [`remove_unverified_files`]로 한다. 파일이 없거나 크기나 `CRC-32`가
/// 다르면 `rejected`에 넣고, 검증 기록이 없는 **Slide**는 어느 목록에도
/// 넣지 않는다.
pub(crate) fn validate_staging(
    staging: &Path,
    slides: &[SlideRecord],
) -> Result<StagingValidation, EngineError> {
    let mut verified = Vec::new();
    let mut rejected = Vec::new();
    for slide in slides {
        if !slide.is_verified() {
            continue;
        }
        let path = staging.join(&slide.filename);
        match file_matches(&path, slide) {
            Ok(true) => verified.push(slide.index),
            Ok(false) => rejected.push(slide.index),
            Err(error) => {
                return Err(slide_io_error(
                    slide.index,
                    &path,
                    format!(
                        "Could not verify Slide {} in the staging folder {}: {error}",
                        slide.index,
                        path.display()
                    ),
                ));
            }
        }
    }
    Ok(StagingValidation { verified, rejected })
}

/// 검증되지 않은 **Slide**의 파일과 모든 **Slide**의 `.part` 파일을 지운다.
///
/// 지우는 대상은 기록된 staging 폴더 안의 이 작업 파일 이름뿐이다. 그 밖의
/// 파일은 건드리지 않는다. 재귀 삭제를 쓰지 않는다.
pub(crate) fn remove_unverified_files(
    staging: &Path,
    slides: &[SlideRecord],
    verified: &HashSet<u32>,
) -> Result<(), EngineError> {
    for slide in slides {
        let part = staging.join(format!("{}.part", slide.filename));
        remove_file_if_present(&part, slide.index)?;
        if !verified.contains(&slide.index) {
            let target = staging.join(&slide.filename);
            remove_file_if_present(&target, slide.index)?;
        }
    }
    Ok(())
}

fn remove_file_if_present(path: &Path, slide_index: u32) -> Result<(), EngineError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(slide_io_error(
            slide_index,
            path,
            format!(
                "Could not remove the unverified Slide file {}: {error}",
                path.display()
            ),
        )),
    }
}

/// 모든 **Slide**가 검증된 뒤 staging 파일이 모두 있고 크기가 맞는지 다시 본다.
///
/// `CRC-32`는 다시 읽지 않는다. 크기는 썼을 때 기록한 바이트 수와 비교한다.
pub(crate) fn check_staged_sizes(staging: &Path, slides: &[SlideRecord]) -> Option<SlideMismatch> {
    for slide in slides {
        let path = staging.join(&slide.filename);
        let expected = match (slide.byte_count, slide.crc32) {
            (Some(byte_count), Some(_)) => byte_count,
            _ => {
                return Some(SlideMismatch {
                    index: slide.index,
                    filename: slide.filename.clone(),
                    path,
                    detail: "검증 기록이 없다".to_string(),
                });
            }
        };
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() && metadata.len() == expected => {}
            Ok(metadata) if metadata.is_file() => {
                return Some(SlideMismatch {
                    index: slide.index,
                    filename: slide.filename.clone(),
                    path,
                    detail: format!(
                        "기록된 크기 {expected}바이트와 실제 크기 {}바이트가 다르다",
                        metadata.len()
                    ),
                });
            }
            Ok(_) => {
                return Some(SlideMismatch {
                    index: slide.index,
                    filename: slide.filename.clone(),
                    path,
                    detail: "파일이 아니라 폴더나 다른 대상이다".to_string(),
                });
            }
            Err(error) => {
                return Some(SlideMismatch {
                    index: slide.index,
                    filename: slide.filename.clone(),
                    path,
                    detail: format!("파일을 읽을 수 없다: {error}"),
                });
            }
        }
    }
    None
}

/// 최종 폴더의 모든 **Slide**가 기록된 크기와 `CRC-32`까지 맞는지 확인한다.
///
/// 하나라도 검증 기록이 없거나 파일이 없거나 다르면 `false`다. 이 확인은
/// 최종 폴더를 수정하지 않는다.
pub(crate) fn final_folder_matches(folder: &Path, slides: &[SlideRecord]) -> bool {
    slides.iter().all(|slide| {
        slide.is_verified() && file_matches(&folder.join(&slide.filename), slide).unwrap_or(false)
    })
}

/// 파일 크기와 `CRC-32`를 기록 값과 비교한다.
///
/// `Ok(false)`는 파일이 없거나 크기/체크섬이 다른 경우다. 읽기 자체가
/// 실패하면 오류를 돌려준다.
fn file_matches(path: &Path, slide: &SlideRecord) -> io::Result<bool> {
    let (expected_bytes, expected_crc) = match (slide.byte_count, slide.crc32) {
        (Some(byte_count), Some(crc32)) => (byte_count, crc32),
        _ => return Ok(false),
    };
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() != expected_bytes {
        return Ok(false);
    }
    let mut hasher = crc32fast::Hasher::new();
    let mut buffer = vec![0u8; WRITE_CHUNK_SIZE];
    let mut read_total = 0u64;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        read_total += read as u64;
        hasher.update(&buffer[..read]);
    }
    Ok(read_total == expected_bytes && hasher.finalize() == expected_crc)
}

/// **Slide** 본문을 `.part`에 쓰고 `CRC-32`를 스트리밍 계산한 뒤 공개 파일 이름으로 바꾼다.
///
/// 순서: 쓰기 -> flush -> sync -> 파일 닫기 -> 이름 바꾸기. 이름 바꾸기가
/// Windows 공유 위반(오류 5, 32, 33)이면 짧은 간격으로 3초까지 재시도한다.
/// 어떤 단계가 실패해도 이 함수는 대상을 덮어쓰지 않는다.
pub(crate) fn write_slide(
    staging: &Path,
    index: u32,
    filename: &str,
    bytes: &[u8],
) -> Result<WrittenSlide, EngineError> {
    let target = staging.join(filename);
    let part = staging.join(format!("{filename}.part"));
    let mut file = File::create(&part).map_err(|error| {
        slide_io_error(
            index,
            &part,
            format!(
                "Could not create the Slide part file {}: {error}",
                part.display()
            ),
        )
    })?;
    let mut hasher = crc32fast::Hasher::new();
    let mut byte_count = 0u64;
    for chunk in bytes.chunks(WRITE_CHUNK_SIZE.max(1)) {
        file.write_all(chunk).map_err(|error| {
            slide_io_error(
                index,
                &part,
                format!(
                    "Could not write Slide {index} to {}: {error}",
                    part.display()
                ),
            )
        })?;
        hasher.update(chunk);
        byte_count += chunk.len() as u64;
    }
    file.flush().map_err(|error| {
        slide_io_error(
            index,
            &part,
            format!(
                "Could not flush Slide {index} at {}: {error}",
                part.display()
            ),
        )
    })?;
    file.sync_all().map_err(|error| {
        slide_io_error(
            index,
            &part,
            format!(
                "Could not sync Slide {index} at {}: {error}",
                part.display()
            ),
        )
    })?;
    drop(file);

    match rename_with_sharing_retry(&part, &target, true) {
        RenameOutcome::Moved => Ok(WrittenSlide {
            byte_count,
            crc32: hasher.finalize(),
        }),
        RenameOutcome::TargetExists => Err(slide_io_error(
            index,
            &target,
            format!(
                "Could not rename Slide {index} to {}: the target already exists.",
                target.display()
            ),
        )),
        RenameOutcome::SharingExhausted(error) => Err(slide_io_error(
            index,
            &target,
            format!(
                "Could not rename Slide {index} to {} after retrying Windows sharing violations for {} seconds: {error}",
                target.display(),
                SHARING_RETRY_BUDGET.as_secs()
            ),
        )),
        RenameOutcome::Failed(error) => Err(slide_io_error(
            index,
            &target,
            format!("Could not rename Slide {index} to {}: {error}", target.display()),
        )),
    }
}

/// 최종 폴더 후보 이름을 고른다.
///
/// `<articleId>`가 이미 있으면(파일이든 빈 폴더든) 건드리지 않고
/// `<articleId> (2)`, `<articleId> (3)` 순서로 비어 있는 이름을 찾는다.
pub(crate) fn next_free_final_folder(
    download_root: &Path,
    article_id: u64,
) -> Result<PathBuf, EngineError> {
    let mut suffix = 1u64;
    loop {
        let candidate = if suffix == 1 {
            download_root.join(article_id.to_string())
        } else {
            download_root.join(format!("{article_id} ({suffix})"))
        };
        match fs::symlink_metadata(&candidate) {
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(candidate),
            Err(error) => {
                return Err(io_error(format!(
                    "Could not inspect the output folder candidate {}: {error}",
                    candidate.display()
                ))
                .with_path(candidate.to_string_lossy()));
            }
        }
        suffix = suffix.checked_add(1).ok_or_else(|| {
            io_error(format!(
                "Could not find a free output folder name for Article {article_id}."
            ))
        })?;
    }
}

/// staging 폴더를 최종 폴더로 옮긴다.
///
/// 기존 대상을 덮어쓰지 않는다. `MOVEFILE_WRITE_THROUGH`로 옮기고, 공유
/// 위반이면 3초까지 재시도한다. 그 사이 대상이 생겼으면
/// [`FolderMove::TargetExists`]를 돌려주어 호출자가 다음 이름을 고르게 한다.
pub(crate) fn publish_staging_folder(staging: &Path, target: &Path) -> FolderMove {
    match rename_with_sharing_retry(staging, target, false) {
        RenameOutcome::Moved => FolderMove::Moved,
        RenameOutcome::TargetExists => FolderMove::TargetExists,
        RenameOutcome::SharingExhausted(error) => FolderMove::Failed(
            io_error(format!(
                "Could not publish the staging folder {} as {} after retrying Windows sharing violations for {} seconds: {error}",
                staging.display(),
                target.display(),
                SHARING_RETRY_BUDGET.as_secs()
            ))
            .with_path(target.to_string_lossy()),
        ),
        RenameOutcome::Failed(error) => FolderMove::Failed(
            io_error(format!(
                "Could not publish the staging folder {} as {}: {error}",
                staging.display(),
                target.display()
            ))
            .with_path(target.to_string_lossy()),
        ),
    }
}

/// `.hentaipaw-staging`이 비었으면 지운다. 비어 있지 않거나 지우지 못하면 그대로 둔다.
pub(crate) fn remove_staging_parent_if_empty(download_root: &Path) {
    let _ = fs::remove_dir(staging_parent(download_root));
}

enum RenameOutcome {
    Moved,
    TargetExists,
    SharingExhausted(io::Error),
    Failed(io::Error),
}

fn rename_with_sharing_retry(source: &Path, target: &Path, replace: bool) -> RenameOutcome {
    let deadline = Instant::now() + SHARING_RETRY_BUDGET;
    let mut delay = SHARING_RETRY_INITIAL;
    loop {
        match rename_once(source, target, replace) {
            Ok(()) => return RenameOutcome::Moved,
            Err(error) => match classify_rename_error(&error) {
                RenameFailureKind::TargetExists => return RenameOutcome::TargetExists,
                RenameFailureKind::SharingViolation => {
                    let remaining = deadline.saturating_duration_since(Instant::now());
                    if remaining.is_zero() {
                        return RenameOutcome::SharingExhausted(error);
                    }
                    std::thread::sleep(delay.min(remaining));
                    delay = (delay * 2).min(SHARING_RETRY_MAX);
                }
                RenameFailureKind::Other => return RenameOutcome::Failed(error),
            },
        }
    }
}

enum RenameFailureKind {
    TargetExists,
    SharingViolation,
    Other,
}

fn classify_rename_error(error: &io::Error) -> RenameFailureKind {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS, ERROR_LOCK_VIOLATION,
            ERROR_SHARING_VIOLATION,
        };
        if let Some(code) = error.raw_os_error() {
            if code == ERROR_ALREADY_EXISTS as i32 || code == ERROR_FILE_EXISTS as i32 {
                return RenameFailureKind::TargetExists;
            }
            if code == ERROR_ACCESS_DENIED as i32
                || code == ERROR_SHARING_VIOLATION as i32
                || code == ERROR_LOCK_VIOLATION as i32
            {
                return RenameFailureKind::SharingViolation;
            }
        }
    }
    #[cfg(not(windows))]
    {
        if error.kind() == io::ErrorKind::AlreadyExists {
            return RenameFailureKind::TargetExists;
        }
    }
    let _ = error;
    RenameFailureKind::Other
}

#[cfg(windows)]
fn rename_once(source: &Path, target: &Path, replace: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };

    let source: Vec<u16> = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let target: Vec<u16> = target
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut flags = MOVEFILE_WRITE_THROUGH;
    if replace {
        flags |= MOVEFILE_REPLACE_EXISTING;
    }
    // SAFETY: 두 버퍼는 NUL로 끝나는 UTF-16이며 호출 동안 살아 있다.
    let result = unsafe { MoveFileExW(source.as_ptr(), target.as_ptr(), flags) };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn rename_once(source: &Path, target: &Path, replace: bool) -> io::Result<()> {
    if !replace && fs::symlink_metadata(target).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "the rename target already exists",
        ));
    }
    fs::rename(source, target)
}
