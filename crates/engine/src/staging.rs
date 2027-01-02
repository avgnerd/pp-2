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
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use url::Url;

use crate::archive::{self, ArchiveError, ArchiveSource};
use crate::error::{EngineError, ErrorCode};
use crate::model::{ArticleMetadata, OutputMode};
use crate::naming;
use crate::sidecar;

/// **Slide** staging 폴더를 담는 download root 아래 폴더 이름.
pub(crate) const STAGING_PARENT_NAME: &str = naming::STAGING_PARENT_NAME;

/// Windows 공유 위반 이름 바꾸기와 staging 부모 생성 경합 재시도의 전체 한도.
const SHARING_RETRY_BUDGET: Duration = Duration::from_secs(3);
const SHARING_RETRY_INITIAL: Duration = Duration::from_millis(10);
const SHARING_RETRY_MAX: Duration = Duration::from_millis(100);
const WRITE_CHUNK_SIZE: usize = 64 * 1024;

/// 폴더 하나를 정리한 시도 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CleanupOutcome {
    /// 정리할 폴더가 없거나 지웠다.
    Done,
    /// 폴더가 비지 않아 지우지 못했다. 파일은 건드리지 않고 잠시 뒤 빈 폴더
    /// 삭제만 다시 시도해야 한다.
    Retry,
}

/// 폴더와 그 빈 부모를 정리한 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FolderCleanup {
    /// 정리 대상 폴더를 지웠거나 이미 없었다.
    pub(crate) target_removed: bool,
    /// 빈 부모 폴더 정리 결과. 대상 폴더가 남으면 `Retry`다.
    pub(crate) parent: CleanupOutcome,
}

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
    pub(crate) path: PathBuf,
    pub(crate) detail: String,
}

/// 최종 폴더로 옮기려는 시도의 결과.
pub(crate) enum FolderMove {
    Moved,
    /// 그 사이 같은 이름의 대상이 생겼다. 다음 이름을 골라야 한다.
    TargetExists,
    /// 이동 시도 직전 크기 재확인에서 찾은 첫 번째 불일치.
    Mismatch(SlideMismatch),
    Failed(EngineError),
}

/// staging의 `.cbz.part`를 최종 `.cbz`로 옮기려는 시도의 결과.
pub(crate) enum ArchiveMove {
    Moved,
    /// 그 사이 같은 이름의 폴더나 `.cbz`가 생겼다. 다음 이름을 골라야 한다.
    TargetExists,
    Failed(EngineError),
}

/// 이 작업이 소유한 staging 폴더 경로.
///
/// 소유권 확인을 통과한 값만 이 타입으로 만들 수 있고, staging 안의 파일을
/// 만들고 지우고 옮기는 함수는 모두 이 타입을 받는다. 실제 파일 작업
/// 직전에는 [`Self::ensure_not_link`]로 부모와 폴더가 연결 폴더가 아닌지
/// 다시 확인한다. 사용자가 고른 download root 자체는 확인하지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OwnedStagingFolder {
    path: PathBuf,
    parent: PathBuf,
}

/// 이 작업이 소유한 최종 폴더 경로.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OwnedFinalFolder {
    path: PathBuf,
}

fn io_error(message: impl Into<String>) -> EngineError {
    EngineError::new(ErrorCode::IoError, message)
}

fn slide_io_error(index: u32, path: &Path, message: impl Into<String>) -> EngineError {
    io_error(message)
        .with_path(path.to_string_lossy())
        .with_slide_index(index)
}

fn link_error(path: &Path, label: &str) -> EngineError {
    io_error(format!(
        "The {label} {} is a symbolic link or junction.",
        path.display()
    ))
    .with_path(path.to_string_lossy())
}

fn sidecar_io_error(path: &Path, action: &str, error: &io::Error) -> EngineError {
    io_error(format!(
        "Could not {action} the Metadata Sidecar {}: {error}",
        path.display()
    ))
    .with_path(path.to_string_lossy())
}

/// 주어진 경로가 연결 폴더(junction 또는 symbolic link)가 아닌지 확인한다.
///
/// `symlink_metadata`의 `file_type().is_symlink()`만 본다. reparse point
/// 속성만 보고 거부하면 OneDrive 같은 일반 폴더까지 막는다. 없는 경로는
/// 연결 폴더가 아니므로 통과한다.
pub(crate) fn ensure_not_link(path: &Path, label: &str) -> Result<(), EngineError> {
    ensure_not_link_step(path, label).map_err(|failure| failure.error)
}

/// 한 번의 확인에서 난 오류와, staging 부모 삭제 경합이라 다시 기다릴 수 있는지.
pub(crate) struct InspectionError {
    error: EngineError,
    race: bool,
}

impl InspectionError {
    pub(crate) fn new(error: EngineError) -> Self {
        Self { error, race: false }
    }

    fn io(error: EngineError, cause: &io::Error) -> Self {
        Self {
            error,
            race: is_staging_parent_race(cause),
        }
    }

    pub(crate) fn is_race(&self) -> bool {
        self.race
    }

    pub(crate) fn into_error(self) -> EngineError {
        self.error
    }
}

fn ensure_not_link_step(path: &Path, label: &str) -> Result<(), InspectionError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(InspectionError::new(link_error(path, label)))
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => {
            let failure = io_error(format!(
                "Could not inspect the {label} {}: {error}",
                path.display()
            ))
            .with_path(path.to_string_lossy());
            Err(InspectionError::io(failure, &error))
        }
    }
}

/// 경합 오류를 다시 시도할 다음 대기 시간과 전체 한도.
pub(crate) struct RetrySchedule {
    deadline: Instant,
    delay: Duration,
}

impl RetrySchedule {
    pub(crate) fn new() -> Self {
        Self {
            deadline: Instant::now() + SHARING_RETRY_BUDGET,
            delay: SHARING_RETRY_INITIAL,
        }
    }

    /// 다음 시도 전에 쉴 시간. 한도가 이미 끝났으면 `None`이다.
    pub(crate) fn next_sleep(&mut self) -> Option<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return None;
        }
        let sleep = self.delay.min(remaining);
        self.delay = (self.delay * 2).min(SHARING_RETRY_MAX);
        Some(sleep)
    }
}

/// staging 부모 폴더 삭제 경합에서 나는 확인 오류를 한도 안에서 다시 시도한다.
struct StagingRaceRetry {
    schedule: RetrySchedule,
}

impl StagingRaceRetry {
    fn new() -> Self {
        Self {
            schedule: RetrySchedule::new(),
        }
    }

    /// 다음 시도 전에 쉰다. 한도가 이미 끝났으면 `false`다.
    fn wait(&mut self) -> bool {
        let Some(sleep) = self.schedule.next_sleep() else {
            return false;
        };
        std::thread::sleep(sleep);
        true
    }
}

/// 확인 한 번을 수행하고, 경합 오류면 한도 안에서 기다렸다가 판정 전체를 다시 한다.
///
/// 판정 전체를 다시 하므로 기다리는 동안 부모가 바뀌었어도 부모 확인부터 다시 거친다.
fn retry_inspection<T>(
    retry: &mut StagingRaceRetry,
    mut inspect: impl FnMut() -> Result<T, InspectionError>,
) -> Result<T, EngineError> {
    loop {
        match inspect() {
            Ok(value) => return Ok(value),
            Err(failure) if failure.race && retry.wait() => {}
            Err(failure) => return Err(failure.error),
        }
    }
}

/// download root 아래 staging 부모 폴더 경로.
pub(crate) fn staging_parent(download_root: &Path) -> PathBuf {
    download_root.join(STAGING_PARENT_NAME)
}

/// 작업마다 새로 만드는 무작위 이름을 포함한 staging 폴더 경로를 만든다.
///
/// 폴더는 아직 만들지 않는다. 호출자는 이 경로를 먼저 DB에 기록한 뒤
/// [`OwnedStagingFolder::create`]로 폴더를 만든다. 같은 download root를 쓰는 두
/// 앱 데이터 폴더도 프로세스마다 다른 무작위 값을 얻으므로 겹치지 않는다.
pub(crate) fn allocate_staging_folder(download_root: &Path, job_id: &str) -> OwnedStagingFolder {
    let random = RandomState::new().build_hasher().finish();
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let mut second = RandomState::new().build_hasher();
    second.write_u128(elapsed);
    second.write(std::process::id().to_le_bytes().as_slice());
    let mix = second.finish();
    let parent = staging_parent(download_root);
    let path = parent.join(format!("{job_id}-{random:016x}{mix:016x}"));
    OwnedStagingFolder { path, parent }
}

/// 기록된 staging 경로가 이 작업 소유인지 확인한다.
///
/// 그 작업의 download root 바로 아래 `.hentaipaw-staging` 안의 폴더 하나이고
/// 이름이 `<job id>-`로 시작해야 한다. 맞지 않으면 이유를 돌려준다.
pub(crate) fn recover_staging_folder(
    download_root: &Path,
    job_id: &str,
    recorded: &Path,
) -> Result<OwnedStagingFolder, String> {
    let parent = staging_parent(download_root);
    let prefix = format!("{job_id}-");
    let owned = recorded.parent() == Some(parent.as_path())
        && recorded
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(&prefix));
    if !owned {
        return Err(format!(
            "The recorded staging folder {} is not owned by Download Job {job_id}.",
            recorded.display()
        ));
    }
    Ok(OwnedStagingFolder {
        path: recorded.to_path_buf(),
        parent,
    })
}

/// 기록된 최종 경로가 이 작업 소유인지 확인한다.
///
/// 이 작업의 템플릿과 저장된 작품 정보로 나올 수 있는 충돌 이름 중 하나와
/// 정확히 같아야 한다. 저장 폴더 밖이나 다른 작품의 이름은 받아들이지 않는다.
pub(crate) fn recover_final_folder(
    download_root: &Path,
    template: &str,
    metadata: &ArticleMetadata,
    recorded: &Path,
) -> Result<OwnedFinalFolder, String> {
    let owned = naming::recorded_final_folder_is_owned(download_root, template, metadata, recorded)
        .map_err(|error| error.message)?;
    if !owned {
        return Err(format!(
            "The recorded final folder {} is not an owned folder name for Article {}.",
            recorded.display(),
            metadata.article_id
        ));
    }
    Ok(OwnedFinalFolder {
        path: recorded.to_path_buf(),
    })
}

impl OwnedStagingFolder {
    /// 이 작업의 staging 폴더 경로.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// 이 작업의 staging 부모 폴더 경로.
    pub(crate) fn parent(&self) -> &Path {
        &self.parent
    }

    /// `.hentaipaw-staging`과 작업의 staging 폴더가 연결 폴더가 아닌지 확인한다.
    fn ensure_not_link(&self) -> Result<(), EngineError> {
        ensure_not_link(&self.parent, "staging parent folder")?;
        ensure_not_link(&self.path, "staging folder")
    }

    /// staging 폴더와 필요한 부모 폴더를 만든다.
    ///
    /// 만들기 전과 뒤에 연결 폴더가 아님을 확인한다. 다른 작업이 끝나며 빈
    /// `.hentaipaw-staging`을 지우는 순간 부모와 자식을 차례로 만들면
    /// `NotFound`나 삭제 대기 중의 접근 거부가 날 수 있고, 부모를 만들려던
    /// 호출이 "이미 있음"을 받은 직후 부모가 사라질 수도 있다. 그 경합에서
    /// 나오는 오류만 확인과 만들기 전체에 걸쳐 [`SHARING_RETRY_BUDGET`] 한도 안에서
    /// 다시 시도한다. 매 시도 전에 연결 폴더가 아닌지 다시 확인한다.
    pub(crate) fn create(&self) -> Result<(), EngineError> {
        let mut retry = StagingRaceRetry::new();
        loop {
            retry_inspection(&mut retry, || self.check_staging_folder_links())?;
            match fs::create_dir_all(&self.path) {
                Ok(()) => break,
                Err(error) if self.is_create_race(&error) => {
                    if !retry.wait() {
                        return Err(self.create_error(&error));
                    }
                }
                Err(error) => return Err(self.create_error(&error)),
            }
        }
        retry_inspection(&mut retry, || self.check_staging_folder_links())
    }

    fn check_staging_folder_links(&self) -> Result<(), InspectionError> {
        ensure_not_link_step(&self.parent, "staging parent folder")?;
        ensure_not_link_step(&self.path, "staging folder")
    }

    /// `create_dir_all` 오류가 부모 폴더 삭제 경합에서 난 것인지.
    fn is_create_race(&self, error: &io::Error) -> bool {
        if is_staging_parent_race(error) {
            return true;
        }
        #[cfg(windows)]
        if error.raw_os_error() == Some(windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS as i32)
        {
            // 부모 자리에 같은 이름의 일반 파일이 실제로 있으면 경합이 아니다.
            return match fs::symlink_metadata(&self.parent) {
                Ok(metadata) => metadata.file_type().is_symlink() || !metadata.is_file(),
                Err(_) => true,
            };
        }
        false
    }

    fn create_error(&self, error: &io::Error) -> EngineError {
        io_error(format!(
            "Could not create the staging folder {}: {error}",
            self.path.display()
        ))
        .with_path(self.path.to_string_lossy())
    }
}

/// staging 부모 폴더를 다른 작업이 지우는 경합에서 날 수 있는 오류인지.
///
/// `create_dir_all`이 부모를 만든 뒤 자식을 만들기 전에 부모가 지워지면
/// `NotFound`가 나고, 삭제가 끝나기를 기다리는 동안 접근이 거부될 수 있다.
/// 그 밖의 오류는 다시 시도하지 않는다.
fn is_staging_parent_race(error: &io::Error) -> bool {
    if error.kind() == io::ErrorKind::NotFound {
        return true;
    }
    #[cfg(windows)]
    if let Some(code) = error.raw_os_error() {
        use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_DELETE_PENDING};
        if code == ERROR_ACCESS_DENIED as i32 || code == ERROR_DELETE_PENDING as i32 {
            return true;
        }
    }
    false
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

/// download root가 있는지 확인하고 없으면 만든다.
///
/// 새 작업은 **Slide Sequence**를 기록하기 전에 이 함수를 거친다. 실패하면
/// `io_error`(`path` 포함)로 끝나며 Slide Sequence는 기록하지 않는다.
pub(crate) fn ensure_download_root_exists(download_root: &Path) -> Result<(), EngineError> {
    match fs::create_dir_all(download_root) {
        Ok(()) => Ok(()),
        Err(error) => Err(io_error(format!(
            "Could not create the download root {}: {error}",
            download_root.display()
        ))
        .with_path(download_root.to_string_lossy())),
    }
}

impl OwnedStagingFolder {
    /// 이어받기 전에 기록된 staging 폴더가 디스크에 있는지 확인한다.
    ///
    /// `NotFound`만 "없음"으로 본다. 권한 오류 같은 다른 실패는 기록을 지우지
    /// 않도록 오류로 전파한다. 연결 폴더는 폴더로 보지 않고 거부한다.
    /// 다른 작업이 빈 staging 부모 폴더를 지우는 경합에서 나는 오류는
    /// [`SHARING_RETRY_BUDGET`] 한도 안에서 다시 시도한다. 삭제가 끝나
    /// `NotFound`가 확인되면 "없음"이고, 한도가 끝나도 접근할 수 없으면 오류다.
    pub(crate) fn exists_for_resume(&self) -> Result<bool, EngineError> {
        let mut retry = StagingRaceRetry::new();
        retry_inspection(&mut retry, || self.exists_step())
    }

    fn exists_step(&self) -> Result<bool, InspectionError> {
        self.check_staging_folder_links()?;
        match fs::symlink_metadata(&self.path) {
            Ok(metadata) if metadata.file_type().is_symlink() => Err(InspectionError::new(
                link_error(&self.path, "staging folder"),
            )),
            Ok(metadata) if metadata.is_dir() => Ok(true),
            Ok(_) => Err(InspectionError::new(
                io_error(format!(
                    "The recorded staging path {} is not a folder.",
                    self.path.display()
                ))
                .with_path(self.path.to_string_lossy()),
            )),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => {
                let failure = io_error(format!(
                    "Could not inspect the staging folder {}: {error}",
                    self.path.display()
                ))
                .with_path(self.path.to_string_lossy());
                Err(InspectionError::io(failure, &error))
            }
        }
    }

    /// 기록된 검증 값을 사용해 staging의 **Slide** 파일을 다시 확인한다.
    ///
    /// 읽기만 한다. 레코드 정리와 파일 삭제는 호출자가 DB 기록을 먼저 지운 뒤
    /// [`Self::remove_unverified_files`]로 한다. 파일이 없거나 크기나 `CRC-32`가
    /// 다르면 `rejected`에 넣고, 검증 기록이 없는 **Slide**는 어느 목록에도
    /// 넣지 않는다.
    pub(crate) fn validate(
        &self,
        slides: &[SlideRecord],
    ) -> Result<StagingValidation, EngineError> {
        self.ensure_not_link()?;
        let mut verified = Vec::new();
        let mut rejected = Vec::new();
        for slide in slides {
            if !slide.is_verified() {
                continue;
            }
            let path = self.path.join(&slide.filename);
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
        &self,
        slides: &[SlideRecord],
        verified: &HashSet<u32>,
    ) -> Result<(), EngineError> {
        self.ensure_not_link()?;
        remove_cleanup_file(&self.archive_part_path())?;
        for slide in slides {
            let part = self.path.join(format!("{}.part", slide.filename));
            remove_file_if_present(&part, slide.index)?;
            if !verified.contains(&slide.index) {
                let target = self.path.join(&slide.filename);
                remove_file_if_present(&target, slide.index)?;
            }
        }
        Ok(())
    }

    /// 기록된 **Slide** 파일, 남은 `.part`, **Metadata Sidecar**와 빈 staging
    /// 폴더를 지운다.
    ///
    /// 이 작업이 기록한 파일 이름과 엔진이 만든 Sidecar 이름만 다룬다. 그 밖의
    /// 파일은 건드리지 않고, staging 폴더가 비었을 때만 지운다. 빈 부모 폴더
    /// 정리는 호출자가 맡는다. staging 폴더가 이미 없으면 아무것도 하지 않는다.
    /// 폴더가 비지 않아 지우지 못하면 [`CleanupOutcome::Retry`]를 돌려준다.
    pub(crate) fn remove_owned_files(
        &self,
        slide_filenames: &[String],
    ) -> Result<CleanupOutcome, EngineError> {
        self.remove_owned_files_attempt(slide_filenames)
            .map_err(InspectionError::into_error)
    }

    /// [`Self::remove_owned_files`] 한 번을 수행하고 경합 여부를 함께 돌려준다.
    pub(crate) fn remove_owned_files_attempt(
        &self,
        slide_filenames: &[String],
    ) -> Result<CleanupOutcome, InspectionError> {
        self.check_staging_folder_links()?;
        if !self.exists_step()? {
            return Ok(CleanupOutcome::Done);
        }
        for filename in slide_filenames {
            remove_cleanup_file(&self.path.join(filename)).map_err(InspectionError::new)?;
            remove_cleanup_file(&self.path.join(format!("{filename}.part")))
                .map_err(InspectionError::new)?;
        }
        remove_cleanup_file(&self.path.join(sidecar::COMIC_INFO_XML))
            .map_err(InspectionError::new)?;
        remove_cleanup_file(&self.path.join(sidecar::INFO_JSON)).map_err(InspectionError::new)?;
        remove_cleanup_file(&self.archive_part_path()).map_err(InspectionError::new)?;
        remove_empty_dir(&self.path).map_err(InspectionError::new)
    }

    /// 재시도에서 기록된 파일은 건드리지 않고 빈 staging 폴더만 지운다.
    pub(crate) fn remove_empty_folder(&self) -> Result<CleanupOutcome, EngineError> {
        self.ensure_not_link()?;
        remove_folder_if_empty(&self.path, "staging folder")
    }

    /// 이 작업의 staging 폴더에서 앱이 만드는 이름의 파일만 지우고 빈 폴더와
    /// 빈 staging 부모를 지운다. 기록된 Slide 목록이 사라진 뒤의 정리에 쓴다.
    pub(crate) fn remove_app_created_files(&self) -> Result<FolderCleanup, EngineError> {
        self.ensure_not_link()?;
        match remove_app_created_folder(&self.path, true, "staging folder")? {
            CleanupOutcome::Done => Ok(FolderCleanup {
                target_removed: true,
                parent: self.remove_parent_if_empty()?,
            }),
            CleanupOutcome::Retry => Ok(FolderCleanup {
                target_removed: false,
                parent: CleanupOutcome::Retry,
            }),
        }
    }
}

/// 앱이 최종 결과물과 staging에 만드는 Slide 파일 이름인지 본다.
fn is_app_slide_cleanup_name(name: &str) -> bool {
    let Some((stem, extension)) = name.rsplit_once('.') else {
        return false;
    };
    stem.len() >= 3
        && stem.bytes().all(|byte| byte.is_ascii_digit())
        && stem.bytes().any(|byte| byte != b'0')
        && !extension.is_empty()
        && extension.len() <= 10
        && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

fn is_app_created_cleanup_file_name(name: &str, include_parts: bool) -> bool {
    if name == sidecar::COMIC_INFO_XML || name == sidecar::INFO_JSON {
        return true;
    }
    if include_parts {
        if name == archive::PART_FILE_NAME {
            return true;
        }
        if let Some(base) = name.strip_suffix(".part") {
            if is_app_slide_cleanup_name(base) {
                return true;
            }
        }
    }
    is_app_slide_cleanup_name(name)
}

/// 폴더 안에서 앱이 만드는 이름의 파일만 지우고, 폴더가 완전히 비었을 때만
/// 폴더를 지운다. 다른 이름의 파일이나 하위 폴더는 건드리지 않고 남겨 둔다.
pub(crate) fn remove_app_created_folder(
    folder: &Path,
    include_parts: bool,
    label: &str,
) -> Result<CleanupOutcome, EngineError> {
    match fs::symlink_metadata(folder) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(link_error(folder, label));
        }
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(io_error(format!(
                "The recorded {label} {} is not a folder.",
                folder.display()
            ))
            .with_path(folder.to_string_lossy()));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(CleanupOutcome::Done),
        Err(error) => {
            return Err(io_error(format!(
                "Could not inspect the {label} {}: {error}",
                folder.display()
            ))
            .with_path(folder.to_string_lossy()));
        }
    }
    let entries = fs::read_dir(folder).map_err(|error| {
        io_error(format!(
            "Could not read the {label} {}: {error}",
            folder.display()
        ))
        .with_path(folder.to_string_lossy())
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            io_error(format!(
                "Could not read an entry in the {label} {}: {error}",
                folder.display()
            ))
            .with_path(folder.to_string_lossy())
        })?;
        let file_type = entry.file_type().map_err(|error| {
            let path = entry.path();
            io_error(format!(
                "Could not inspect {} in the {label} {}: {error}",
                path.display(),
                folder.display()
            ))
            .with_path(path.to_string_lossy())
        })?;
        if !file_type.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_app_created_cleanup_file_name(name, include_parts) {
            continue;
        }
        let path = entry.path();
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io_error(format!(
                    "Could not remove the app-created file {} from the {label}: {error}",
                    path.display()
                ))
                .with_path(path.to_string_lossy()));
            }
        }
    }
    remove_empty_dir(folder)
}

/// 폴더 안의 파일은 건드리지 않고 빈 폴더만 지운다.
///
/// 연결 폴더가 아닌지 확인하고, 폴더가 비어 있지 않으면
/// [`CleanupOutcome::Retry`]를 돌려준다.
pub(crate) fn remove_folder_if_empty(
    folder: &Path,
    label: &str,
) -> Result<CleanupOutcome, EngineError> {
    match fs::symlink_metadata(folder) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(link_error(folder, label)),
        Ok(metadata) if metadata.is_dir() => remove_empty_dir(folder),
        Ok(_) => Err(io_error(format!(
            "The recorded {label} {} is not a folder.",
            folder.display()
        ))
        .with_path(folder.to_string_lossy())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(CleanupOutcome::Done),
        Err(error) => Err(io_error(format!(
            "Could not inspect the {label} {}: {error}",
            folder.display()
        ))
        .with_path(folder.to_string_lossy())),
    }
}

fn remove_empty_dir(path: &Path) -> Result<CleanupOutcome, EngineError> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(CleanupOutcome::Done),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(CleanupOutcome::Done),
        Err(_) => Ok(CleanupOutcome::Retry),
    }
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

fn remove_cleanup_file(path: &Path) -> Result<(), EngineError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(io_error(format!(
            "Could not remove the temporary file {}: {error}",
            path.display()
        ))
        .with_path(path.to_string_lossy())),
    }
}

impl OwnedStagingFolder {
    /// 모든 **Slide**가 검증된 뒤 staging 파일이 모두 있고 크기가 맞는지 다시 본다.
    ///
    /// `CRC-32`는 다시 읽지 않는다. 크기는 썼을 때 기록한 바이트 수와 비교한다.
    /// 검증 기록이 없거나 파일이 없거나 크기가 다르거나 파일이 아니면 첫 번째
    /// 불일치를 돌려준다. `NotFound`가 아닌 읽기 오류는 불일치로 보지 않고
    /// `path`와 `slideIndex`를 담은 `io_error`로 전파한다. 파일 작업 직전에는
    /// 연결 폴더가 아닌지도 확인한다.
    pub(crate) fn check_sizes(
        &self,
        slides: &[SlideRecord],
    ) -> Result<Option<SlideMismatch>, EngineError> {
        self.ensure_not_link()?;
        for slide in slides {
            let path = self.path.join(&slide.filename);
            let expected = match (slide.byte_count, slide.crc32) {
                (Some(byte_count), Some(_)) => byte_count,
                _ => {
                    return Ok(Some(SlideMismatch {
                        index: slide.index,
                        path,
                        detail: "no verification record".to_string(),
                    }));
                }
            };
            match fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() && metadata.len() == expected => {}
                Ok(metadata) if metadata.is_file() => {
                    return Ok(Some(SlideMismatch {
                        index: slide.index,
                        path,
                        detail: format!(
                            "recorded size {expected} bytes, actual size {} bytes",
                            metadata.len()
                        ),
                    }));
                }
                Ok(_) => {
                    return Ok(Some(SlideMismatch {
                        index: slide.index,
                        path,
                        detail: "not a file".to_string(),
                    }));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(Some(SlideMismatch {
                        index: slide.index,
                        path,
                        detail: format!("could not read the file: {error}"),
                    }));
                }
                Err(error) => {
                    return Err(slide_io_error(
                        slide.index,
                        &path,
                        format!(
                        "Could not verify the size of Slide {} in the staging folder {}: {error}",
                        slide.index,
                        path.display()
                    ),
                    ));
                }
            }
        }
        Ok(None)
    }
}

/// 최종 폴더의 모든 **Slide**가 기록된 크기와 `CRC-32`까지 맞는지 확인한다.
///
/// 하나라도 검증 기록이 없거나 파일이 없거나 다르면 `Ok(false)`다. 그 밖의
/// 읽기 오류는 `path`와 `slideIndex`를 담은 `io_error`로 전파한다. 이 확인은
/// 최종 폴더를 수정하지 않는다.
pub(crate) fn final_folder_matches(
    folder: &Path,
    slides: &[SlideRecord],
) -> Result<bool, EngineError> {
    for slide in slides {
        if !slide.is_verified() {
            return Ok(false);
        }
        let path = folder.join(&slide.filename);
        match file_matches(&path, slide) {
            Ok(true) => {}
            Ok(false) => return Ok(false),
            Err(error) => {
                return Err(slide_io_error(
                    slide.index,
                    &path,
                    format!(
                        "Could not verify Slide {} in the final folder {}: {error}",
                        slide.index,
                        path.display()
                    ),
                ));
            }
        }
    }
    Ok(true)
}

impl OwnedFinalFolder {
    /// 이 작업의 최종 폴더 경로.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    /// 최종 폴더의 모든 **Slide**가 기록된 크기와 `CRC-32`까지 맞는지 확인한다.
    pub(crate) fn matches(&self, slides: &[SlideRecord]) -> Result<bool, EngineError> {
        final_folder_matches(&self.path, slides)
    }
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
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !metadata.is_file() || metadata.len() != expected_bytes {
        return Ok(false);
    }
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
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

impl OwnedStagingFolder {
    /// **Slide** 본문을 `.part`에 쓰고 `CRC-32`를 스트리밍 계산한 뒤 공개 파일 이름으로 바꾼다.
    ///
    /// 순서: 쓰기 -> flush -> sync -> 파일 닫기 -> 이름 바꾸기. 이름 바꾸기가
    /// Windows 공유 위반(오류 5, 32, 33)이면 짧은 간격으로 3초까지 재시도한다.
    /// 재시도할 때마다 먼저 staging 부모와 폴더가 연결 폴더가 아닌지 확인한다.
    /// `.part`의 이름 바꾸기는 자기 staging 폴더 안의 같은 이름 파일을 대체할 수
    /// 있으며, 그 파일은 검증 기록이 없는 **Slide** 파일이다. staging 폴더 밖의
    /// 대상은 덮어쓰지 않는다.
    ///
    /// 남아 있는 자기 `.part`를 먼저 지우고 새 파일로만 연다. 하드 링크로 이어진 다른 파일이 있으면 그 내용을 바꾸지 않기 위해서다.
    pub(crate) fn write_slide(
        &self,
        index: u32,
        filename: &str,
        bytes: &[u8],
    ) -> Result<WrittenSlide, EngineError> {
        self.ensure_not_link()?;
        let target = self.path.join(filename);
        let part = self.path.join(format!("{filename}.part"));
        remove_file_if_present(&part, index)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)
            .map_err(|error| {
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

        let outcome = rename_with_retry::<std::convert::Infallible>(
            &part,
            &target,
            true,
            || self.ensure_not_link().map(|()| None),
            rename_once,
        );
        match outcome {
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
            RenameOutcome::CheckFailed(error) => Err(error),
            RenameOutcome::Rejected(never) => match never {},
        }
    }

    /// **Metadata Sidecar** 이름·바이트 목록을 staging 폴더에 새로 쓴다.
    ///
    /// 목록은 [`sidecar::metadata_sidecars`]가 만든 것을 그대로 쓰며 `.cbz`
    /// 항목과 같은 바이트다. 각 파일을 쓰기 → flush → sync → 닫기까지 마치고,
    /// 기존 파일은 잘라서 이어받은 staging에 남은 부분 내용이 섞이지 않게 한다.
    /// 실패하면 실패한 파일 경로를 담은 `io_error`를 돌려주며, 이미 쓴 다른
    /// 파일과 검증된 **Slide**는 건드리지 않는다.
    pub(crate) fn write_metadata_sidecars(
        &self,
        sidecars: &[(String, Vec<u8>)],
    ) -> Result<(), EngineError> {
        self.ensure_not_link()?;
        for (filename, bytes) in sidecars {
            self.write_sidecar_file(filename, bytes)?;
        }
        Ok(())
    }

    fn write_sidecar_file(&self, filename: &str, bytes: &[u8]) -> Result<(), EngineError> {
        let path = self.path.join(filename);
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .map_err(|error| sidecar_io_error(&path, "create", &error))?;
        file.write_all(bytes)
            .map_err(|error| sidecar_io_error(&path, "write", &error))?;
        file.flush()
            .map_err(|error| sidecar_io_error(&path, "flush", &error))?;
        file.sync_all()
            .map_err(|error| sidecar_io_error(&path, "sync", &error))?;
        drop(file);
        Ok(())
    }
}

/// 최종 결과물 후보 이름을 고른다.
///
/// 대소문자를 무시한 `reserved`의 기본 이름 경로와, 그 작업의 **Output Mode**가
/// 만드는 후보 결과물(`folder`는 폴더, `cbz`는 같은 이름의 `.cbz`,
/// `folderAndCbz`는 둘 다)은 건드리지 않는다. 다른 모드가 만드는 경로는
/// 겹침으로 보지 않는다. 아직 끝나지 않은 다른 작업이 맡아 둔 기본 이름은
/// 모드와 관계없이 `reserved`로 거른다. 충돌 접미사 순서와 길이 계산은 이름
/// 모듈이 정한다. 하위 폴더는 후보를 고를 때 만들지 않고 공개 직전에 만든다.
pub(crate) fn next_free_final_folder(
    download_root: &Path,
    template: &str,
    metadata: &ArticleMetadata,
    mode: OutputMode,
    reserved: &HashSet<String>,
) -> Result<OwnedFinalFolder, EngineError> {
    let mut attempt = 0u64;
    loop {
        let candidate =
            naming::resolve_output_folder_attempt(download_root, template, metadata, attempt)?;
        if !reserved.contains(&naming::path_key(&candidate))
            && !any_output_exists(mode, &candidate)?
        {
            return Ok(OwnedFinalFolder { path: candidate });
        }
        attempt = attempt.checked_add(1).ok_or_else(|| {
            io_error(format!(
                "Could not find a free output folder name for Article {}.",
                metadata.article_id
            ))
        })?;
    }
}

/// 한 **Output Mode**가 최종 기본 이름에 대해 만드는 결과물 경로 중 하나라도
/// 이미 있는지 본다. 연결 폴더도 "있음"이다.
fn any_output_exists(mode: OutputMode, base: &Path) -> Result<bool, EngineError> {
    let paths = [
        mode.writes_folder().then(|| base.to_path_buf()),
        mode.writes_archive().then(|| naming::archive_path(base)),
    ];
    for path in paths.into_iter().flatten() {
        match fs::symlink_metadata(&path) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io_error(format!(
                    "Could not inspect the output candidate {}: {error}",
                    path.display()
                ))
                .with_path(path.to_string_lossy()));
            }
        }
    }
    Ok(false)
}

impl OwnedStagingFolder {
    /// staging 안에서 `.cbz`를 만들고 검증할 임시 파일 경로.
    pub(crate) fn archive_part_path(&self) -> PathBuf {
        self.path.join(archive::PART_FILE_NAME)
    }

    /// 모든 **Slide**와 **Metadata Sidecar**로 `.cbz.part`를 만들고 다시 열어
    /// 이름·개수·크기·`CRC-32`를 확인한다.
    ///
    /// 실패·취소·**Slide** 불일치 때는 이 작업의 `.cbz.part`를 한 번 지운다.
    /// **Slide** 파일과 검증 기록은 건드리지 않는다. `cancel`이 참이면 쓰기와
    /// 검증을 청크 사이에서 멈춘다.
    pub(crate) fn build_archive(
        &self,
        slides: &[SlideRecord],
        sidecars: &[(String, Vec<u8>)],
        cancel: &dyn Fn() -> bool,
    ) -> Result<(), ArchiveError> {
        if let Err(error) = self.ensure_not_link() {
            return Err(ArchiveError::Io(error));
        }
        let part = self.archive_part_path();
        if let Err(error) = remove_cleanup_file(&part) {
            return Err(ArchiveError::Io(error));
        }
        let outcome = (|| {
            let slide_paths = slides
                .iter()
                .map(|slide| self.path.join(&slide.filename))
                .collect::<Vec<_>>();
            let mut sources = Vec::with_capacity(slides.len() + sidecars.len());
            for (slide, path) in slides.iter().zip(&slide_paths) {
                let (Some(byte_count), Some(crc32)) = (slide.byte_count, slide.crc32) else {
                    return Err(ArchiveError::SlideMismatch {
                        index: slide.index,
                        filename: slide.filename.clone(),
                        detail: "no verification record".to_string(),
                    });
                };
                sources.push(ArchiveSource::Slide {
                    path: path.as_path(),
                    index: slide.index,
                    filename: &slide.filename,
                    byte_count,
                    crc32,
                });
            }
            for (name, bytes) in sidecars {
                sources.push(ArchiveSource::Bytes { name, bytes });
            }
            archive::build_and_verify(&part, &sources, cancel)
        })();
        if outcome.is_err() {
            let _ = remove_cleanup_file(&part);
        }
        outcome
    }

    /// 검증을 마친 `.cbz.part`를 최종 `.cbz`로 옮긴다.
    ///
    /// 기존 대상을 덮어쓰지 않는다. 옮기기 직전마다 staging이 연결 폴더가
    /// 아닌지, `.cbz.part`가 파일인지, 그 작업의 모드가 만드는 결과물 경로가
    /// 그 사이 생기지 않았는지 확인한다. 겹치면 [`ArchiveMove::TargetExists`]를
    /// 돌려주어 호출자가 다음 이름을 고르게 한다.
    pub(crate) fn publish_archive(
        &self,
        target: &OwnedFinalFolder,
        mode: OutputMode,
    ) -> ArchiveMove {
        let base_target = target.path();
        let archive_target = naming::archive_path(base_target);
        if let Err(error) = ensure_output_parent(&archive_target) {
            return ArchiveMove::Failed(error);
        }
        let part = self.archive_part_path();
        let outcome = rename_with_retry::<()>(
            &part,
            &archive_target,
            false,
            || {
                self.ensure_not_link()?;
                let part_metadata = fs::symlink_metadata(&part).map_err(|error| {
                    io_error(format!(
                        "Could not inspect the archive part file {}: {error}",
                        part.display()
                    ))
                    .with_path(part.to_string_lossy())
                })?;
                if !part_metadata.is_file() {
                    return Err(io_error(format!(
                        "The archive part file {} is not a file.",
                        part.display()
                    ))
                    .with_path(part.to_string_lossy()));
                }
                if any_output_exists(mode, base_target)? {
                    return Ok(Some(()));
                }
                Ok(None)
            },
            rename_once,
        );
        match outcome {
            RenameOutcome::Moved => ArchiveMove::Moved,
            RenameOutcome::TargetExists | RenameOutcome::Rejected(()) => {
                ArchiveMove::TargetExists
            }
            RenameOutcome::CheckFailed(error) => ArchiveMove::Failed(error),
            RenameOutcome::SharingExhausted(error) => ArchiveMove::Failed(
                io_error(format!(
                    "Could not publish the archive {} as {} after retrying Windows sharing violations for {} seconds: {error}",
                    part.display(),
                    archive_target.display(),
                    SHARING_RETRY_BUDGET.as_secs()
                ))
                .with_path(archive_target.to_string_lossy()),
            ),
            RenameOutcome::Failed(error) => ArchiveMove::Failed(
                io_error(format!(
                    "Could not publish the archive {} as {}: {error}",
                    part.display(),
                    archive_target.display()
                ))
                .with_path(archive_target.to_string_lossy()),
            ),
        }
    }

    /// 겹침이나 폴더 옮기기 실패로 공개를 되돌릴 때, 이 작업이 방금 놓은
    /// `.cbz`를 staging의 `.cbz.part`로 되돌린다.
    ///
    /// 덮어쓰지 않는 이름 바꾸기만 한다. 원본이 연결 파일이면 옮기지 않는다.
    /// staging에 이미 `.cbz.part`가 있으면 지우지 않고 `TargetExists` 오류로 남긴다.
    pub(crate) fn restore_archive_from(&self, source_archive: &Path) -> Result<(), EngineError> {
        self.ensure_not_link()?;
        ensure_not_link(source_archive, "published archive")?;
        let metadata = fs::symlink_metadata(source_archive).map_err(|error| {
            io_error(format!(
                "Could not inspect the published archive {}: {error}",
                source_archive.display()
            ))
            .with_path(source_archive.to_string_lossy())
        })?;
        if !metadata.is_file() {
            return Err(io_error(format!(
                "The published archive {} is not a file.",
                source_archive.display()
            ))
            .with_path(source_archive.to_string_lossy()));
        }
        let part = self.archive_part_path();
        let outcome = rename_with_retry::<std::convert::Infallible>(
            source_archive,
            &part,
            false,
            || self.ensure_not_link().map(|()| None),
            rename_once,
        );
        match outcome {
            RenameOutcome::Moved => Ok(()),
            RenameOutcome::TargetExists => Err(io_error(format!(
                "Could not restore the published archive {} to {}: the target already exists.",
                source_archive.display(),
                part.display()
            ))
            .with_path(part.to_string_lossy())),
            RenameOutcome::SharingExhausted(error) => Err(io_error(format!(
                "Could not restore the published archive {} to {} after retrying Windows sharing violations for {} seconds: {error}",
                source_archive.display(),
                part.display(),
                SHARING_RETRY_BUDGET.as_secs()
            ))
            .with_path(source_archive.to_string_lossy())),
            RenameOutcome::Failed(error) => Err(io_error(format!(
                "Could not restore the published archive {} to {}: {error}",
                source_archive.display(),
                part.display()
            ))
            .with_path(source_archive.to_string_lossy())),
            RenameOutcome::CheckFailed(error) => Err(error),
            RenameOutcome::Rejected(never) => match never {},
        }
    }

    /// 공개한 새 폴더를 원래 staging 자리로 되돌린다. 덮어쓰지 않는 이름 바꾸기만 한다.
    pub(crate) fn restore_folder_from(&self, source_folder: &Path) -> Result<(), EngineError> {
        self.ensure_not_link()?;
        ensure_not_link(source_folder, "published output folder")?;
        let metadata = fs::symlink_metadata(source_folder).map_err(|error| {
            io_error(format!(
                "Could not inspect the published output folder {}: {error}",
                source_folder.display()
            ))
            .with_path(source_folder.to_string_lossy())
        })?;
        if metadata.file_type().is_symlink() || !metadata.is_dir() {
            return Err(io_error(format!(
                "The published output folder {} is not a non-link folder.",
                source_folder.display()
            ))
            .with_path(source_folder.to_string_lossy()));
        }
        if let Some(parent) = self.path.parent() {
            ensure_not_link(parent, "staging parent folder")?;
            fs::create_dir_all(parent).map_err(|error| {
                io_error(format!(
                    "Could not create the staging parent folder {}: {error}",
                    parent.display()
                ))
                .with_path(parent.to_string_lossy())
            })?;
        }
        match move_no_replace(source_folder, &self.path) {
            Ok(MoveNoReplace::Moved) => Ok(()),
            Ok(MoveNoReplace::TargetExists) => Err(io_error(format!(
                "Could not restore the published folder {} to {}: the target already exists.",
                source_folder.display(),
                self.path.display()
            ))
            .with_path(self.path.to_string_lossy())),
            Err(error) => Err(error),
        }
    }

    /// staging 폴더를 최종 폴더로 옮긴다.
    ///
    /// 기존 대상을 덮어쓰지 않는다. `MOVEFILE_WRITE_THROUGH`로 옮기고, 공유
    /// 위반이면 3초까지 재시도한다. 매 이동 시도 직전에 staging 부모와 폴더가
    /// 연결 폴더가 아닌지, 모든 **Slide** 파일이 기록된 크기로 남아 있는지
    /// 확인한다. 불일치하면 [`FolderMove::Mismatch`]를 돌려준다. 그 사이
    /// 대상이 생겼으면 [`FolderMove::TargetExists`]를 돌려주어 호출자가 다음 이름을 고르게 한다.
    pub(crate) fn publish(&self, target: &OwnedFinalFolder, slides: &[SlideRecord]) -> FolderMove {
        // 하위 폴더는 최종 폴더로 옮기기 직전에 만든다. 여기서 실패하면 staging은
        // 그대로 남고 호출자가 `io_error`(`path` 포함)로 작업을 끝낸다.
        if let Err(error) = ensure_output_parent(target.path()) {
            return FolderMove::Failed(error);
        }
        let outcome = rename_with_retry(
            &self.path,
            target.path(),
            false,
            // 매 이동 시도 직전에 연결 폴더와 모든 Slide의 존재·크기를 확인한다.
            // 확인과 이동 사이의 아주 짧은 틈은 받아들인다.
            || self.check_sizes(slides),
            rename_once,
        );
        match outcome {
            RenameOutcome::Moved => FolderMove::Moved,
            RenameOutcome::TargetExists => FolderMove::TargetExists,
            RenameOutcome::Rejected(mismatch) => FolderMove::Mismatch(mismatch),
            RenameOutcome::CheckFailed(error) => FolderMove::Failed(error),
            RenameOutcome::SharingExhausted(error) => {
                FolderMove::Failed(publish_sharing_error(&self.path, target.path(), &error))
            }
            RenameOutcome::Failed(error) => {
                FolderMove::Failed(publish_error(&self.path, target.path(), &error))
            }
        }
    }

    /// `.hentaipaw-staging`이 비었으면 지운다. 비어 있지 않거나 지우지 못하면 그대로 둔다.
    ///
    /// 부모 폴더를 지우기 직전에 연결 폴더가 아닌지 확인한다. 연결 폴더이면
    /// 링크 자체를 지우지 않고 `path`를 담은 `io_error`를 돌려준다.
    pub(crate) fn remove_parent_if_empty(&self) -> Result<CleanupOutcome, EngineError> {
        remove_staging_parent_dir_if_empty_attempt(&self.parent)
            .map_err(InspectionError::into_error)
    }

    /// [`Self::remove_parent_if_empty`] 한 번을 수행하고 경합 여부를 함께 돌려준다.
    pub(crate) fn remove_parent_if_empty_attempt(&self) -> Result<CleanupOutcome, InspectionError> {
        remove_staging_parent_dir_if_empty_attempt(&self.parent)
    }
}

/// download root의 `.hentaipaw-staging`이 비었으면 지운다.
///
/// 부모 폴더를 지우기 직전에 연결 폴더가 아닌지 확인한다. 연결 폴더이면
/// 링크 자체를 지우지 않고 `path`를 담은 `io_error`를 돌려준다.
pub(crate) fn remove_staging_parent_if_empty(
    download_root: &Path,
) -> Result<CleanupOutcome, EngineError> {
    remove_staging_parent_dir_if_empty(&staging_parent(download_root))
}

pub(crate) fn remove_staging_parent_dir_if_empty(
    parent: &Path,
) -> Result<CleanupOutcome, EngineError> {
    remove_staging_parent_dir_if_empty_attempt(parent).map_err(InspectionError::into_error)
}

fn remove_staging_parent_dir_if_empty_attempt(
    parent: &Path,
) -> Result<CleanupOutcome, InspectionError> {
    ensure_not_link_step(parent, "staging parent folder")?;
    remove_empty_dir(parent).map_err(InspectionError::new)
}

/// 최종 결과물의 부모 폴더를 만들고, 실패하면 `path`를 담은 `io_error`를 돌려준다.
fn ensure_output_parent(path: &Path) -> Result<(), EngineError> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    fs::create_dir_all(parent).map_err(|error| {
        io_error(format!(
            "Could not create the output parent folder {}: {error}",
            parent.display()
        ))
        .with_path(parent.to_string_lossy())
    })
}

fn publish_sharing_error(staging: &Path, target: &Path, error: &io::Error) -> EngineError {
    io_error(format!(
        "Could not publish the staging folder {} as {} after retrying Windows sharing violations for {} seconds: {error}",
        staging.display(),
        target.display(),
        SHARING_RETRY_BUDGET.as_secs()
    ))
    .with_path(target.to_string_lossy())
}

fn publish_error(staging: &Path, target: &Path, error: &io::Error) -> EngineError {
    io_error(format!(
        "Could not publish the staging folder {} as {}: {error}",
        staging.display(),
        target.display()
    ))
    .with_path(target.to_string_lossy())
}

/// 이름 바꾸기 시도마다 먼저 확인 함수를 부른 결과.
enum RenameOutcome<T> {
    Moved,
    TargetExists,
    /// 확인이 재시도를 멈추고 돌려준 값.
    Rejected(T),
    CheckFailed(EngineError),
    SharingExhausted(io::Error),
    Failed(io::Error),
}

/// 같은 볼륨 안에서 기존 대상을 덮어쓰지 않고 이름을 바꾼다. 공유 위반은
/// [`SHARING_RETRY_BUDGET`]까지 다시 시도한다. 교체의 백업 이동과 되돌리기가
/// 쓰며, 대상이 그 사이 생겼으면 [`MoveNoReplace::TargetExists`]다.
pub(crate) enum MoveNoReplace {
    Moved,
    TargetExists,
}

pub(crate) fn move_no_replace(source: &Path, target: &Path) -> Result<MoveNoReplace, EngineError> {
    match rename_with_retry::<std::convert::Infallible>(
        source,
        target,
        false,
        || Ok(None),
        rename_once,
    ) {
        RenameOutcome::Moved => Ok(MoveNoReplace::Moved),
        RenameOutcome::TargetExists => Ok(MoveNoReplace::TargetExists),
        RenameOutcome::Rejected(never) => match never {},
        RenameOutcome::CheckFailed(error) => Err(error),
        RenameOutcome::SharingExhausted(error) => Err(io_error(format!(
            "Could not move {} to {} after retrying Windows sharing violations for {} seconds: {error}",
            source.display(),
            target.display(),
            SHARING_RETRY_BUDGET.as_secs()
        ))
        .with_path(target.to_string_lossy())),
        RenameOutcome::Failed(error) => Err(io_error(format!(
            "Could not move {} to {}: {error}",
            source.display(),
            target.display()
        ))
        .with_path(target.to_string_lossy())),
    }
}

/// 이름 바꾸기를 시도하고 공유 위반이면 짧은 간격으로 다시 시도한다.
///
/// 시도마다 `check`를 먼저 부르고, 실패하거나 거부하면 이름을 바꾸지 않고
/// 끝낸다. `rename`은 제품 코드에서는 [`rename_once`]이고, 단위 시험에서는
/// 가짜 동작을 넣는다.
fn rename_with_retry<T>(
    source: &Path,
    target: &Path,
    replace: bool,
    mut check: impl FnMut() -> Result<Option<T>, EngineError>,
    mut rename: impl FnMut(&Path, &Path, bool) -> io::Result<()>,
) -> RenameOutcome<T> {
    let deadline = Instant::now() + SHARING_RETRY_BUDGET;
    let mut delay = SHARING_RETRY_INITIAL;
    loop {
        match check() {
            Ok(None) => {}
            Ok(Some(rejected)) => return RenameOutcome::Rejected(rejected),
            Err(error) => return RenameOutcome::CheckFailed(error),
        }
        match rename(source, target, replace) {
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::*;

    #[cfg(windows)]
    fn open_delete_pending_folder(path: &Path) -> File {
        use std::os::windows::ffi::OsStrExt;
        use std::os::windows::io::FromRawHandle;

        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, FileDispositionInfo, SetFileInformationByHandle, DELETE,
            FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, OPEN_EXISTING,
        };

        let wide: Vec<u16> = path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: 경로 버퍼는 NUL로 끝나는 UTF-16이고 호출 동안 살아 있다.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                DELETE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS,
                std::ptr::null_mut(),
            )
        };
        assert!(
            handle != INVALID_HANDLE_VALUE,
            "open {} for delete: {}",
            path.display(),
            io::Error::last_os_error()
        );
        let info = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: 핸들은 이 폴더를 열고 있고, 구조체는 호출 동안 살아 있다.
        let result = unsafe {
            SetFileInformationByHandle(
                handle,
                FileDispositionInfo,
                &info as *const FILE_DISPOSITION_INFO as *const _,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if result == 0 {
            let error = io::Error::last_os_error();
            // SAFETY: 열린 핸들을 오류 경로에서 닫는다.
            drop(unsafe { File::from_raw_handle(handle as _) });
            panic!("mark {} for deletion: {error}", path.display());
        }
        // SAFETY: CreateFileW가 돌려준 유효한 핸들의 소유권을 File로 넘긴다.
        unsafe { File::from_raw_handle(handle as _) }
    }

    #[cfg(windows)]
    #[test]
    fn staging_folder_creation_waits_for_a_pending_parent_deletion() {
        let root = tempfile::tempdir().expect("create temporary download root");
        let parent = staging_parent(root.path());
        fs::create_dir_all(&parent).expect("create staging parent");
        let staged = allocate_staging_folder(root.path(), "job-race");
        let folder = staged.path().to_path_buf();
        let pending = open_delete_pending_folder(&parent);
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            started_tx.send(()).expect("알림");
            let _ = done_tx.send(staged.create());
        });
        started_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("생성 시도가 시작돼야 한다");
        // 재시도가 실제로 시작된 것은 밖에서 볼 수 없어, 삭제 대기 중에는 성공할 수
        // 없는 짧은 시간 동안 먼저 끝난 결과가 있는지 본다.
        let early = done_rx.recv_timeout(Duration::from_millis(200)).ok();
        drop(pending);
        let result = match early {
            Some(result) => result,
            None => done_rx
                .recv_timeout(Duration::from_secs(5))
                .expect("삭제가 끝나면 생성 시도가 끝나야 한다"),
        };
        worker.join().expect("생성 스레드");
        result.expect("삭제 대기 중인 부모 폴더에서도 삭제가 끝나면 staging 폴더를 만들어야 한다");
        assert!(folder.is_dir());
    }

    #[cfg(windows)]
    #[test]
    fn staging_folder_creation_rechecks_a_parent_replaced_by_a_junction_while_waiting() {
        const MAX_ATTEMPTS: usize = 20;
        for _ in 0..MAX_ATTEMPTS {
            let root = tempfile::tempdir().expect("create temporary download root");
            let parent = staging_parent(root.path());
            fs::create_dir_all(&parent).expect("create staging parent");
            let target = root.path().join("junction-target");
            fs::create_dir_all(&target).expect("create junction target");
            fs::write(target.join("keep.txt"), b"keep me").expect("write sentinel");
            let prepared = root.path().join("prepared-junction");
            create_junction(&prepared, &target);
            let staged = allocate_staging_folder(root.path(), "job-race");
            let folder = staged.path().to_path_buf();
            let pending = open_delete_pending_folder(&parent);
            let (started_tx, started_rx) = std::sync::mpsc::channel();
            let (done_tx, done_rx) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                started_tx.send(()).expect("알림");
                let _ = done_tx.send(staged.create());
            });
            started_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("생성 시도가 시작돼야 한다");
            // 재시도가 시작된 것은 밖에서 볼 수 없어, 첫 대기 동안 부모를 연결
            // 폴더로 바꿀 시간을 준다.
            let early = done_rx.recv_timeout(Duration::from_millis(45)).ok();
            drop(pending);
            if fs::rename(&prepared, &parent).is_err() {
                // 재시도가 먼저 부모를 만든 회차는 목표 동작에 닿지 못했다.
                let _ = done_rx.recv_timeout(Duration::from_secs(5));
                worker.join().expect("생성 스레드");
                continue;
            }
            let result = match early {
                Some(result) => result,
                None => done_rx
                    .recv_timeout(Duration::from_secs(5))
                    .expect("연결 폴더로 바뀐 부모에서는 생성 시도가 끝나야 한다"),
            };
            worker.join().expect("생성 스레드");
            let error =
                result.expect_err("기다리는 동안 연결 폴더로 바뀐 부모 아래에 만들면 안 된다");
            let junction_is_link = fs::symlink_metadata(&parent)
                .expect("inspect junction")
                .file_type()
                .is_symlink();
            let target_files = fs::read_dir(&target)
                .expect("read junction target")
                .map(|entry| entry.expect("entry").file_name())
                .collect::<Vec<_>>();
            let folder_exists = folder.exists();
            fs::remove_dir(&parent).expect("remove junction before cleanup");
            assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
            assert_eq!(
                error.path.as_deref(),
                Some(parent.to_string_lossy().as_ref()),
                "{error:?}"
            );
            assert!(
                error.message.contains("symbolic link or junction"),
                "{}",
                error.message
            );
            assert!(junction_is_link, "연결 폴더 자체는 지우지 않는다");
            assert_eq!(target_files, vec![std::ffi::OsString::from("keep.txt")]);
            assert_eq!(
                fs::read(target.join("keep.txt")).expect("read sentinel"),
                b"keep me"
            );
            assert!(
                !folder_exists,
                "연결 폴더 대상 안에 staging 폴더를 만들면 안 된다"
            );
            return;
        }
        panic!("{MAX_ATTEMPTS}회 모두 재시도가 먼저 부모를 만들어 연결 폴더를 놓지 못했다");
    }

    #[cfg(windows)]
    #[test]
    fn staging_folder_creation_fails_within_the_retry_limit_for_a_persistent_pending_parent_deletion(
    ) {
        let root = tempfile::tempdir().expect("create temporary download root");
        let parent = staging_parent(root.path());
        fs::create_dir_all(&parent).expect("create staging parent");
        let staged = allocate_staging_folder(root.path(), "job-race");
        let expected_path = staged.path().to_string_lossy().into_owned();
        let pending = open_delete_pending_folder(&parent);
        let started = Instant::now();
        let error = staged
            .create()
            .expect_err("삭제 대기가 계속되면 한도 뒤 오류로 끝나야 한다");
        let elapsed = started.elapsed();
        drop(pending);
        assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
        assert_eq!(error.path.as_deref(), Some(expected_path.as_str()));
        assert!(
            error.message.contains("Could not inspect")
                || error.message.contains("Could not create"),
            "{}",
            error.message
        );
        assert!(elapsed < Duration::from_secs(10), "elapsed: {elapsed:?}");
        assert!(!Path::new(&expected_path).exists());
    }

    /// 재시도는 시도마다 확인 함수를 먼저 부르고, 확인이 거부하면 이름을 바꾸지 않는다.
    #[cfg(windows)]
    #[test]
    fn rename_retry_rechecks_before_each_attempt_and_obeys_the_check() {
        use std::cell::Cell;

        let checks = Cell::new(0usize);
        let renames = Cell::new(0usize);
        let outcome = rename_with_retry::<()>(
            Path::new("source"),
            Path::new("target"),
            false,
            || {
                checks.set(checks.get() + 1);
                if checks.get() == 1 {
                    Ok(None)
                } else {
                    Err(EngineError::new(ErrorCode::IoError, "retry check failed"))
                }
            },
            |_, _, _| {
                renames.set(renames.get() + 1);
                Err(io::Error::from_raw_os_error(32))
            },
        );
        assert_eq!(
            checks.get(),
            2,
            "두 번째 시도 전에 확인 함수를 다시 불러야 한다"
        );
        assert_eq!(
            renames.get(),
            1,
            "확인이 실패하면 이름 바꾸기를 부르면 안 된다"
        );
        match outcome {
            RenameOutcome::CheckFailed(error) => {
                assert_eq!(error.code, ErrorCode::IoError);
                assert_eq!(error.message, "retry check failed");
            }
            _ => panic!("확인 실패가 결과로 전달되어야 한다"),
        }

        // 확인이 성공하면 공유 위반 뒤 두 번째 이름 바꾸기가 실제로 불린다.
        let checks = Cell::new(0usize);
        let renames = Cell::new(0usize);
        let outcome = rename_with_retry::<()>(
            Path::new("source"),
            Path::new("target"),
            false,
            || {
                checks.set(checks.get() + 1);
                Ok(None)
            },
            |_, _, _| {
                renames.set(renames.get() + 1);
                if renames.get() == 1 {
                    Err(io::Error::from_raw_os_error(32))
                } else {
                    Ok(())
                }
            },
        );
        assert_eq!(checks.get(), 2);
        assert_eq!(renames.get(), 2);
        assert!(matches!(outcome, RenameOutcome::Moved));
    }

    /// 부모 폴더를 반복해서 지우는 동안에도 staging 폴더 생성이 성공해야 한다.
    #[test]
    fn staging_folder_creation_survives_a_parent_removed_in_a_loop() {
        let root = tempfile::tempdir().expect("create temporary download root");
        let parent = staging_parent(root.path());
        let staged = allocate_staging_folder(root.path(), "job-race");
        let folder = staged.path().to_path_buf();
        fs::create_dir_all(&parent).expect("create staging parent");

        let removals = Arc::new(AtomicUsize::new(0));
        let remover = {
            let parent = parent.clone();
            let removals = Arc::clone(&removals);
            std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_millis(300);
                while Instant::now() < deadline {
                    if fs::remove_dir(&parent).is_ok() {
                        removals.fetch_add(1, Ordering::Relaxed);
                    }
                }
            })
        };
        let wait_deadline = Instant::now() + Duration::from_secs(5);
        while removals.load(Ordering::Relaxed) == 0 {
            assert!(
                Instant::now() < wait_deadline,
                "remover thread did not remove the staging parent in time"
            );
            std::thread::yield_now();
        }

        let result = staged.create();
        remover.join().expect("remover thread");

        result.expect("부모 폴더를 지우는 경합 중에도 staging 폴더를 만들어야 한다");
        assert!(folder.is_dir());
    }

    /// 만들 수 없는 경로는 정해진 재시도 한도 안에 `io_error`로 끝나야 한다.
    #[test]
    fn staging_folder_creation_fails_within_the_retry_limit_for_an_uncreatable_path() {
        let root = tempfile::tempdir().expect("create temporary download root");
        let blocker = staging_parent(root.path());
        fs::write(&blocker, b"a file, not a folder").expect("write blocker file");
        let blocked =
            recover_staging_folder(root.path(), "job-blocked", &blocker.join("job-blocked-1"))
                .expect("owned staging path");
        let started = Instant::now();
        let error = blocked.create().expect_err("파일 아래 경로는 만들 수 없다");
        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(
            error.path.as_deref(),
            Some(blocked.path().to_string_lossy().as_ref())
        );
        assert!(
            started.elapsed() < Duration::from_secs(15),
            "만들 수 없는 경로는 재시도 한도 안에 실패해야 한다: {:?}",
            started.elapsed()
        );

        #[cfg(windows)]
        {
            // 없는 드라이브의 경로는 `NotFound`가 계속 나므로 재시도가 끝나는지 본다.
            let Some(letter) =
                ('G'..='Z').find(|letter| fs::metadata(format!("{letter}:\\")).is_err())
            else {
                return;
            };
            let drive_root = PathBuf::from(format!("{letter}:\\"));
            let recorded = drive_root.join(".hentaipaw-staging").join("job-1-missing");
            let missing = recover_staging_folder(&drive_root, "job-1", &recorded)
                .expect("owned staging path");
            let expected_path = missing.path().to_string_lossy().into_owned();
            let (sender, receiver) = std::sync::mpsc::channel();
            let started = Instant::now();
            std::thread::spawn(move || {
                let _ = sender.send(missing.create());
            });
            let error = receiver
                .recv_timeout(Duration::from_secs(15))
                .expect("재시도는 정해진 한도 안에 멈춰야 한다")
                .expect_err("없는 드라이브에는 staging 폴더를 만들 수 없다");
            let elapsed = started.elapsed();
            assert_eq!(error.code, ErrorCode::IoError);
            assert_eq!(error.path.as_deref(), Some(expected_path.as_str()));
            assert!(
                elapsed < Duration::from_secs(15),
                "재시도는 정해진 한도 안에 멈춰야 한다: {elapsed:?}"
            );
            assert!(!PathBuf::from(&expected_path).exists());
        }
    }

    /// `NotFound`가 아닌 읽기 오류는 불일치가 아니라 `path`와 `slideIndex`를
    /// 담은 `io_error`로 전파해야 한다.
    #[test]
    fn staged_size_recheck_propagates_read_errors_other_than_not_found() {
        let root = tempfile::tempdir().expect("create temporary root");
        let staging = owned_staging(root.path(), "job-1", "job-1-unit");
        fs::create_dir_all(staging.path()).expect("create staging folder");
        let filename = format!("{}.webp", "a".repeat(300));
        let path = staging.path().join(&filename);
        let slides = vec![SlideRecord {
            index: 2,
            url: Url::parse("https://cdn.example/2.webp").expect("parse Slide URL"),
            filename,
            byte_count: Some(3),
            crc32: Some(0x1234_5678),
        }];

        let error = staging
            .check_sizes(&slides)
            .expect_err("NotFound가 아닌 읽기 오류는 불일치가 아니라 오류여야 한다");

        assert_eq!(error.code, ErrorCode::IoError);
        assert_eq!(error.slide_index, Some(2));
        assert_eq!(error.path.as_deref(), Some(path.to_string_lossy().as_ref()));
    }

    /// 크기 재확인의 불일치 `detail`은 모두 영어여야 한다.
    #[test]
    fn staged_size_recheck_details_are_english() {
        let root = tempfile::tempdir().expect("create temporary root");
        let staging = owned_staging(root.path(), "job-1", "job-1-unit");
        fs::create_dir_all(staging.path()).expect("create staging folder");

        let slide = |index: u32, filename: &str, byte_count, crc32| SlideRecord {
            index,
            url: Url::parse(&format!("https://cdn.example/{index}.webp")).expect("parse URL"),
            filename: filename.to_string(),
            byte_count,
            crc32,
        };
        let is_english = |detail: &str| {
            !detail
                .chars()
                .any(|character| ('가'..='힣').contains(&character))
        };

        let no_record = staging
            .check_sizes(&[slide(1, "001.webp", None, None)])
            .expect("mismatch result")
            .expect("missing verification record is a mismatch");
        assert!(is_english(&no_record.detail), "{}", no_record.detail);

        let missing = staging
            .check_sizes(&[slide(2, "002.webp", Some(3), Some(0x1234_5678))])
            .expect("mismatch result")
            .expect("missing file is a mismatch");
        // OS 오류 원문은 Windows 표시 언어를 따라가므로, 엔진이 쓴 앞부분만 본다.
        assert!(
            missing.detail.starts_with("could not read the file:"),
            "{}",
            missing.detail
        );

        fs::write(staging.path().join("003.webp"), b"abc").expect("write short Slide");
        let wrong_size = staging
            .check_sizes(&[slide(3, "003.webp", Some(10), Some(0x1234_5678))])
            .expect("mismatch result")
            .expect("wrong size is a mismatch");
        assert!(is_english(&wrong_size.detail), "{}", wrong_size.detail);

        fs::create_dir(staging.path().join("004.webp")).expect("create folder at Slide path");
        let not_a_file = staging
            .check_sizes(&[slide(4, "004.webp", Some(3), Some(0x1234_5678))])
            .expect("mismatch result")
            .expect("a folder at the Slide path is a mismatch");
        assert!(is_english(&not_a_file.detail), "{}", not_a_file.detail);
    }

    fn owned_staging(root: &Path, job_id: &str, name: &str) -> OwnedStagingFolder {
        recover_staging_folder(root, job_id, &staging_parent(root).join(name))
            .expect("owned staging path")
    }

    #[cfg(windows)]
    fn create_junction(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .expect("run mklink /J");
        assert!(
            status.success(),
            "mklink /J {} -> {} failed",
            link.display(),
            target.display()
        );
        assert!(
            fs::symlink_metadata(link)
                .expect("inspect junction")
                .file_type()
                .is_symlink(),
            "{} must be reported as a link",
            link.display()
        );
    }

    #[cfg(not(windows))]
    fn create_junction(link: &Path, target: &Path) {
        std::os::unix::fs::symlink(target, link).expect("create directory symlink");
    }

    #[test]
    fn write_slide_replaces_a_hard_linked_part_without_modifying_its_other_name() {
        let root = tempfile::tempdir().expect("create temporary root");
        let staging = allocate_staging_folder(root.path(), "job-1");
        staging.create().expect("create staging folder");
        let victim = root.path().join("victim.bin");
        fs::write(&victim, b"unrelated file through a hard link").expect("write victim");
        fs::hard_link(&victim, staging.path().join("001.webp.part")).expect("hard link");

        let written = staging
            .write_slide(1, "001.webp", b"fresh slide bytes")
            .expect("write Slide");

        assert_eq!(written.byte_count, b"fresh slide bytes".len() as u64);
        assert_eq!(
            fs::read(&victim).expect("read victim"),
            b"unrelated file through a hard link"
        );
        assert_eq!(
            fs::read(staging.path().join("001.webp")).expect("read Slide"),
            b"fresh slide bytes"
        );
        assert!(!staging.path().join("001.webp.part").exists());
    }

    #[test]
    fn publish_refuses_a_staging_folder_that_is_a_junction() {
        let root = tempfile::tempdir().expect("create temporary root");
        let parent = staging_parent(root.path());
        fs::create_dir_all(&parent).expect("create staging parent");
        let target_dir = root.path().join("junction-target");
        fs::create_dir_all(&target_dir).expect("create junction target");
        fs::write(target_dir.join("keep.txt"), b"keep me").expect("write sentinel");
        let recorded = parent.join("job-1-junction");
        create_junction(&recorded, &target_dir);
        let staging = owned_staging(root.path(), "job-1", "job-1-junction");
        let example = naming::preview_example_article();
        let final_folder = OwnedFinalFolder {
            path: naming::resolve_output_folder(root.path(), "{id}", &example)
                .expect("final candidate"),
        };

        let outcome = staging.publish(&final_folder, &[]);

        match outcome {
            FolderMove::Failed(error) => {
                assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
                assert_eq!(
                    error.path.as_deref(),
                    Some(recorded.to_string_lossy().as_ref())
                );
            }
            _ => panic!("junction staging folder must not be published"),
        }
        assert!(fs::symlink_metadata(&recorded)
            .expect("inspect junction")
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read(target_dir.join("keep.txt")).expect("read sentinel"),
            b"keep me"
        );
        assert!(!final_folder.path().exists());
        fs::remove_dir(&recorded).expect("remove junction");
    }

    #[test]
    fn archive_operations_refuse_a_staging_folder_that_is_a_junction() {
        let root = tempfile::tempdir().expect("create temporary root");
        let parent = staging_parent(root.path());
        fs::create_dir_all(&parent).expect("create staging parent");
        let target_dir = root.path().join("junction-target");
        fs::create_dir_all(&target_dir).expect("create junction target");
        fs::write(target_dir.join("keep.txt"), b"keep me").expect("write sentinel");
        let recorded = parent.join("job-1-junction");
        create_junction(&recorded, &target_dir);
        let staging = owned_staging(root.path(), "job-1", "job-1-junction");
        let final_folder = OwnedFinalFolder {
            path: root.path().join("final-archive"),
        };

        match staging.build_archive(&[], &[], &|| false) {
            Err(ArchiveError::Io(error)) => {
                assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
                assert_eq!(
                    error.path.as_deref(),
                    Some(recorded.to_string_lossy().as_ref())
                );
            }
            other => {
                panic!("junction staging folder must not be used to build an archive: {other:?}")
            }
        }
        match staging.publish_archive(&final_folder, OutputMode::FolderAndCbz) {
            ArchiveMove::Failed(error) => {
                assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
                assert_eq!(
                    error.path.as_deref(),
                    Some(recorded.to_string_lossy().as_ref())
                );
            }
            _ => panic!("junction staging folder must not publish an archive"),
        }
        assert_eq!(
            fs::read(target_dir.join("keep.txt")).expect("read sentinel"),
            b"keep me"
        );
        assert!(!target_dir.join(archive::PART_FILE_NAME).exists());
        assert!(!naming::archive_path(final_folder.path()).exists());
        fs::remove_dir(&recorded).expect("remove junction");
    }

    #[test]
    fn remove_parent_if_empty_refuses_a_junction_parent() {
        let root = tempfile::tempdir().expect("create temporary root");
        let target_dir = root.path().join("junction-target");
        fs::create_dir_all(&target_dir).expect("create junction target");
        fs::write(target_dir.join("keep.txt"), b"keep me").expect("write sentinel");
        let parent = staging_parent(root.path());
        create_junction(&parent, &target_dir);
        let staging = owned_staging(root.path(), "job-1", "job-1-junction");

        let error = staging
            .remove_parent_if_empty()
            .expect_err("junction 부모는 지우면 안 된다");

        assert_eq!(error.code, ErrorCode::IoError, "{error:?}");
        assert_eq!(
            error.path.as_deref(),
            Some(parent.to_string_lossy().as_ref())
        );
        assert!(fs::symlink_metadata(&parent)
            .expect("inspect junction")
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read(target_dir.join("keep.txt")).expect("read sentinel"),
            b"keep me"
        );
        fs::remove_dir(&parent).expect("remove junction");
    }

    #[test]
    fn safe_cleanup_removes_only_app_created_files_and_empty_folders() {
        let root = tempfile::tempdir().expect("create temporary root");
        let folder = root.path().join("backup");
        fs::create_dir_all(&folder).expect("create backup folder");
        fs::write(folder.join("001.webp"), b"slide").expect("write Slide");
        fs::write(folder.join("002.webp.part"), b"part").expect("write Slide part");
        fs::write(folder.join("000.tmp"), b"zero slide").expect("write zero-numbered file");
        fs::write(folder.join(sidecar::COMIC_INFO_XML), b"xml").expect("write sidecar");
        fs::write(folder.join(archive::PART_FILE_NAME), b"archive part")
            .expect("write archive part");
        fs::write(folder.join("keep.txt"), b"user file").expect("write user file");
        fs::create_dir(folder.join("user-folder")).expect("create user subfolder");

        let outcome = remove_app_created_folder(&folder, true, "replacement folder backup")
            .expect("inspect the folder with user content");
        assert_eq!(
            outcome,
            CleanupOutcome::Retry,
            "a folder with user content must not be removed"
        );
        assert!(folder.is_dir(), "the non-empty folder stays");
        assert_eq!(
            fs::read(folder.join("keep.txt")).expect("read user file"),
            b"user file"
        );
        assert!(folder.join("user-folder").is_dir());
        assert!(!folder.join("001.webp").exists());
        assert!(!folder.join("002.webp.part").exists());
        assert_eq!(
            fs::read(folder.join("000.tmp")).expect("zero-numbered file must stay"),
            b"zero slide",
            "Slide 번호는 1부터이므로 0번 이름은 앱 파일로 지우지 않는다"
        );
        assert!(!folder.join(sidecar::COMIC_INFO_XML).exists());
        assert!(!folder.join(archive::PART_FILE_NAME).exists());

        // 최종 폴더 백업에는 `.part` 파일을 만들지 않으므로 그 이름도 남긴다.
        fs::write(folder.join("001.webp.part"), b"user part").expect("write user part");
        assert_eq!(
            remove_app_created_folder(&folder, false, "replacement folder backup")
                .expect("inspect the folder with user content"),
            CleanupOutcome::Retry,
            "user content still keeps the folder"
        );
        assert!(
            folder.join("001.webp.part").is_file(),
            "backup cleanup must leave .part files that the app does not create in final folders"
        );

        fs::remove_file(folder.join("keep.txt")).expect("remove user file");
        fs::remove_file(folder.join("000.tmp")).expect("remove zero-numbered file");
        fs::remove_file(folder.join("001.webp.part")).expect("remove user part");
        fs::remove_dir(folder.join("user-folder")).expect("remove user subfolder");
        assert_eq!(
            remove_app_created_folder(&folder, false, "replacement folder backup")
                .expect("the empty app-created folder is removed"),
            CleanupOutcome::Done
        );
        assert!(!folder.exists());
        assert_eq!(
            remove_app_created_folder(&folder, false, "replacement folder backup")
                .expect("an already missing folder is already clean"),
            CleanupOutcome::Done
        );
    }

    #[cfg(windows)]
    #[test]
    fn staging_folder_creation_survives_parent_create_and_delete_race() {
        let root = tempfile::tempdir().expect("create temporary download root");
        let parent = staging_parent(root.path());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let remover = {
            let parent = parent.clone();
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = fs::remove_dir(&parent);
                }
            })
        };
        let creator = {
            let parent = parent.clone();
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let _ = fs::create_dir_all(&parent);
                }
            })
        };
        let timer = {
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(500));
                stop.store(true, Ordering::Relaxed);
            })
        };
        let mut attempts = 0usize;
        while !stop.load(Ordering::Relaxed) && attempts < 50_000 {
            let staged = allocate_staging_folder(root.path(), &format!("job-{attempts}"));
            if let Err(error) = staged.create() {
                panic!(
                    "부모 폴더를 만들고 지우는 경합에서도 staging 폴더를 만들어야 한다: {error}"
                );
            }
            let _ = fs::remove_dir(staged.path());
            attempts += 1;
        }
        timer.join().expect("timer");
        remover.join().expect("remover");
        creator.join().expect("creator");
        let after = allocate_staging_folder(root.path(), "job-after");
        after
            .create()
            .expect("경합이 끝난 뒤에도 staging 폴더를 만들어야 한다");
        assert!(after.path().is_dir());
    }
}
