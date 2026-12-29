//! 휴지통으로 보내기 직전의 안전 하드 링크 기록과 다음 시작의 복구.
//!
//! 파일을 보내기 전에 앱 데이터 폴더의 [`TRASH_JOURNAL_FILE_NAME`]에 대상
//! 경로·파일 ID·단계를 적는다. 기록이 없으면 시작은 결과물 경로를 전혀 보지
//! 않는다. 기록이 있으면 그 경로 하나만 확인해 남은 안전 링크를 정리하거나
//! 되돌린다.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

use crate::error::{EngineError, ErrorCode};
use crate::naming;
use crate::staging::{move_no_replace, MoveNoReplace};

/// 앱 데이터 폴더에 두는 휴지통 이동 기록 파일 이름.
pub const TRASH_JOURNAL_FILE_NAME: &str = "trash-journal.json";
const TRASH_JOURNAL_VERSION: u32 = 1;
const TRASH_LINK_SUFFIX: &str = ".hentaipaw-trash-link";
const SHORT_TRASH_LINK_PREFIX: &str = ".hptl-";

/// 앱 데이터 폴더 아래의 휴지통 이동 기록 파일 경로.
pub fn trash_journal_path(data_root: &Path) -> PathBuf {
    data_root.join(TRASH_JOURNAL_FILE_NAME)
}

fn io_error(message: impl Into<String>, path: &Path) -> EngineError {
    EngineError::new(ErrorCode::IoError, message).with_path(path.to_string_lossy())
}

fn trash_unavailable(message: impl Into<String>, path: &Path) -> EngineError {
    EngineError::new(ErrorCode::TrashUnavailable, message).with_path(path.to_string_lossy())
}

/// 안전 링크가 가리키는 파일의 볼륨 일련 번호와 파일 ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    pub(crate) volume: u32,
    pub(crate) file_index: u64,
}

#[cfg(windows)]
fn file_info(
    path: &Path,
) -> Option<windows::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION> {
    use std::os::windows::io::AsRawHandle;

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::GetFileInformationByHandle;

    let file = fs::File::open(path).ok()?;
    let mut info = Default::default();
    // SAFETY: file은 열린 핸들이고 info는 이 함수가 채우는 출력 구조체다.
    unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.ok()?;
    Some(info)
}

/// 파일을 열어 볼륨 일련 번호와 파일 ID를 읽는다.
pub(crate) fn file_identity(path: &Path) -> Option<FileIdentity> {
    #[cfg(windows)]
    {
        let info = file_info(path)?;
        Some(FileIdentity {
            volume: info.dwVolumeSerialNumber,
            file_index: (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        })
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

fn same_file(left: &Path, right: &Path) -> bool {
    match (file_identity(left), file_identity(right)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

fn link_path_hash(path: &Path) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for unit in naming::path_key(path).encode_utf16() {
        hash ^= u64::from(unit);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// 대상 파일 옆에 만들 안전 하드 링크 경로. 경로 예산을 넘지 않는 이름만
/// 돌려주며, 읽기 쉬운 이름이 예산을 넘으면 결정적 해시 이름을 쓴다.
pub(crate) fn link_path_for(target: &Path) -> Option<PathBuf> {
    let parent = target.parent()?;
    let name = target.file_name()?.to_string_lossy();
    let readable = parent.join(format!("{name}{TRASH_LINK_SUFFIX}"));
    if naming::path_units(&readable) <= naming::MAX_ABSOLUTE_PATH_UTF16 {
        return Some(readable);
    }
    let short = parent.join(format!(
        "{SHORT_TRASH_LINK_PREFIX}{:016x}",
        link_path_hash(target)
    ));
    (naming::path_units(&short) <= naming::MAX_ABSOLUTE_PATH_UTF16).then_some(short)
}

/// 보내기 전에 안전 링크 이름을 확인한다. 폴더는 링크가 필요 없으므로
/// `None`이다. 링크 이름이 경로 예산을 넘거나 다른 파일이 이미 쓰면 보내지
/// 않고 오류다. 여기서는 링크를 만들지 않는다.
pub(crate) fn check_safety_link_path(
    target: &Path,
    metadata: &fs::Metadata,
) -> Result<Option<PathBuf>, EngineError> {
    if metadata.file_type().is_symlink() {
        return Err(trash_unavailable(
            format!(
                "{} is a link, so it was not sent to the Recycle Bin.",
                target.display()
            ),
            target,
        ));
    }
    if metadata.is_dir() {
        return Ok(None);
    }
    if !metadata.is_file() {
        return Err(trash_unavailable(
            format!(
                "{} is not a regular file or folder, so it was not sent to the Recycle Bin.",
                target.display()
            ),
            target,
        ));
    }
    let Some(link) = link_path_for(target) else {
        return Err(trash_unavailable(
            format!(
                "Could not choose a safety hard link name for {} within the path budget; it was not sent to the Recycle Bin.",
                target.display()
            ),
            target,
        ));
    };
    match fs::symlink_metadata(&link) {
        Ok(existing) => {
            if existing.is_file() && same_file(target, &link) {
                return Ok(Some(link));
            }
            Err(trash_unavailable(
                format!(
                    "The safety hard link path {} already belongs to another file; refusing to overwrite it.",
                    link.display()
                ),
                target,
            ))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some(link)),
        Err(error) => Err(trash_unavailable(
            format!(
                "Could not inspect the safety hard link path {}: {error}",
                link.display()
            ),
            target,
        )),
    }
}

/// 같은 폴더에 하드 링크를 만들거나, 이전 시도가 남긴 같은 파일의 링크를
/// 재사용한다. 링크를 만들 수 없으면 보내지 않고 오류를 돌려준다.
pub(crate) fn ensure_safety_link(target: &Path, link: &Path) -> Result<(), EngineError> {
    match fs::symlink_metadata(link) {
        Ok(existing) => {
            if existing.is_file() && same_file(target, link) {
                return Ok(());
            }
            return Err(trash_unavailable(
                format!(
                    "The safety hard link path {} already belongs to another file; refusing to overwrite it.",
                    link.display()
                ),
                target,
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(trash_unavailable(
                format!(
                    "Could not inspect the safety hard link path {}: {error}",
                    link.display()
                ),
                target,
            ));
        }
    }
    match fs::hard_link(target, link) {
        Ok(()) => Ok(()),
        Err(error) => {
            if fs::symlink_metadata(link)
                .ok()
                .is_some_and(|existing| existing.is_file() && same_file(target, link))
            {
                return Ok(());
            }
            Err(trash_unavailable(
                format!(
                    "Could not create a safety hard link at {} ({error}); the file was not sent to the Recycle Bin.",
                    link.display()
                ),
                target,
            ))
        }
    }
}

/// 안전 링크 이름 하나만 지운다. 이미 없으면 성공이다.
pub(crate) fn remove_link(link: &Path) -> io::Result<()> {
    match fs::remove_file(link) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// 영구 삭제된 파일을 안전 링크에서 원래 이름으로 되돌린다. 대상이 그 사이
/// 생겼으면 덮어쓰지 않고 오류다.
pub(crate) fn restore_link(link: &Path, target: &Path) -> Result<(), EngineError> {
    match move_no_replace(link, target) {
        Ok(MoveNoReplace::Moved) => Ok(()),
        Ok(MoveNoReplace::TargetExists) => Err(io_error(
            format!(
                "Could not restore {} because a file already exists there; the safety hard link remains at {} and was not overwritten.",
                target.display(),
                link.display()
            ),
            target,
        )),
        Err(error) => Err(error),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TrashJournalState {
    /// 링크를 만들기 전이거나 아직 휴지통 항목이 새로 생긴 것을 확인하지 못했다.
    Prepared,
    /// `PostDeleteItem`이 새 휴지통 항목을 확인했다. 다음 시작은 링크만 지운다.
    Recycled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrashJournalRecord {
    version: u32,
    state: TrashJournalState,
    path: PathBuf,
    volume: u32,
    file_index: u64,
}

/// 진행 중인 휴지통 이동 하나의 기록. `prepare`는 링크를 만들기 전에 기록을
/// 만들고, `mark_recycled`는 새 휴지통 항목을 확인한 순간 단계를 바꾼다.
pub(crate) struct TrashJournal {
    journal_path: PathBuf,
    record: TrashJournalRecord,
    marked_recycled: AtomicBool,
}

impl TrashJournal {
    pub(crate) fn write_prepared(
        data_root: &Path,
        target: &Path,
        identity: FileIdentity,
    ) -> io::Result<Self> {
        let journal_path = trash_journal_path(data_root);
        let record = TrashJournalRecord {
            version: TRASH_JOURNAL_VERSION,
            state: TrashJournalState::Prepared,
            path: target.to_path_buf(),
            volume: identity.volume,
            file_index: identity.file_index,
        };
        write_record(&journal_path, &record)?;
        Ok(Self {
            journal_path,
            record,
            marked_recycled: AtomicBool::new(false),
        })
    }

    pub(crate) fn mark_recycled(&self) -> io::Result<()> {
        if self.marked_recycled.load(Ordering::SeqCst) {
            return Ok(());
        }
        let mut record = self.record.clone();
        record.state = TrashJournalState::Recycled;
        write_record(&self.journal_path, &record)?;
        self.marked_recycled.store(true, Ordering::SeqCst);
        Ok(())
    }

    pub(crate) fn is_marked_recycled(&self) -> bool {
        self.marked_recycled.load(Ordering::SeqCst)
    }

    pub(crate) fn remove(&self) -> io::Result<()> {
        remove_journal_file(&self.journal_path)
    }
}

fn write_record(path: &Path, record: &TrashJournalRecord) -> io::Result<()> {
    let bytes = serde_json::to_vec(record)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut file = fs::File::create(path)?;
    file.write_all(&bytes)?;
    file.sync_all()
}

fn remove_journal_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn clear_journal(path: &Path) {
    if let Err(error) = remove_journal_file(path) {
        eprintln!(
            "HentaiPaw Downloader: could not remove the finished Recycle Bin journal {}: {error}",
            path.display()
        );
    }
}

/// 시작 시 남은 휴지통 기록이 있을 때만 그 경로 하나를 확인한다.
///
/// 기록이 깨졌거나 읽을 수 없으면 로그만 남기고 아무 결과물 경로도 보지
/// 않는다. 경로가 원격이거나 드라이브를 지금 볼 수 없으면 기록을 남긴다.
pub(crate) fn recover_trash_journal(data_root: &Path) {
    let journal_path = trash_journal_path(data_root);
    let bytes = match fs::read(&journal_path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return,
        Err(error) => {
            eprintln!(
                "HentaiPaw Downloader: could not read the Recycle Bin journal {}; ignoring it: {error}",
                journal_path.display()
            );
            return;
        }
    };
    let record: TrashJournalRecord = match serde_json::from_slice(&bytes) {
        Ok(record) => record,
        Err(error) => {
            eprintln!(
                "HentaiPaw Downloader: the Recycle Bin journal {} is corrupt; ignoring it: {error}",
                journal_path.display()
            );
            return;
        }
    };
    if record.version != TRASH_JOURNAL_VERSION {
        eprintln!(
            "HentaiPaw Downloader: the Recycle Bin journal {} has unsupported version {}; ignoring it.",
            journal_path.display(),
            record.version
        );
        return;
    }
    if !record.path.is_absolute() || record.path.file_name().is_none() {
        eprintln!(
            "HentaiPaw Downloader: the Recycle Bin journal {} has an invalid path; ignoring it.",
            journal_path.display()
        );
        return;
    }
    if let Err(detail) = recover_record(&record, &journal_path) {
        eprintln!(
            "HentaiPaw Downloader: Recycle Bin recovery from {} was deferred: {detail}",
            journal_path.display()
        );
    }
}

fn local_drive_root(path: &Path) -> Option<PathBuf> {
    let raw = path.as_os_str().to_string_lossy().replace('/', "\\");
    let candidate = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let bytes = candidate.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        return Some(PathBuf::from(format!(
            "{}:\\",
            (bytes[0] as char).to_ascii_uppercase()
        )));
    }
    None
}

/// 원격 경로나 루트를 지금 볼 수 없는 드라이브는 건드리지 않는다. 네트워크
/// 위치를 확인하면 오래 멈출 수 있으므로 시작에서는 시도하지 않는다.
fn path_is_available(path: &Path) -> bool {
    if crate::storage::is_network_path(path) {
        return false;
    }
    let Some(root) = local_drive_root(path) else {
        return false;
    };
    fs::symlink_metadata(root).is_ok_and(|metadata| metadata.is_dir())
}

enum Presence {
    Missing,
    Present(fs::Metadata),
    Unreadable(io::Error),
}

fn presence(path: &Path) -> Presence {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Presence::Present(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Presence::Missing,
        Err(error) => Presence::Unreadable(error),
    }
}

fn is_regular_file(metadata: &fs::Metadata) -> bool {
    !metadata.file_type().is_symlink() && metadata.is_file()
}

fn recover_record(record: &TrashJournalRecord, journal_path: &Path) -> Result<(), String> {
    let target = &record.path;
    if !path_is_available(target) {
        return Err(format!(
            "the recorded path {} is not currently available; keeping the journal for a later start",
            target.display()
        ));
    }
    let Some(link) = link_path_for(target) else {
        clear_journal(journal_path);
        return Ok(());
    };
    let expected = FileIdentity {
        volume: record.volume,
        file_index: record.file_index,
    };
    let link_presence = presence(&link);
    match record.state {
        TrashJournalState::Prepared => {
            let original = presence(target);
            recover_prepared(
                target,
                &link,
                expected,
                journal_path,
                original,
                link_presence,
            )
        }
        TrashJournalState::Recycled => {
            recover_recycled(&link, expected, journal_path, link_presence)
        }
    }
}

fn recover_prepared(
    target: &Path,
    link: &Path,
    expected: FileIdentity,
    journal_path: &Path,
    original: Presence,
    link_presence: Presence,
) -> Result<(), String> {
    match original {
        Presence::Unreadable(error) => Err(format!(
            "could not inspect the recorded path {}: {error}",
            target.display()
        )),
        Presence::Present(metadata) => {
            if !is_regular_file(&metadata) {
                eprintln!(
                    "HentaiPaw Downloader: the recorded path {} is no longer a regular file; leaving it untouched.",
                    target.display()
                );
                clear_journal(journal_path);
                return Ok(());
            }
            let original_identity = file_identity(target).ok_or_else(|| {
                format!(
                    "could not read the file identity of the recorded path {}",
                    target.display()
                )
            })?;
            if original_identity != expected {
                eprintln!(
                    "HentaiPaw Downloader: the recorded path {} now refers to a different file; leaving it and any safety link untouched.",
                    target.display()
                );
                clear_journal(journal_path);
                return Ok(());
            }
            match link_presence {
                Presence::Missing => {
                    clear_journal(journal_path);
                    Ok(())
                }
                Presence::Unreadable(error) => Err(format!(
                    "could not inspect the safety link {}: {error}",
                    link.display()
                )),
                Presence::Present(metadata) => {
                    if !is_regular_file(&metadata) {
                        eprintln!(
                            "HentaiPaw Downloader: the safety link path {} is no longer a regular file; leaving it untouched.",
                            link.display()
                        );
                        clear_journal(journal_path);
                        return Ok(());
                    }
                    let link_identity = file_identity(link).ok_or_else(|| {
                        format!(
                            "could not read the file identity of the safety link {}",
                            link.display()
                        )
                    })?;
                    if link_identity != expected {
                        eprintln!(
                            "HentaiPaw Downloader: the safety link path {} now refers to a different file; leaving it untouched.",
                            link.display()
                        );
                        clear_journal(journal_path);
                        return Ok(());
                    }
                    remove_link(link).map_err(|error| {
                        format!(
                            "could not remove the leftover safety link {}: {error}",
                            link.display()
                        )
                    })?;
                    clear_journal(journal_path);
                    Ok(())
                }
            }
        }
        Presence::Missing => match link_presence {
            Presence::Missing => {
                clear_journal(journal_path);
                Ok(())
            }
            Presence::Unreadable(error) => Err(format!(
                "could not inspect the safety link {}: {error}",
                link.display()
            )),
            Presence::Present(metadata) => {
                if !is_regular_file(&metadata) {
                    eprintln!(
                        "HentaiPaw Downloader: the safety link path {} is no longer a regular file; leaving it untouched.",
                        link.display()
                    );
                    clear_journal(journal_path);
                    return Ok(());
                }
                let link_identity = file_identity(link).ok_or_else(|| {
                    format!(
                        "could not read the file identity of the safety link {}",
                        link.display()
                    )
                })?;
                if link_identity != expected {
                    eprintln!(
                        "HentaiPaw Downloader: the safety link path {} now refers to a different file; refusing to restore it.",
                        link.display()
                    );
                    clear_journal(journal_path);
                    return Ok(());
                }
                restore_link(link, target).map_err(|error| {
                    format!(
                        "could not restore {} from its safety link {}: {}",
                        target.display(),
                        link.display(),
                        error.message
                    )
                })?;
                clear_journal(journal_path);
                eprintln!(
                    "HentaiPaw Downloader: restored {} from its Recycle Bin safety link.",
                    target.display()
                );
                Ok(())
            }
        },
    }
}

fn recover_recycled(
    link: &Path,
    expected: FileIdentity,
    journal_path: &Path,
    link_presence: Presence,
) -> Result<(), String> {
    match link_presence {
        Presence::Missing => {
            clear_journal(journal_path);
            Ok(())
        }
        Presence::Unreadable(error) => Err(format!(
            "could not inspect the safety link {}: {error}",
            link.display()
        )),
        Presence::Present(metadata) => {
            if !is_regular_file(&metadata) {
                eprintln!(
                    "HentaiPaw Downloader: the safety link path {} is no longer a regular file; leaving it untouched.",
                    link.display()
                );
                clear_journal(journal_path);
                return Ok(());
            }
            let link_identity = file_identity(link).ok_or_else(|| {
                format!(
                    "could not read the file identity of the safety link {}",
                    link.display()
                )
            })?;
            if link_identity != expected {
                eprintln!(
                    "HentaiPaw Downloader: the safety link path {} now refers to a different file; leaving it untouched.",
                    link.display()
                );
                clear_journal(journal_path);
                return Ok(());
            }
            remove_link(link).map_err(|error| {
                format!(
                    "could not remove the leftover safety link {} after a completed recycle: {error}",
                    link.display()
                )
            })?;
            clear_journal(journal_path);
            Ok(())
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn safety_link_names_respect_the_path_budget() {
        let short = Path::new(r"C:\downloads\book.cbz");
        let link = link_path_for(short).expect("short path has a safety link");
        assert_eq!(
            link.file_name().expect("link file name"),
            "book.cbz.hentaipaw-trash-link"
        );
        assert!(naming::path_units(&link) <= naming::MAX_ABSOLUTE_PATH_UTF16);

        let parent = PathBuf::from(format!(r"C:\{}", "a".repeat(210)));
        let target = parent.join("book.cbz");
        assert!(naming::path_units(&target) <= naming::MAX_ABSOLUTE_PATH_UTF16);
        let fallback = link_path_for(&target).expect("hash fallback still fits");
        assert!(
            fallback
                .file_name()
                .expect("fallback name")
                .to_string_lossy()
                .starts_with(SHORT_TRASH_LINK_PREFIX),
            "a readable suffix that exceeds the budget uses the deterministic short name"
        );
        assert!(naming::path_units(&fallback) <= naming::MAX_ABSOLUTE_PATH_UTF16);
        assert_eq!(
            fallback,
            link_path_for(&target).expect("same deterministic name")
        );

        let too_long_parent = PathBuf::from(format!(r"C:\{}", "a".repeat(230)));
        let too_long = too_long_parent.join("book.cbz");
        assert!(
            link_path_for(&too_long).is_none(),
            "no safety link name may exceed the path budget"
        );
    }

    #[test]
    fn an_existing_other_file_at_the_link_name_is_not_overwritten() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let target = dir.path().join("book.cbz");
        fs::write(&target, b"the target").expect("write target");
        let link = link_path_for(&target).expect("safety link path");
        fs::write(&link, b"someone else's file").expect("write colliding file");
        let metadata = fs::symlink_metadata(&target).expect("target metadata");

        let error = check_safety_link_path(&target, &metadata)
            .expect_err("an occupied link name must not be overwritten");
        assert_eq!(error.code, ErrorCode::TrashUnavailable, "{error:?}");
        assert_eq!(
            fs::read(&link).expect("read colliding file"),
            b"someone else's file"
        );
        assert_eq!(fs::read(&target).expect("read target"), b"the target");
    }

    #[test]
    fn an_existing_same_file_link_is_reused_and_folders_need_no_link() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let target = dir.path().join("book.cbz");
        fs::write(&target, b"the target").expect("write target");
        let link = link_path_for(&target).expect("safety link path");
        fs::hard_link(&target, &link).expect("create leftover same-file link");
        let metadata = fs::symlink_metadata(&target).expect("target metadata");
        assert_eq!(
            check_safety_link_path(&target, &metadata).expect("reuse the leftover link"),
            Some(link.clone())
        );
        ensure_safety_link(&target, &link).expect("reusing the same-file link succeeds");
        assert_eq!(
            file_info(&target).expect("target file info").nNumberOfLinks,
            2,
            "reusing must not create another link"
        );
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).expect("create folder");
        let folder_metadata = fs::symlink_metadata(&folder).expect("folder metadata");
        assert_eq!(
            check_safety_link_path(&folder, &folder_metadata).expect("folders need no link"),
            None
        );
    }

    #[test]
    fn restore_link_never_overwrites_a_file_that_reappeared() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let target = dir.path().join("book.cbz");
        fs::write(&target, b"original bytes").expect("write target");
        let link = link_path_for(&target).expect("safety link path");
        fs::hard_link(&target, &link).expect("create safety link");
        fs::remove_file(&target).expect("simulate the original disappearing");
        fs::write(&target, b"a different file appeared").expect("write the new file");

        let error = restore_link(&link, &target).expect_err("must not overwrite the new file");
        assert!(
            error.message.contains("already exists"),
            "unexpected restore error: {error:?}"
        );
        assert_eq!(
            fs::read(&target).expect("read the new file"),
            b"a different file appeared"
        );
        assert_eq!(
            fs::read(&link).expect("the safety link still holds the old file"),
            b"original bytes"
        );
    }

    #[test]
    fn journal_records_prepared_and_recycled_states_and_removes_itself() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let data_root = dir.path().join("data");
        fs::create_dir(&data_root).expect("create data root");
        let target = dir.path().join("book.cbz");
        fs::write(&target, b"archive bytes").expect("write target");
        let identity = file_identity(&target).expect("file identity");

        let journal = TrashJournal::write_prepared(&data_root, &target, identity)
            .expect("write prepared journal");
        let bytes = fs::read(trash_journal_path(&data_root)).expect("read journal");
        let record: TrashJournalRecord = serde_json::from_slice(&bytes).expect("parse journal");
        assert_eq!(record.version, TRASH_JOURNAL_VERSION);
        assert_eq!(record.state, TrashJournalState::Prepared);
        assert_eq!(record.path, target);
        assert_eq!(record.volume, identity.volume);
        assert_eq!(record.file_index, identity.file_index);
        assert!(!journal.is_marked_recycled());

        journal.mark_recycled().expect("mark recycled");
        assert!(journal.is_marked_recycled());
        let record: TrashJournalRecord = serde_json::from_slice(
            &fs::read(trash_journal_path(&data_root)).expect("read journal"),
        )
        .expect("parse recycled journal");
        assert_eq!(record.state, TrashJournalState::Recycled);
        assert_eq!(record.path, target);

        journal.remove().expect("remove journal");
        assert!(!trash_journal_path(&data_root).exists());
    }

    #[test]
    fn recovery_leaves_a_different_file_at_the_recorded_path_untouched() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let data_root = dir.path().join("data");
        fs::create_dir(&data_root).expect("create data root");
        let target = dir.path().join("book.cbz");
        fs::write(&target, b"recorded bytes").expect("write target");
        let identity = file_identity(&target).expect("file identity");
        let link = link_path_for(&target).expect("safety link path");
        fs::hard_link(&target, &link).expect("create safety link");
        let journal =
            TrashJournal::write_prepared(&data_root, &target, identity).expect("write journal");
        drop(journal);
        fs::remove_file(&target).expect("remove the original file");
        fs::write(&target, b"a different file").expect("write a different file");

        recover_trash_journal(&data_root);
        assert_eq!(
            fs::read(&target).expect("read the different file"),
            b"a different file",
            "recovery must not overwrite a file that replaced the recorded path"
        );
        assert_eq!(
            fs::read(&link).expect("read the safety link"),
            b"recorded bytes",
            "the old safety link is left alone when the recorded path changed"
        );
        assert!(
            !trash_journal_path(&data_root).exists(),
            "the journal is cleared once the mismatch is found"
        );
    }

    #[test]
    fn a_recycled_journal_does_not_remove_a_different_file_at_the_link_path() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let data_root = dir.path().join("data");
        fs::create_dir(&data_root).expect("create data root");
        let target = dir.path().join("book.cbz");
        fs::write(&target, b"recorded bytes").expect("write target");
        let identity = file_identity(&target).expect("file identity");
        let link = link_path_for(&target).expect("safety link path");
        let journal =
            TrashJournal::write_prepared(&data_root, &target, identity).expect("write journal");
        journal.mark_recycled().expect("mark recycled");
        drop(journal);
        fs::remove_file(&target).expect("simulate recycled content leaving its location");
        fs::write(&link, b"someone else's file").expect("put a different file at the link name");

        recover_trash_journal(&data_root);
        assert_eq!(
            fs::read(&link).expect("read the different file at the link name"),
            b"someone else's file",
            "a recycled journal may only remove the recorded safety link"
        );
        assert!(
            !target.exists(),
            "recovery must not restore a recycled file"
        );
        assert!(!trash_journal_path(&data_root).exists());
    }

    #[test]
    fn an_unavailable_remote_path_keeps_the_journal_without_touching_it() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let data_root = dir.path().join("data");
        fs::create_dir(&data_root).expect("create data root");
        let record = TrashJournalRecord {
            version: TRASH_JOURNAL_VERSION,
            state: TrashJournalState::Prepared,
            path: PathBuf::from(r"\\localhost\E$\unavailable\book.cbz"),
            volume: 1,
            file_index: 2,
        };
        write_record(&trash_journal_path(&data_root), &record).expect("write journal");
        let before = fs::read(trash_journal_path(&data_root)).expect("read before");
        recover_trash_journal(&data_root);
        assert_eq!(
            fs::read(trash_journal_path(&data_root)).expect("read after"),
            before,
            "a path that cannot be inspected now keeps its journal for a later start"
        );
    }

    #[test]
    fn a_prepared_journal_without_a_link_is_cleared_and_keeps_the_original() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let data_root = dir.path().join("data");
        fs::create_dir(&data_root).expect("create data root");
        let target = dir.path().join("book.cbz");
        fs::write(&target, b"original bytes").expect("write target");
        let identity = file_identity(&target).expect("file identity");
        let journal =
            TrashJournal::write_prepared(&data_root, &target, identity).expect("write journal");
        drop(journal);

        recover_trash_journal(&data_root);
        assert_eq!(
            fs::read(&target).expect("read target"),
            b"original bytes",
            "a journal written before the link was created leaves the original alone"
        );
        assert!(
            !link_path_for(&target).expect("link path").exists(),
            "no safety link exists for this crash point"
        );
        assert!(!trash_journal_path(&data_root).exists());
    }

    #[test]
    fn a_disconnected_local_drive_keeps_the_journal_without_touching_any_other_path() {
        let Some(missing_drive) = ('A'..='Z')
            .rev()
            .find(|drive| !Path::new(&format!("{drive}:\\")).exists())
        else {
            return;
        };
        let dir = tempfile::tempdir().expect("temporary directory");
        let data_root = dir.path().join("data");
        fs::create_dir(&data_root).expect("create data root");
        let record = TrashJournalRecord {
            version: TRASH_JOURNAL_VERSION,
            state: TrashJournalState::Prepared,
            path: PathBuf::from(format!("{missing_drive}:\\unavailable\\book.cbz")),
            volume: 1,
            file_index: 2,
        };
        write_record(&trash_journal_path(&data_root), &record).expect("write journal");
        let before = fs::read(trash_journal_path(&data_root)).expect("read before");

        recover_trash_journal(&data_root);
        assert_eq!(
            fs::read(trash_journal_path(&data_root)).expect("read after"),
            before,
            "a disconnected local drive keeps its journal for a later start"
        );
    }

    #[test]
    fn recovery_leaves_a_different_file_at_the_link_name_when_the_original_exists() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let data_root = dir.path().join("data");
        fs::create_dir(&data_root).expect("create data root");
        let target = dir.path().join("book.cbz");
        fs::write(&target, b"recorded bytes").expect("write target");
        let identity = file_identity(&target).expect("file identity");
        let link = link_path_for(&target).expect("safety link path");
        fs::hard_link(&target, &link).expect("create safety link");
        let journal =
            TrashJournal::write_prepared(&data_root, &target, identity).expect("write journal");
        drop(journal);
        fs::remove_file(&link).expect("remove the safety link");
        fs::write(&link, b"someone else's file").expect("put a different file at the link name");

        recover_trash_journal(&data_root);
        assert_eq!(fs::read(&target).expect("read target"), b"recorded bytes");
        assert_eq!(
            fs::read(&link).expect("read the different file at the link name"),
            b"someone else's file",
            "recovery must not remove a file whose identity is not the recorded one"
        );
        assert!(!trash_journal_path(&data_root).exists());
    }

    #[test]
    fn a_recycled_journal_retries_removing_a_blocked_link_without_restoring() {
        use std::os::windows::fs::OpenOptionsExt;

        let dir = tempfile::tempdir().expect("temporary directory");
        let data_root = dir.path().join("data");
        fs::create_dir(&data_root).expect("create data root");
        let target = dir.path().join("book.cbz");
        fs::write(&target, b"recycled bytes").expect("write target");
        let identity = file_identity(&target).expect("file identity");
        let link = link_path_for(&target).expect("safety link path");
        fs::hard_link(&target, &link).expect("create safety link");
        let journal =
            TrashJournal::write_prepared(&data_root, &target, identity).expect("write journal");
        journal.mark_recycled().expect("mark recycled");
        drop(journal);
        fs::remove_file(&target).expect("simulate the completed recycle bin move");
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&link)
            .expect("open the safety link without sharing delete");

        recover_trash_journal(&data_root);
        assert!(!target.exists(), "a recycled file is never restored");
        assert!(link.exists(), "the blocked safety link remains for a retry");
        assert!(
            trash_journal_path(&data_root).exists(),
            "the recycled journal stays for the next start"
        );

        drop(handle);
        recover_trash_journal(&data_root);
        assert!(
            !target.exists(),
            "retry still does not restore a recycled file"
        );
        assert!(
            !link.exists(),
            "the next start removes only the safety link"
        );
        assert!(!trash_journal_path(&data_root).exists());
    }
}
