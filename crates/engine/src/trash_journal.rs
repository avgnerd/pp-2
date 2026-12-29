//! 휴지통 이동 직전의 안전 하드 링크 기록과 다음 시작의 복구.
use crate::error::{EngineError, ErrorCode};
use crate::naming;
use crate::staging::{move_no_replace, MoveNoReplace};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
pub const TRASH_JOURNAL_FILE_NAME: &str = "trash-journal.json";
const TRASH_JOURNAL_VERSION: u32 = 1;
const TRASH_LINK_SUFFIX: &str = ".hentaipaw-trash-link";
const SHORT_TRASH_LINK_PREFIX: &str = ".hptl-";
pub fn trash_journal_path(data_root: &Path) -> PathBuf {
    data_root.join(TRASH_JOURNAL_FILE_NAME)
}
pub(crate) fn io_error(message: impl Into<String>, path: &Path) -> EngineError {
    EngineError::new(ErrorCode::IoError, message).with_path(path.to_string_lossy())
}
pub(crate) fn trash_unavailable(message: impl Into<String>, path: &Path) -> EngineError {
    EngineError::new(ErrorCode::TrashUnavailable, message).with_path(path.to_string_lossy())
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FileIdentity {
    pub(crate) volume: u32,
    pub(crate) file_index: u64,
}
pub(crate) fn file_identity(path: &Path) -> Option<FileIdentity> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let file = fs::File::open(path).ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file은 열린 핸들이고 info는 이 함수가 채우는 출력 구조체다.
        unsafe { GetFileInformationByHandle(HANDLE(file.as_raw_handle()), &mut info) }.ok()?;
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
pub(crate) fn link_path_for(target: &Path) -> Option<PathBuf> {
    let parent = target.parent()?;
    let name = target.file_name()?.to_string_lossy();
    let readable = parent.join(format!("{name}{TRASH_LINK_SUFFIX}"));
    if naming::path_units(&readable) <= naming::MAX_ABSOLUTE_PATH_UTF16 {
        return Some(readable);
    }
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for unit in naming::path_key(target).encode_utf16() {
        hash ^= u64::from(unit);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let short = parent.join(format!("{SHORT_TRASH_LINK_PREFIX}{hash:016x}"));
    (naming::path_units(&short) <= naming::MAX_ABSOLUTE_PATH_UTF16).then_some(short)
}
#[derive(Debug)]
pub(crate) struct SafetyLink {
    pub(crate) path: PathBuf,
    pub(crate) identity: FileIdentity,
    create: bool,
}
pub(crate) fn plan_safety_link(
    target: &Path,
    metadata: &fs::Metadata,
) -> Result<Option<SafetyLink>, EngineError> {
    let bad = |message: &str| trash_unavailable(message, target);
    if metadata.is_dir() {
        return Ok(None);
    }
    if !metadata.is_file() {
        return Err(bad("path is not a regular file or folder"));
    }
    let identity =
        file_identity(target).ok_or_else(|| io_error("could not read file identity", target))?;
    let path = link_path_for(target)
        .ok_or_else(|| bad("could not choose safety link path within budget"))?;
    let make = |create| SafetyLink {
        path: path.clone(),
        identity,
        create,
    };
    let existing = fs::symlink_metadata(&path);
    let same = existing
        .as_ref()
        .is_ok_and(|meta| is_regular_file(meta) && file_identity(&path) == Some(identity));
    match existing {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Some(make(true))),
        Err(error) => Err(bad(&format!("could not inspect safety link: {error}"))),
        Ok(_) if same => Ok(Some(make(false))),
        Ok(_) => Err(bad("safety link path belongs to another file")),
    }
}
pub(crate) fn ensure_safety_link(target: &Path, plan: &SafetyLink) -> Result<(), EngineError> {
    let bad = |message: &str| trash_unavailable(message, target);
    if plan.create {
        fs::hard_link(target, &plan.path)
            .map_err(|error| bad(&format!("could not create the safety link: {error}")))?;
    }
    let expected = Some(plan.identity);
    match (file_identity(target), file_identity(&plan.path)) {
        (a, b) if a == expected && b == expected => Ok(()),
        _ => Err(bad("the target or safety link changed before the move")),
    }
}
pub(crate) fn remove_link(link: &Path) -> io::Result<()> {
    match fs::remove_file(link) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}
pub(crate) fn restore_link(link: &Path, target: &Path) -> io::Result<()> {
    match move_no_replace(link, target) {
        Ok(MoveNoReplace::Moved) => Ok(()),
        Ok(MoveNoReplace::TargetExists) => Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "target already exists",
        )),
        Err(error) => Err(io::Error::other(error.message)),
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TrashJournalState {
    Prepared,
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
        remove_file_if_present(&self.journal_path)
    }
}
pub(crate) fn journal_write_error(data_root: &Path, error: &io::Error) -> EngineError {
    let path = trash_journal_path(data_root);
    EngineError::new(
        ErrorCode::StorageError,
        format!("could not write the trash journal: {error}"),
    )
    .with_path(path.to_string_lossy())
}
fn write_record(path: &Path, record: &TrashJournalRecord) -> io::Result<()> {
    let bytes = serde_json::to_vec(record)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let mut file = fs::File::create(path)?;
    file.write_all(&bytes)?;
    file.sync_all()
}
fn remove_file_if_present(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}
fn read_record(path: &Path) -> io::Result<Option<TrashJournalRecord>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let record: TrashJournalRecord = serde_json::from_slice(&bytes)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if record.version != TRASH_JOURNAL_VERSION
        || !record.path.is_absolute()
        || record.path.file_name().is_none()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid journal record",
        ));
    }
    Ok(Some(record))
}
pub(crate) fn recover_trash_journal(data_root: &Path) {
    let journal_path = trash_journal_path(data_root);
    let record = match read_record(&journal_path) {
        Ok(Some(record)) => record,
        Ok(None) => return,
        Err(error) => {
            eprintln!("HentaiPaw Downloader: ignoring Recycle Bin journal: {error}");
            return;
        }
    };
    if let Err(error) = recover_record(&record, &journal_path) {
        eprintln!("HentaiPaw Downloader: Recycle Bin recovery was deferred: {error}");
    }
}
fn path_is_available(path: &Path) -> bool {
    if crate::storage::is_network_path(path) {
        return false;
    }
    let raw = path.as_os_str().to_string_lossy().replace('/', "\\");
    let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let bytes = raw.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' || !bytes[0].is_ascii_alphabetic() {
        return false;
    }
    let root = format!("{}:\\", (bytes[0] as char).to_ascii_uppercase());
    fs::symlink_metadata(root).is_ok_and(|metadata| metadata.is_dir())
}
fn is_regular_file(metadata: &fs::Metadata) -> bool {
    !metadata.file_type().is_symlink() && metadata.is_file()
}
fn leave_record(journal_path: &Path, message: &str) -> io::Result<()> {
    eprintln!("HentaiPaw Downloader: {message}");
    remove_file_if_present(journal_path)
}
fn recover_record(record: &TrashJournalRecord, journal_path: &Path) -> io::Result<()> {
    let target = &record.path;
    if !path_is_available(target) {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "recorded path is not currently available",
        ));
    }
    let Some(link) = link_path_for(target) else {
        return remove_file_if_present(journal_path);
    };
    let expected = FileIdentity {
        volume: record.volume,
        file_index: record.file_index,
    };
    let link_metadata = match fs::symlink_metadata(&link) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return remove_file_if_present(journal_path);
        }
        Err(error) => return Err(error),
    };
    let link_matches = is_regular_file(&link_metadata)
        && match file_identity(&link) {
            Some(identity) => identity == expected,
            None => return Err(io::Error::other("could not read the safety link identity")),
        };
    if !link_matches {
        return leave_record(
            journal_path,
            "leaving a safety link that is not the recorded file",
        );
    }
    if record.state == TrashJournalState::Prepared {
        match fs::symlink_metadata(target) {
            Ok(metadata) if is_regular_file(&metadata) => match file_identity(target) {
                Some(identity) if identity == expected => {}
                Some(_) => {
                    return leave_record(
                        journal_path,
                        "leaving the safety link beside a different file",
                    )
                }
                None => {
                    return Err(io::Error::other(
                        "could not read the recorded path identity",
                    ))
                }
            },
            Ok(_) => {
                return leave_record(journal_path, "leaving the safety link beside a non-file")
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                restore_link(&link, target)?;
                return leave_record(journal_path, "restored the file from its safety link");
            }
            Err(error) => return Err(error),
        }
    }
    remove_link(&link)?;
    remove_file_if_present(journal_path)
}
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    struct Fx {
        _dir: tempfile::TempDir,
        data: PathBuf,
        target: PathBuf,
        id: FileIdentity,
        link: PathBuf,
    }
    impl Fx {
        fn new() -> Self {
            let dir = tempfile::tempdir().expect("tempdir");
            let data = dir.path().join("data");
            fs::create_dir(&data).unwrap();
            let target = dir.path().join("book.cbz");
            fs::write(&target, b"original bytes").unwrap();
            let id = file_identity(&target).unwrap();
            let link = link_path_for(&target).unwrap();
            Self {
                _dir: dir,
                data,
                target,
                id,
                link,
            }
        }
        fn journal(&self, state: TrashJournalState) {
            let record = TrashJournalRecord {
                version: TRASH_JOURNAL_VERSION,
                state,
                path: self.target.clone(),
                volume: self.id.volume,
                file_index: self.id.file_index,
            };
            write_record(&trash_journal_path(&self.data), &record).unwrap();
        }
        fn has_journal(&self) -> bool {
            trash_journal_path(&self.data).is_file()
        }
    }
    #[test]
    fn link_names_respect_budget_and_never_overwrite_other_files() {
        let fx = Fx::new();
        let meta = fs::symlink_metadata(&fx.target).unwrap();
        assert_eq!(
            fx.link.file_name().unwrap(),
            "book.cbz.hentaipaw-trash-link"
        );
        assert!(naming::path_units(&fx.link) <= naming::MAX_ABSOLUTE_PATH_UTF16);
        let long = PathBuf::from(format!(r"C:\{}", "a".repeat(210))).join("book.cbz");
        let fallback = link_path_for(&long).unwrap();
        assert!(fallback
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with(SHORT_TRASH_LINK_PREFIX));
        assert!(naming::path_units(&fallback) <= naming::MAX_ABSOLUTE_PATH_UTF16);
        let too_long = PathBuf::from(format!(r"C:\{}", "a".repeat(230))).join("book.cbz");
        assert!(link_path_for(&too_long).is_none());
        fs::write(&fx.link, b"someone else's file").unwrap();
        assert_eq!(
            plan_safety_link(&fx.target, &meta).unwrap_err().code,
            ErrorCode::TrashUnavailable
        );
        assert_eq!(fs::read(&fx.link).unwrap(), b"someone else's file");
        assert_eq!(fs::read(&fx.target).unwrap(), b"original bytes");
        fs::remove_file(&fx.link).unwrap();
        fs::hard_link(&fx.target, &fx.link).unwrap();
        let plan = plan_safety_link(&fx.target, &meta).unwrap().unwrap();
        assert_eq!(
            (plan.path.as_path(), plan.identity, plan.create),
            (fx.link.as_path(), fx.id, false)
        );
        ensure_safety_link(&fx.target, &plan).unwrap();
        let folder = fx._dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        assert!(
            plan_safety_link(&folder, &fs::symlink_metadata(&folder).unwrap())
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn restore_link_never_overwrites_a_file_that_reappeared() {
        let fx = Fx::new();
        fs::hard_link(&fx.target, &fx.link).unwrap();
        fs::remove_file(&fx.target).unwrap();
        fs::write(&fx.target, b"a different file appeared").unwrap();
        let error = restore_link(&fx.link, &fx.target).unwrap_err();
        assert!(error.to_string().contains("already exists"), "{error:?}");
        assert_eq!(fs::read(&fx.target).unwrap(), b"a different file appeared");
        assert_eq!(fs::read(&fx.link).unwrap(), b"original bytes");
    }
    #[test]
    fn journal_states_and_a_blocked_recycled_link_retry() {
        let fx = Fx::new();
        fs::hard_link(&fx.target, &fx.link).unwrap();
        let journal = TrashJournal::write_prepared(&fx.data, &fx.target, fx.id).unwrap();
        let record = read_record(&trash_journal_path(&fx.data)).unwrap().unwrap();
        assert_eq!(
            (
                record.state,
                record.path.as_path(),
                record.volume,
                record.file_index
            ),
            (
                TrashJournalState::Prepared,
                fx.target.as_path(),
                fx.id.volume,
                fx.id.file_index
            )
        );
        assert!(!journal.is_marked_recycled());
        journal.mark_recycled().unwrap();
        assert!(journal.is_marked_recycled());
        let record = read_record(&trash_journal_path(&fx.data)).unwrap().unwrap();
        assert_eq!(record.state, TrashJournalState::Recycled);
        drop(journal);
        fs::remove_file(&fx.target).unwrap();
        let handle = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&fx.link)
            .unwrap();
        recover_trash_journal(&fx.data);
        assert!(!fx.target.exists());
        assert!(fx.link.exists());
        assert!(fx.has_journal());
        drop(handle);
        recover_trash_journal(&fx.data);
        assert!(!fx.target.exists());
        assert!(!fx.link.exists());
        assert!(!fx.has_journal());
    }
    #[test]
    fn recovery_leaves_different_files_at_recorded_and_link_paths_untouched() {
        let fx = Fx::new();
        fs::hard_link(&fx.target, &fx.link).unwrap();
        fx.journal(TrashJournalState::Prepared);
        fs::remove_file(&fx.target).unwrap();
        fs::write(&fx.target, b"a different file").unwrap();
        recover_trash_journal(&fx.data);
        assert_eq!(fs::read(&fx.target).unwrap(), b"a different file");
        assert_eq!(fs::read(&fx.link).unwrap(), b"original bytes");
        assert!(!fx.has_journal());
        let fx = Fx::new();
        fx.journal(TrashJournalState::Recycled);
        fs::remove_file(&fx.target).unwrap();
        fs::write(&fx.link, b"someone else's file").unwrap();
        recover_trash_journal(&fx.data);
        assert!(!fx.target.exists());
        assert_eq!(fs::read(&fx.link).unwrap(), b"someone else's file");
        assert!(!fx.has_journal());
    }
    #[test]
    fn unavailable_paths_and_missing_links_keep_or_clear_the_journal() {
        let fx = Fx::new();
        fs::write(&fx.link, b"someone else's file").unwrap();
        fx.journal(TrashJournalState::Prepared);
        recover_trash_journal(&fx.data);
        assert_eq!(fs::read(&fx.link).unwrap(), b"someone else's file");
        assert_eq!(fs::read(&fx.target).unwrap(), b"original bytes");
        assert!(!fx.has_journal());
        fs::remove_file(&fx.link).unwrap();
        fx.journal(TrashJournalState::Prepared);
        recover_trash_journal(&fx.data);
        assert_eq!(fs::read(&fx.target).unwrap(), b"original bytes");
        assert!(!fx.has_journal());
        let mut paths = vec![PathBuf::from(r"\\localhost\E$\unavailable\book.cbz")];
        if let Some(drive) = ('A'..='Z')
            .rev()
            .find(|d| !Path::new(&format!("{d}:\\")).exists())
        {
            paths.push(PathBuf::from(format!("{drive}:\\unavailable\\book.cbz")));
        }
        for path in paths {
            let record = TrashJournalRecord {
                version: TRASH_JOURNAL_VERSION,
                state: TrashJournalState::Prepared,
                path,
                volume: fx.id.volume,
                file_index: fx.id.file_index,
            };
            write_record(&trash_journal_path(&fx.data), &record).unwrap();
            let before = fs::read(trash_journal_path(&fx.data)).unwrap();
            recover_trash_journal(&fx.data);
            assert_eq!(fs::read(trash_journal_path(&fx.data)).unwrap(), before);
        }
    }
}
