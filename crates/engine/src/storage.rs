//! SQLite persistence for Download Jobs, Settings and Completed History.

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;
use url::Url;

use crate::error::{EngineError, ErrorCode};
use crate::model::{
    ArticleMetadata, CompletedHistoryRecord, DownloadJob, JobProgress, JobSettings, JobStatus,
    OutputMode, Settings,
};
use crate::naming;
use crate::proxy::{ProxyMode, ProxySettings};
use crate::replacement::ReplacementBackups;
use crate::staging::{self, OwnedFinalFolder, OwnedStagingFolder, SlideRecord};

/// Name of the SQLite database file created directly under the data root.
pub const DATABASE_FILE_NAME: &str = "hentaipaw.db";

/// Minimum bundled SQLite version required at startup.
pub const MINIMUM_SQLITE_VERSION: &str = "3.51.3";
const MINIMUM_SQLITE_VERSION_NUMBER: i32 = 3_051_003;

/// Latest schema version understood by this build.
pub const CURRENT_SCHEMA_VERSION: u32 = 11;

const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
const DRIVE_REMOTE: u32 = 4;
const SQLITE_HEADER_MAGIC: &[u8] = b"SQLite format 3\0";

/// Path of the SQLite database that belongs to a data root.
pub fn database_path(data_root: &Path) -> PathBuf {
    data_root.join(DATABASE_FILE_NAME)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JournalMode {
    Wal,
    Delete,
}

impl JournalMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Wal => "WAL",
            Self::Delete => "DELETE",
        }
    }
}

/// The one SQLite connection owned by an engine.
///
/// Every read and write goes through the mutex-protected connection, so writes
/// are serialized by construction; callers only touch it from blocking threads.
pub(crate) struct Database {
    path: PathBuf,
    connection: Mutex<Connection>,
}

impl Database {
    /// Open (creating if necessary), validate and migrate the database for
    /// `data_root`.
    ///
    /// This performs blocking file and SQLite work and must be called from a
    /// blocking thread, never directly on a Tokio worker.
    pub(crate) fn open(data_root: &Path) -> Result<Self, EngineError> {
        if data_root.as_os_str().is_empty() {
            return Err(storage_error("The data root must not be empty."));
        }
        let path = database_path(data_root);
        assert_sqlite_version(&path)?;
        fs::create_dir_all(data_root).map_err(|error| {
            storage_error(format!(
                "Could not create the data root {}: {error}",
                data_root.display()
            ))
            .with_path(data_root.to_string_lossy())
        })?;

        refuse_newer_database_file(&path)?;
        let mut connection =
            Connection::open(&path).map_err(|error| path_error(&path, "open", error))?;
        configure_connection(&mut connection, data_root, &path)?;
        Ok(Self {
            path,
            connection: Mutex::new(connection),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Connection> {
        self.connection
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn assert_sqlite_version(path: &Path) -> Result<(), EngineError> {
    if rusqlite::version_number() < MINIMUM_SQLITE_VERSION_NUMBER {
        return Err(storage_error(format!(
            "The bundled SQLite library is {} but HentaiPaw Downloader requires at least {MINIMUM_SQLITE_VERSION}.",
            rusqlite::version()
        ))
        .with_path(path.to_string_lossy()));
    }
    Ok(())
}

fn storage_error(message: impl Into<String>) -> EngineError {
    EngineError::new(ErrorCode::StorageError, message)
}

fn path_error(path: &Path, action: &str, error: impl std::fmt::Display) -> EngineError {
    storage_error(format!(
        "Could not {action} the database at {}: {error}",
        path.display()
    ))
    .with_path(path.to_string_lossy())
}

/// 종료 영속화 단계 안에서 `rusqlite::Error`를 보존하는 실패.
///
/// busy 여부는 오류 문자열이 아니라 SQLite가 돌려준 typed error code로
/// 판단한다. 이 타입은 storage 경계를 벗어나기 전에 [`EngineError`]로 바꿔
/// 사용자에게 보이는 메시지와 path는 그대로 유지한다.
#[derive(Debug)]
enum StorageWriteError {
    Sqlite {
        path: PathBuf,
        action: &'static str,
        source: rusqlite::Error,
    },
    Engine(EngineError),
}

impl StorageWriteError {
    fn sqlite(path: &Path, action: &'static str, source: rusqlite::Error) -> Self {
        Self::Sqlite {
            path: path.to_path_buf(),
            action,
            source,
        }
    }

    fn is_busy(&self) -> bool {
        matches!(
            self,
            Self::Sqlite { source, .. }
                if matches!(
                    source.sqlite_error_code(),
                    Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked)
                )
        )
    }

    fn into_engine_error(self) -> EngineError {
        match self {
            Self::Sqlite {
                path,
                action,
                source,
            } => path_error(&path, action, source),
            Self::Engine(error) => error,
        }
    }
}

impl From<EngineError> for StorageWriteError {
    fn from(error: EngineError) -> Self {
        Self::Engine(error)
    }
}

impl From<StorageWriteError> for EngineError {
    fn from(error: StorageWriteError) -> Self {
        error.into_engine_error()
    }
}

/// Read the SQLite header without opening a SQLite connection, so a database
/// written by a newer app version is refused before SQLite can touch it.
fn refuse_newer_database_file(path: &Path) -> Result<(), EngineError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(path_error(path, "inspect", error)),
    };
    if !metadata.is_file() {
        return Err(path_error(
            path,
            "open",
            "the database path exists but is not a file",
        ));
    }
    if metadata.len() == 0 {
        return Ok(());
    }

    let mut header = [0u8; 100];
    let mut file = File::open(path).map_err(|error| path_error(path, "read", error))?;
    let mut filled = 0;
    while filled < header.len() {
        match file.read(&mut header[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(path_error(path, "read", error)),
        }
    }
    if filled < SQLITE_HEADER_MAGIC.len()
        || &header[..SQLITE_HEADER_MAGIC.len()] != SQLITE_HEADER_MAGIC
    {
        return Err(storage_error(format!(
            "The file at {} is not a SQLite database; refusing to use it as application storage.",
            path.display()
        ))
        .with_path(path.to_string_lossy()));
    }
    let header_version = if filled >= 64 {
        i32::from_be_bytes([header[60], header[61], header[62], header[63]])
    } else {
        0
    };
    refuse_newer_schema_version(path, header_version)?;
    // A newer version may have committed its migration only to an
    // uncheckpointed WAL, leaving the main file header stale. Inspect an
    // isolated copy in that case so the original files are never recovered or
    // checkpointed before the version check completes.
    if let Some(wal_version) = schema_version_from_pending_wal(path)? {
        refuse_newer_schema_version(path, wal_version)?;
    }
    Ok(())
}

fn sidecar_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// WAL 사이드카에만 커밋된 schema version을 검사한다. WAL 파일이 없거나 비어
/// 있을 때만 "검사할 WAL 없음"으로 보고, 그 밖의 메타데이터 오류는 저장소
/// 오류로 전파한다.
fn schema_version_from_pending_wal(path: &Path) -> Result<Option<i32>, EngineError> {
    let wal_path = sidecar_path(path, "-wal");
    match fs::metadata(&wal_path) {
        Ok(metadata) if metadata.len() > 0 => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(path_error(path, "inspect the pending WAL of", error)),
    }
    let temp = tempfile::Builder::new()
        .prefix("hentaipaw-wal-check-")
        .tempdir()
        .map_err(|error| {
            path_error(
                path,
                "create a temporary copy for inspecting the pending WAL of",
                error,
            )
        })?;
    let copy_path = temp.path().join(DATABASE_FILE_NAME);
    fs::copy(path, &copy_path).map_err(|error| {
        path_error(
            path,
            "copy the database for inspecting the pending WAL of",
            error,
        )
    })?;
    fs::copy(&wal_path, sidecar_path(&copy_path, "-wal")).map_err(|error| {
        path_error(
            path,
            "copy the pending WAL for inspecting the database at",
            error,
        )
    })?;
    let shm_path = sidecar_path(path, "-shm");
    if shm_path.is_file() {
        let _ = fs::copy(&shm_path, sidecar_path(&copy_path, "-shm"));
    }
    let copy = Connection::open(&copy_path)
        .map_err(|error| path_error(path, "inspect the pending WAL of", error))?;
    let version: i32 = copy
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|error| path_error(path, "read the pending WAL schema version of", error))?;
    Ok(Some(version))
}

fn refuse_newer_schema_version(path: &Path, version: i32) -> Result<(), EngineError> {
    if version < 0 || version > CURRENT_SCHEMA_VERSION as i32 {
        let detail = if version > 0 {
            format!(
                "was written by a newer version of HentaiPaw Downloader (schema version {version}); this build supports schema version {CURRENT_SCHEMA_VERSION} and earlier"
            )
        } else {
            format!("has an unrecognized schema version ({version})")
        };
        return Err(storage_error(format!(
            "The database at {} {detail}. Update HentaiPaw Downloader to open it; the database was not modified.",
            path.display()
        ))
        .with_path(path.to_string_lossy()));
    }
    Ok(())
}

fn configure_connection(
    connection: &mut Connection,
    data_root: &Path,
    path: &Path,
) -> Result<(), EngineError> {
    let stored_version: i32 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|error| path_error(path, "read the schema version of", error))?;
    refuse_newer_schema_version(path, stored_version)?;

    connection
        .busy_timeout(BUSY_TIMEOUT)
        .map_err(|error| path_error(path, "configure", error))?;
    connection
        .pragma_update(None, "foreign_keys", true)
        .map_err(|error| path_error(path, "configure foreign keys for", error))?;
    let foreign_keys: i64 = connection
        .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
        .map_err(|error| path_error(path, "verify foreign keys for", error))?;
    if foreign_keys != 1 {
        return Err(path_error(
            path,
            "configure",
            "SQLite did not enable foreign key enforcement",
        ));
    }

    apply_journal_mode(connection, journal_mode_for_data_root(data_root), path)?;
    migrate(connection, path)?;
    Ok(())
}

fn apply_journal_mode(
    connection: &Connection,
    mode: JournalMode,
    path: &Path,
) -> Result<(), EngineError> {
    let applied: String = connection
        .pragma_update_and_check(None, "journal_mode", mode.as_str(), |row| row.get(0))
        .map_err(|error| path_error(path, "set the journal mode of", error))?;
    if !applied.eq_ignore_ascii_case(mode.as_str()) {
        return Err(storage_error(format!(
            "Could not set the SQLite journal mode of {} to {}; SQLite reported {applied}.",
            path.display(),
            mode.as_str()
        ))
        .with_path(path.to_string_lossy()));
    }
    Ok(())
}

fn journal_mode_for_data_root(data_root: &Path) -> JournalMode {
    if is_network_path(data_root)
        || fs::canonicalize(data_root)
            .map(|resolved| is_network_path(&resolved))
            .unwrap_or(false)
    {
        JournalMode::Delete
    } else {
        JournalMode::Wal
    }
}

#[cfg(windows)]
pub(crate) fn is_network_path(path: &Path) -> bool {
    is_network_path_with(path, windows_drive_type)
}

#[cfg(not(windows))]
pub(crate) fn is_network_path(path: &Path) -> bool {
    is_network_path_with(path, |_| None)
}

/// UNC paths and drive letters backed by `DRIVE_REMOTE` are network paths.
///
/// `drive_type` is injected so the classification can be tested without a
/// mapped drive; production passes Windows' `GetDriveTypeW`.
fn is_network_path_with(path: &Path, drive_type: impl FnOnce(char) -> Option<u32>) -> bool {
    let raw = path.as_os_str().to_string_lossy().replace('/', "\\");
    let candidate = match raw.strip_prefix(r"\\?\") {
        Some(rest) => {
            let bytes = rest.as_bytes();
            if bytes.len() >= 4 && bytes[..4].eq_ignore_ascii_case(b"UNC\\") {
                return true;
            }
            rest
        }
        None => raw.as_str(),
    };
    if candidate.starts_with(r"\\") {
        return true;
    }
    let mut characters = candidate.chars();
    match (characters.next(), characters.next()) {
        (Some(drive), Some(':')) if drive.is_ascii_alphabetic() => {
            drive_type(drive.to_ascii_uppercase()) == Some(DRIVE_REMOTE)
        }
        _ => false,
    }
}

#[cfg(windows)]
fn windows_drive_type(drive: char) -> Option<u32> {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    let root: Vec<u16> = format!("{}:\\", drive.to_ascii_uppercase())
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: `root` is a NUL-terminated UTF-16 path that stays alive for the call.
    let drive_type = unsafe { GetDriveTypeW(root.as_ptr()) };
    (drive_type != 0).then_some(drive_type)
}

const MIGRATIONS: &[(u32, &str)] = &[
    (1, MIGRATION_1),
    (2, MIGRATION_2),
    (3, MIGRATION_3),
    (4, MIGRATION_4),
    (5, MIGRATION_5),
    (6, MIGRATION_6),
    (7, MIGRATION_7),
    (8, MIGRATION_8),
    (9, MIGRATION_9),
    (10, MIGRATION_10),
    (11, MIGRATION_11),
];

fn migrate(connection: &mut Connection, path: &Path) -> Result<(), EngineError> {
    let mut version: i32 = connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|error| path_error(path, "read the schema version of", error))?;
    for &(target, sql) in MIGRATIONS {
        if target as i32 <= version {
            continue;
        }
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| path_error(path, "begin a migration of", error))?;
        transaction.execute_batch(sql).map_err(|error| {
            path_error(path, &format!("apply schema migration {target} to"), error)
        })?;
        transaction
            .pragma_update(None, "user_version", i64::from(target))
            .map_err(|error| path_error(path, "record the schema version of", error))?;
        transaction
            .commit()
            .map_err(|error| path_error(path, "commit a migration of", error))?;
        version = target as i32;
    }
    if version != CURRENT_SCHEMA_VERSION as i32 {
        return Err(storage_error(format!(
            "The database at {} is at schema version {version}, which this build cannot migrate to {CURRENT_SCHEMA_VERSION}.",
            path.display()
        ))
        .with_path(path.to_string_lossy()));
    }
    Ok(())
}

const MIGRATION_1: &str = r#"
CREATE TABLE jobs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    article_id INTEGER NOT NULL,
    source_url TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'resolving', 'downloading', 'completed', 'failed')),
    progress_completed INTEGER NOT NULL DEFAULT 0 CHECK (progress_completed >= 0),
    progress_total INTEGER CHECK (progress_total IS NULL OR progress_total >= 0),
    metadata_json TEXT,
    output_folder TEXT,
    error_json TEXT,
    download_root TEXT NOT NULL
);
CREATE INDEX jobs_article_id ON jobs (article_id);

CREATE TABLE settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    download_root TEXT NOT NULL
);

CREATE TABLE completed_history (
    article_id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    source_url TEXT NOT NULL,
    output_folder TEXT NOT NULL,
    slide_count INTEGER NOT NULL CHECK (slide_count >= 0),
    completed_at TEXT NOT NULL
);
"#;

const MIGRATION_2: &str = r#"
ALTER TABLE jobs ADD COLUMN staging_folder TEXT;
ALTER TABLE jobs ADD COLUMN final_folder TEXT;

CREATE TABLE job_slides (
    job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    slide_index INTEGER NOT NULL CHECK (slide_index >= 1),
    url TEXT NOT NULL,
    filename TEXT NOT NULL,
    byte_count INTEGER CHECK (byte_count IS NULL OR byte_count >= 0),
    crc32 INTEGER CHECK (crc32 IS NULL OR (crc32 >= 0 AND crc32 <= 4294967295)),
    PRIMARY KEY (job_id, slide_index)
);
"#;

const MIGRATION_3: &str = r#"
ALTER TABLE jobs ADD COLUMN metadata_sidecars INTEGER NOT NULL DEFAULT 1 CHECK (metadata_sidecars IN (0, 1));
ALTER TABLE settings ADD COLUMN metadata_sidecars INTEGER NOT NULL DEFAULT 1 CHECK (metadata_sidecars IN (0, 1));
"#;

const MIGRATION_4: &str = r#"
ALTER TABLE jobs ADD COLUMN output_template TEXT NOT NULL DEFAULT '{id}';
ALTER TABLE settings ADD COLUMN output_template TEXT NOT NULL DEFAULT '[{artist}] {title} ({id})';
"#;

/// `jobs.status`의 `CHECK` 제약에 `paused`·`cancelled`를 더한다.
///
/// SQLite는 `CHECK` 제약을 바꿀 수 없어 `jobs`와 그것을 참조하는 `job_slides`를
/// 다시 만든다. 기존 행, `seq` 값과 외래 키 연쇄 삭제, `jobs_article_id`
/// 인덱스를 그대로 옮긴다. `ALTER TABLE jobs RENAME`이 `job_slides`의
/// `REFERENCES`를 옛 이름으로 바꾸므로 자식 테이블도 함께 새로 만든 뒤 옛
/// 테이블을 지운다.
const MIGRATION_5: &str = r#"
ALTER TABLE jobs RENAME TO jobs_v4;
DROP INDEX jobs_article_id;
CREATE TABLE jobs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    article_id INTEGER NOT NULL,
    source_url TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('queued', 'resolving', 'downloading', 'paused', 'completed', 'failed', 'cancelled')),
    progress_completed INTEGER NOT NULL DEFAULT 0 CHECK (progress_completed >= 0),
    progress_total INTEGER CHECK (progress_total IS NULL OR progress_total >= 0),
    metadata_json TEXT,
    output_folder TEXT,
    error_json TEXT,
    download_root TEXT NOT NULL,
    staging_folder TEXT,
    final_folder TEXT,
    metadata_sidecars INTEGER NOT NULL DEFAULT 1 CHECK (metadata_sidecars IN (0, 1)),
    output_template TEXT NOT NULL DEFAULT '{id}'
);
INSERT INTO jobs (seq, id, article_id, source_url, status, progress_completed,
                  progress_total, metadata_json, output_folder, error_json,
                  download_root, staging_folder, final_folder, metadata_sidecars,
                  output_template)
SELECT seq, id, article_id, source_url, status, progress_completed,
       progress_total, metadata_json, output_folder, error_json,
       download_root, staging_folder, final_folder, metadata_sidecars,
       output_template
FROM jobs_v4;
CREATE INDEX jobs_article_id ON jobs (article_id);
CREATE TABLE job_slides_v5 (
    job_id TEXT NOT NULL REFERENCES jobs(id) ON DELETE CASCADE,
    slide_index INTEGER NOT NULL CHECK (slide_index >= 1),
    url TEXT NOT NULL,
    filename TEXT NOT NULL,
    byte_count INTEGER CHECK (byte_count IS NULL OR byte_count >= 0),
    crc32 INTEGER CHECK (crc32 IS NULL OR (crc32 >= 0 AND crc32 <= 4294967295)),
    PRIMARY KEY (job_id, slide_index)
);
INSERT INTO job_slides_v5 (job_id, slide_index, url, filename, byte_count, crc32)
SELECT job_id, slide_index, url, filename, byte_count, crc32 FROM job_slides;
DROP TABLE job_slides;
ALTER TABLE job_slides_v5 RENAME TO job_slides;
DROP TABLE jobs_v4;
"#;

/// **Output Mode**와 `.cbz` 결과물 경로를 더한다.
///
/// 기존 설정과 작업은 `folder`로 이어진다. `.cbz`만 만드는 작업은
/// `output_folder`가 없으므로 완료 기록의 `output_folder`를 NULL 허용으로
/// 다시 만들고, 두 출력 경로를 함께 옮긴다.
const MIGRATION_6: &str = r#"
ALTER TABLE settings ADD COLUMN output_mode TEXT NOT NULL DEFAULT 'folder'
    CHECK (output_mode IN ('folder', 'cbz', 'folderAndCbz'));
ALTER TABLE jobs ADD COLUMN output_mode TEXT NOT NULL DEFAULT 'folder'
    CHECK (output_mode IN ('folder', 'cbz', 'folderAndCbz'));
ALTER TABLE jobs ADD COLUMN output_archive TEXT;
ALTER TABLE completed_history RENAME TO completed_history_v5;
CREATE TABLE completed_history (
    article_id INTEGER PRIMARY KEY,
    title TEXT NOT NULL,
    source_url TEXT NOT NULL,
    output_folder TEXT,
    output_archive TEXT,
    slide_count INTEGER NOT NULL CHECK (slide_count >= 0),
    completed_at TEXT NOT NULL
);
INSERT INTO completed_history
    (article_id, title, source_url, output_folder, slide_count, completed_at)
SELECT article_id, title, source_url, output_folder, slide_count, completed_at
FROM completed_history_v5;
DROP TABLE completed_history_v5;
"#;

/// `Force Re-download` 교체 작업과 백업 기록을 더한다.
///
/// 기존 작업과 완료 기록은 그대로 두고, 일반 제출 작업은 `is_replacement = 0`
/// 으로 이어간다. 백업 경로는 교체를 시작할 때만 기록한다.
const MIGRATION_7: &str = r#"
ALTER TABLE jobs ADD COLUMN is_replacement INTEGER NOT NULL DEFAULT 0
    CHECK (is_replacement IN (0, 1));
ALTER TABLE jobs ADD COLUMN replacement_backup_folder TEXT;
ALTER TABLE jobs ADD COLUMN replacement_backup_archive TEXT;
CREATE TABLE pending_cleanup (
    path TEXT PRIMARY KEY,
    job_id TEXT NOT NULL,
    download_root TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('backup_folder', 'backup_archive', 'staging_folder'))
);
"#;

/// 앱 전체의 현재 동시 처리 한도 세 값을 설정에 더한다.
///
/// 기존 설정 행은 기본값으로 이어지고 다른 설정·작업·진행률·완료 기록은 그대로
/// 둔다. 작업 행에는 한도를 저장하지 않는다.
const MIGRATION_8: &str = r#"
ALTER TABLE settings ADD COLUMN max_concurrent_jobs INTEGER NOT NULL DEFAULT 2
    CHECK (max_concurrent_jobs BETWEEN 1 AND 5);
ALTER TABLE settings ADD COLUMN max_concurrent_slides_per_job INTEGER NOT NULL DEFAULT 4
    CHECK (max_concurrent_slides_per_job BETWEEN 1 AND 10);
ALTER TABLE settings ADD COLUMN max_concurrent_requests INTEGER NOT NULL DEFAULT 8
    CHECK (max_concurrent_requests BETWEEN 8 AND 12);
"#;

/// 한 묶음의 **Listing** 쪽 수를 설정에 더한다.
///
/// 기존 설정 행은 기본값 10으로 이어지고 다른 설정·작업·진행률·완료 기록은
/// 그대로 둔다.
const MIGRATION_9: &str = r#"
ALTER TABLE settings ADD COLUMN listing_batch_pages INTEGER NOT NULL DEFAULT 10
    CHECK (listing_batch_pages BETWEEN 1 AND 50);
"#;

/// 프록시 설정을 설정 테이블에 더한다.
///
/// 기존 설정 행은 시스템 기본값(`system`, 빈 주소)으로 이어지고 다른 설정·작업·
/// 진행률·완료 기록은 그대로 둔다.
const MIGRATION_10: &str = r#"
ALTER TABLE settings ADD COLUMN proxy_mode TEXT NOT NULL DEFAULT 'system'
    CHECK (proxy_mode IN ('system', 'direct', 'http', 'socks5'));
ALTER TABLE settings ADD COLUMN proxy_address TEXT NOT NULL DEFAULT '';
"#;

/// `paused` 상태가 사용자의 개별 일시정지인지 모두 일시정지인지 구분한다.
///
/// 기존 `paused` 작업은 모두 개별 일시정지로 이어진다.
const MIGRATION_11: &str = r#"
ALTER TABLE jobs ADD COLUMN paused_by_all INTEGER NOT NULL DEFAULT 0
    CHECK (paused_by_all IN (0, 1));
"#;

/// 완료 트랜잭션이 끝난 뒤 정리해야 할 경로의 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingCleanupKind {
    BackupFolder,
    BackupArchive,
    StagingFolder,
}

impl PendingCleanupKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::BackupFolder => "backup_folder",
            Self::BackupArchive => "backup_archive",
            Self::StagingFolder => "staging_folder",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "backup_folder" => Some(Self::BackupFolder),
            "backup_archive" => Some(Self::BackupArchive),
            "staging_folder" => Some(Self::StagingFolder),
            _ => None,
        }
    }
}

/// 완료 기록 커밋 뒤 DB 연결 잠금 밖에서 지워야 하는 경로 하나.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PendingCleanup {
    pub(crate) path: PathBuf,
    pub(crate) job_id: String,
    pub(crate) download_root: PathBuf,
    pub(crate) kind: PendingCleanupKind,
}

/// 저장된 Download Job 하나와 만들 때 캡처한 저장 설정.
pub(crate) struct LoadedJob {
    pub(crate) job: DownloadJob,
    pub(crate) settings: JobSettings,
    pub(crate) backups: ReplacementBackups,
    pub(crate) final_folder: Option<PathBuf>,
    /// 이 작업이 모두 일시정지로 멈췄는지. `paused`가 아니면 항상 거짓이다.
    pub(crate) paused_by_all: bool,
}

struct RawJobRow {
    id: String,
    article_id: i64,
    source_url: String,
    status: String,
    progress_completed: i64,
    progress_total: Option<i64>,
    metadata_json: Option<String>,
    output_folder: Option<String>,
    output_archive: Option<String>,
    error_json: Option<String>,
    download_root: String,
    metadata_sidecars: bool,
    output_template: String,
    output_mode: String,
    is_replacement: bool,
    replacement_backup_folder: Option<String>,
    replacement_backup_archive: Option<String>,
    final_folder: Option<String>,
    paused_by_all: bool,
}

fn status_as_str(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Queued => "queued",
        JobStatus::Resolving => "resolving",
        JobStatus::Downloading => "downloading",
        JobStatus::Paused => "paused",
        JobStatus::Completed => "completed",
        JobStatus::Failed => "failed",
        JobStatus::Cancelled => "cancelled",
    }
}

fn parse_status(raw: &str) -> Option<JobStatus> {
    match raw {
        "queued" => Some(JobStatus::Queued),
        "resolving" => Some(JobStatus::Resolving),
        "downloading" => Some(JobStatus::Downloading),
        "paused" => Some(JobStatus::Paused),
        "completed" => Some(JobStatus::Completed),
        "failed" => Some(JobStatus::Failed),
        "cancelled" => Some(JobStatus::Cancelled),
        _ => None,
    }
}

fn output_mode_as_str(mode: OutputMode) -> &'static str {
    match mode {
        OutputMode::Folder => "folder",
        OutputMode::Cbz => "cbz",
        OutputMode::FolderAndCbz => "folderAndCbz",
    }
}

fn parse_output_mode(raw: &str) -> Option<OutputMode> {
    match raw {
        "folder" => Some(OutputMode::Folder),
        "cbz" => Some(OutputMode::Cbz),
        "folderAndCbz" => Some(OutputMode::FolderAndCbz),
        _ => None,
    }
}

fn proxy_mode_as_str(mode: ProxyMode) -> &'static str {
    match mode {
        ProxyMode::System => "system",
        ProxyMode::Direct => "direct",
        ProxyMode::Http => "http",
        ProxyMode::Socks5 => "socks5",
    }
}

fn parse_proxy_mode(raw: &str) -> Option<ProxyMode> {
    match raw {
        "system" => Some(ProxyMode::System),
        "direct" => Some(ProxyMode::Direct),
        "http" => Some(ProxyMode::Http),
        "socks5" => Some(ProxyMode::Socks5),
        _ => None,
    }
}

fn corrupt_job_error(db_path: &Path, job_id: &str, detail: impl std::fmt::Display) -> EngineError {
    storage_error(format!(
        "The stored Download Job {job_id} in {} could not be read: {detail}",
        db_path.display()
    ))
    .with_path(db_path.to_string_lossy())
}

fn parse_persisted_download_root(raw: &str) -> Option<PathBuf> {
    let path = PathBuf::from(raw);
    if raw.is_empty() || !path.is_absolute() {
        None
    } else {
        Some(path)
    }
}

/// 모든 Download Job을 제출 순서대로 불러오고, Article마다 가장 최신 행만
/// `queued`로 되돌려 재시작한다. 사용자가 일시정지한 최신 행은 `paused`로
/// 남겨 스스로 시작하지 않는다.
///
/// 같은 Article에 더 새로운 행이 있으면 이전 미완료 행은 새 시도가 시작되기
/// 전에 끝났던 작업이다. 그런 오래된 행은 `failed(storage_error)`로 기록하고
/// 실행하지 않는다. 사용자는 이미 그 시도를 실패로 보았고, 최신 행의 결과가
/// Completed History를 덮어쓰지 않게 하기 위해서다.
///
/// 재시작할 최신 행의 진행률은 DB에 검증 기록이 남은 **Slide** 수에서
/// 이어진다. 저장된 기록이 없으면(스키마 1에서 올라온 미완료 작업 포함)
/// "처음부터"로 보고 진행률을 비운다. 저장된 기록이 검사를 통과하지 못하면
/// 그 작업만 `storage_error`로 끝내고 파일과 기록은 건드리지 않는다. 아직
/// 끝나지 않은 작업의 `output_folder`는 계약상 항상 `null`이므로 여기서
/// 비운다. 초기화는 호출자가 시작 스냅샷을 발행하기 전에 한 트랜잭션으로
/// 커밋한다.
pub(crate) fn load_and_recover_jobs(
    conn: &mut Connection,
    db_path: &Path,
) -> Result<Vec<LoadedJob>, EngineError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin recovering Download Jobs in", error))?;
    let mut loaded = load_jobs(&transaction, db_path)?;
    let mut newest_by_article: HashMap<u64, usize> = HashMap::new();
    for (index, loaded_job) in loaded.iter().enumerate() {
        newest_by_article.insert(loaded_job.job.article_id, index);
    }
    for (index, loaded_job) in loaded.iter_mut().enumerate() {
        if loaded_job.job.status != JobStatus::Paused && loaded_job.paused_by_all {
            set_paused_by_all_typed(&transaction, db_path, &loaded_job.job.id, false)
                .map_err(StorageWriteError::into_engine_error)?;
            loaded_job.paused_by_all = false;
        }
        if loaded_job.job.status.is_terminal() {
            // 계약상 실패한 Download Job의 출력 경로는 모두 null이다. 이전
            // 스키마가 남긴 실패 행도 첫 복구에서 이 규칙에 맞춘다.
            if loaded_job.job.status == JobStatus::Failed
                && (loaded_job.job.output_folder.is_some()
                    || loaded_job.job.output_archive.is_some())
            {
                loaded_job.job.output_folder = None;
                loaded_job.job.output_archive = None;
                update_job_row(&transaction, db_path, &loaded_job.job)?;
            }
            continue;
        }
        let record = load_stored_record(
            &transaction,
            db_path,
            &loaded_job.job.id,
            &loaded_job.settings.download_root,
            &loaded_job.settings.output_template,
            loaded_job.job.metadata.as_ref(),
        )?;
        let newest = newest_by_article.get(&loaded_job.job.article_id) == Some(&index);
        let paused = loaded_job.job.status == JobStatus::Paused;
        loaded_job.job.output_folder = None;
        loaded_job.job.output_archive = None;
        loaded_job.job.error = None;
        match record {
            StoredRecord::Absent => {
                // 스키마 1에서 올라온 Slide Sequence 없는 작업은 처음부터 다시 한다.
                loaded_job.job.progress = JobProgress::default();
                mark_recovered_job(&mut loaded_job.job, newest, paused, db_path);
            }
            StoredRecord::Valid(sequence) => {
                loaded_job.job.progress = JobProgress {
                    completed: sequence.verified_count(),
                    total: Some(sequence.total()),
                    bytes_per_second: None,
                };
                mark_recovered_job(&mut loaded_job.job, newest, paused, db_path);
            }
            StoredRecord::Invalid(error) => {
                // 기록이 손상된 작업만 실패시킨다. 진행률, 저장된 경로, 검증
                // 기록은 그대로 둔다.
                loaded_job.job.status = JobStatus::Failed;
                loaded_job.job.error = Some(error);
            }
        }
        if loaded_job.job.status != JobStatus::Paused && loaded_job.paused_by_all {
            set_paused_by_all_typed(&transaction, db_path, &loaded_job.job.id, false)
                .map_err(StorageWriteError::into_engine_error)?;
            loaded_job.paused_by_all = false;
        }
        update_job_row(&transaction, db_path, &loaded_job.job)?;
    }
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit recovery of", error))?;
    Ok(loaded)
}

fn mark_recovered_job(job: &mut DownloadJob, newest: bool, paused: bool, db_path: &Path) {
    if newest {
        job.status = if paused {
            JobStatus::Paused
        } else {
            JobStatus::Queued
        };
    } else {
        job.status = JobStatus::Failed;
        job.error = Some(superseded_recovery_error(db_path, &job.id));
    }
}

fn superseded_recovery_error(db_path: &Path, job_id: &str) -> EngineError {
    storage_error(format!(
        "Download Job {job_id} was left unfinished when its terminal state could not be saved. A newer Download Job for the same Article replaced it, so this older attempt is marked failed during recovery."
    ))
    .with_path(db_path.to_string_lossy())
}

const JOB_COLUMNS: &str = "id, article_id, source_url, status, progress_completed, progress_total,
    metadata_json, output_folder, error_json, download_root, metadata_sidecars,
    output_template, output_archive, output_mode, is_replacement,
    replacement_backup_folder, replacement_backup_archive, final_folder, paused_by_all";

fn query_jobs(
    conn: &Connection,
    db_path: &Path,
    filter: &str,
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<LoadedJob>, EngineError> {
    let sql = format!("SELECT {JOB_COLUMNS} FROM jobs {filter}");
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| path_error(db_path, "read Download Jobs from", error))?;
    let rows = statement
        .query_map(params, |row| {
            Ok(RawJobRow {
                id: row.get(0)?,
                article_id: row.get(1)?,
                source_url: row.get(2)?,
                status: row.get(3)?,
                progress_completed: row.get(4)?,
                progress_total: row.get(5)?,
                metadata_json: row.get(6)?,
                output_folder: row.get(7)?,
                error_json: row.get(8)?,
                download_root: row.get(9)?,
                metadata_sidecars: row.get(10)?,
                output_template: row.get(11)?,
                output_archive: row.get(12)?,
                output_mode: row.get(13)?,
                is_replacement: row.get(14)?,
                replacement_backup_folder: row.get(15)?,
                replacement_backup_archive: row.get(16)?,
                final_folder: row.get(17)?,
                paused_by_all: row.get(18)?,
            })
        })
        .map_err(|error| path_error(db_path, "read Download Jobs from", error))?;
    let mut loaded = Vec::new();
    for row in rows {
        let raw = row.map_err(|error| path_error(db_path, "read a Download Job from", error))?;
        loaded.push(decode_loaded_job(db_path, raw)?);
    }
    Ok(loaded)
}

pub(crate) fn load_jobs(conn: &Connection, db_path: &Path) -> Result<Vec<LoadedJob>, EngineError> {
    query_jobs(conn, db_path, "ORDER BY seq", &[])
}

fn decode_loaded_job(db_path: &Path, raw: RawJobRow) -> Result<LoadedJob, EngineError> {
    let article_id = u64::try_from(raw.article_id)
        .map_err(|_| corrupt_job_error(db_path, &raw.id, "the Article id is negative"))?;
    let progress_completed = u32::try_from(raw.progress_completed)
        .map_err(|_| corrupt_job_error(db_path, &raw.id, "the completed Slide count is invalid"))?;
    let progress_total = raw
        .progress_total
        .map(u32::try_from)
        .transpose()
        .map_err(|_| corrupt_job_error(db_path, &raw.id, "the total Slide count is invalid"))?;
    let source_url = Url::parse(&raw.source_url).map_err(|error| {
        corrupt_job_error(
            db_path,
            &raw.id,
            format!("the source URL is invalid: {error}"),
        )
    })?;
    let status = parse_status(&raw.status).ok_or_else(|| {
        corrupt_job_error(
            db_path,
            &raw.id,
            format!("the status {:?} is unknown", raw.status),
        )
    })?;
    let metadata = raw
        .metadata_json
        .as_deref()
        .map(serde_json::from_str::<ArticleMetadata>)
        .transpose()
        .map_err(|error| {
            corrupt_job_error(
                db_path,
                &raw.id,
                format!("the metadata is invalid: {error}"),
            )
        })?;
    let error = raw
        .error_json
        .as_deref()
        .map(serde_json::from_str::<EngineError>)
        .transpose()
        .map_err(|error| {
            corrupt_job_error(
                db_path,
                &raw.id,
                format!("the error detail is invalid: {error}"),
            )
        })?;
    let download_root = parse_persisted_download_root(&raw.download_root).ok_or_else(|| {
        corrupt_job_error(
            db_path,
            &raw.id,
            "the download root is empty or not an absolute path",
        )
    })?;
    let output_mode = parse_output_mode(&raw.output_mode).ok_or_else(|| {
        corrupt_job_error(
            db_path,
            &raw.id,
            format!("the Output Mode {:?} is unknown", raw.output_mode),
        )
    })?;
    Ok(LoadedJob {
        job: DownloadJob {
            id: raw.id,
            article_id,
            source_url,
            status,
            progress: JobProgress {
                completed: progress_completed,
                total: progress_total,
                bytes_per_second: None,
            },
            metadata,
            output_folder: raw.output_folder.map(PathBuf::from),
            output_archive: raw.output_archive.map(PathBuf::from),
            error,
            is_replacement: raw.is_replacement,
        },
        settings: JobSettings {
            download_root,
            metadata_sidecars: raw.metadata_sidecars,
            output_template: raw.output_template,
            output_mode,
        },
        backups: ReplacementBackups {
            folder: raw.replacement_backup_folder.map(PathBuf::from),
            archive: raw.replacement_backup_archive.map(PathBuf::from),
        },
        final_folder: raw.final_folder.map(PathBuf::from),
        paused_by_all: raw.paused_by_all,
    })
}

/// 저장된 **Slide Sequence**와 경로의 검증 결과.
pub(crate) enum StoredRecord {
    /// staging 경로, 최종 경로, `job_slides` 행이 모두 없다. 처음부터 받는다.
    Absent,
    /// 모든 검사를 통과한 기록.
    Valid(ValidSequence),
    /// 기록이 손상됐다. 그 작업만 이 오류로 끝낸다.
    Invalid(EngineError),
}

/// 검사를 통과한 **Slide Sequence**와 소유가 확인된 경로.
///
/// 필드가 비공개라 [`load_stored_record`]가 만든 값만 복구 코드에 쓸 수 있다.
pub(crate) struct ValidSequence {
    staging_folder: OwnedStagingFolder,
    final_folder: Option<OwnedFinalFolder>,
    slides: Vec<SlideRecord>,
    total: u32,
}

impl ValidSequence {
    pub(crate) fn total(&self) -> u32 {
        self.total
    }

    pub(crate) fn verified_count(&self) -> u32 {
        self.slides
            .iter()
            .filter(|slide| slide.is_verified())
            .count() as u32
    }

    pub(crate) fn into_parts(
        self,
    ) -> (
        OwnedStagingFolder,
        Option<OwnedFinalFolder>,
        Vec<SlideRecord>,
    ) {
        (self.staging_folder, self.final_folder, self.slides)
    }
}

/// 작업 하나의 저장된 **Slide Sequence**와 경로를 읽고 한곳에서 검사한다.
///
/// 세 기록 중 하나라도 있으면 **Slide Sequence**가 있는 작업으로 본다. 검사를
/// 통과한 결과는 [`StoredRecord::Valid`]로만 돌려준다. 기록 내용이 잘못된
/// 경우는 그 작업만의 오류인 [`StoredRecord::Invalid`]이고, SQLite를 읽지
/// 못한 오류만 `Err`로 돌려 `open`을 실패시킨다.
pub(crate) fn load_stored_record(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    download_root: &Path,
    template: &str,
    metadata: Option<&ArticleMetadata>,
) -> Result<StoredRecord, EngineError> {
    let row = conn
        .query_row(
            "SELECT staging_folder, final_folder, progress_total FROM jobs WHERE id = ?1",
            [job_id],
            |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<i64>>(2)?,
                ))
            },
        )
        .optional()
        .map_err(|error| path_error(db_path, "read the staged paths of", error))?;
    let Some((staging_raw, final_raw, recorded_total)) = row else {
        return Err(storage_error(format!(
            "Download Job {job_id} was not found in the database at {}.",
            db_path.display()
        ))
        .with_path(db_path.to_string_lossy()));
    };
    let rows = read_slide_rows(conn, db_path, job_id)?;
    if staging_raw.is_none() && final_raw.is_none() && rows.is_empty() {
        return Ok(StoredRecord::Absent);
    }
    let context = StoredJobContext {
        job_id,
        template,
        metadata,
    };
    match validate_sequence(
        download_root,
        &context,
        staging_raw.as_deref(),
        final_raw.as_deref(),
        recorded_total,
        rows,
    ) {
        Ok(sequence) => Ok(StoredRecord::Valid(sequence)),
        Err(detail) => Ok(StoredRecord::Invalid(corrupt_job_error(
            db_path, job_id, detail,
        ))),
    }
}

struct StoredSlideRow {
    index: i64,
    url: String,
    filename: String,
    byte_count: Option<i64>,
    crc32: Option<i64>,
}

fn read_slide_rows(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
) -> Result<Vec<StoredSlideRow>, EngineError> {
    let mut statement = conn
        .prepare(
            "SELECT slide_index, url, filename, byte_count, crc32
             FROM job_slides WHERE job_id = ?1 ORDER BY slide_index",
        )
        .map_err(|error| path_error(db_path, "read the Slide Sequence of", error))?;
    let rows = statement
        .query_map([job_id], |row| {
            Ok(StoredSlideRow {
                index: row.get(0)?,
                url: row.get(1)?,
                filename: row.get(2)?,
                byte_count: row.get(3)?,
                crc32: row.get(4)?,
            })
        })
        .map_err(|error| path_error(db_path, "read the Slide Sequence of", error))?;
    rows.map(|row| row.map_err(|error| path_error(db_path, "read a Slide record from", error)))
        .collect()
}

struct StoredJobContext<'a> {
    job_id: &'a str,
    template: &'a str,
    metadata: Option<&'a ArticleMetadata>,
}

/// 저장된 경로와 **Slide Sequence**가 이 작업의 복구에 쓸 만한지 검사한다.
fn validate_sequence(
    download_root: &Path,
    job: &StoredJobContext<'_>,
    staging_raw: Option<&str>,
    final_raw: Option<&str>,
    recorded_total: Option<i64>,
    rows: Vec<StoredSlideRow>,
) -> Result<ValidSequence, String> {
    let metadata = job
        .metadata
        .ok_or_else(|| "the stored Slide Sequence has no Article metadata".to_string())?;
    let total = recorded_total
        .and_then(|total| u32::try_from(total).ok())
        .ok_or_else(|| "the recorded Slide total is missing or invalid".to_string())?;
    let staging_raw = staging_raw
        .ok_or_else(|| "the Slide Sequence has no recorded staging folder".to_string())?;
    let staging_folder =
        staging::recover_staging_folder(download_root, job.job_id, Path::new(staging_raw))?;
    let final_folder = final_raw
        .map(|raw| {
            staging::recover_final_folder(download_root, job.template, metadata, Path::new(raw))
        })
        .transpose()?;
    let row_count = u32::try_from(rows.len())
        .map_err(|_| "the Slide Sequence is too long to number".to_string())?;
    if row_count != total {
        return Err(format!(
            "the job_slides row count {row_count} does not match the recorded Slide total {total}"
        ));
    }
    let mut slides = Vec::with_capacity(rows.len());
    let mut filenames = HashSet::with_capacity(rows.len());
    for (position, row) in rows.into_iter().enumerate() {
        let expected = u32::try_from(position + 1)
            .map_err(|_| "the Slide Sequence is too long".to_string())?;
        let index = u32::try_from(row.index)
            .map_err(|_| format!("Slide index {} is not a positive integer", row.index))?;
        if index != expected {
            return Err(format!(
                "the Slide Sequence is not contiguous: expected Slide {expected}, found {index}"
            ));
        }
        let url = Url::parse(&row.url)
            .map_err(|error| format!("the URL of Slide {index} is invalid: {error}"))?;
        if !is_plain_slide_filename(&row.filename) {
            return Err(format!(
                "the filename of Slide {index} is not a single safe file name"
            ));
        }
        let folded = row.filename.to_lowercase();
        if !filenames.insert(folded) {
            return Err(format!(
                "the filename of Slide {index} collides with another Slide filename when case is ignored"
            ));
        }
        let byte_count = row
            .byte_count
            .map(|raw| {
                u64::try_from(raw)
                    .map_err(|_| format!("the byte count of Slide {index} is invalid"))
            })
            .transpose()?;
        let crc32 = row
            .crc32
            .map(|raw| {
                u32::try_from(raw).map_err(|_| format!("the CRC-32 of Slide {index} is invalid"))
            })
            .transpose()?;
        if byte_count.is_some() != crc32.is_some() {
            return Err(format!(
                "Slide {index} has only one of byte count and CRC-32"
            ));
        }
        slides.push(SlideRecord {
            index,
            url,
            filename: row.filename,
            byte_count,
            crc32,
        });
    }
    Ok(ValidSequence {
        staging_folder,
        final_folder,
        slides,
        total,
    })
}

fn is_plain_slide_filename(filename: &str) -> bool {
    if filename.is_empty() || filename.contains(['/', '\\', ':']) {
        return false;
    }
    let mut components = Path::new(filename).components();
    matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}

/// Insert one Download Job row inside the caller's transaction (or directly on
/// `conn` when no transaction is open) and assign its restart-safe id from
/// SQLite's AUTOINCREMENT sequence, which is never reused even if job rows are
/// later deleted.
fn insert_job_row(
    conn: &Connection,
    db_path: &Path,
    article_id: u64,
    source_url: &Url,
    status: JobStatus,
    settings: &JobSettings,
    is_replacement: bool,
) -> Result<DownloadJob, EngineError> {
    let article_id_sql = i64::try_from(article_id).map_err(|_| {
        storage_error(format!(
            "Article id {article_id} is too large to store in SQLite."
        ))
        .with_path(db_path.to_string_lossy())
    })?;
    let download_root_sql = settings.download_root.to_string_lossy().into_owned();
    conn.execute(
        "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                           progress_total, metadata_json, output_folder, output_archive,
                           error_json, download_root, metadata_sidecars, output_template,
                           output_mode, is_replacement)
         VALUES ('', ?1, ?2, ?3, 0, NULL, NULL, NULL, NULL, NULL, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![
            article_id_sql,
            source_url.as_str(),
            status_as_str(status),
            download_root_sql,
            settings.metadata_sidecars,
            settings.output_template,
            output_mode_as_str(settings.output_mode),
            is_replacement,
        ],
    )
    .map_err(|error| path_error(db_path, "save a Download Job in", error))?;
    let sequence = conn.last_insert_rowid();
    let id = format!("job-{sequence}");
    conn.execute(
        "UPDATE jobs SET id = ?1 WHERE seq = ?2",
        rusqlite::params![id, sequence],
    )
    .map_err(|error| path_error(db_path, "save a Download Job in", error))?;
    Ok(DownloadJob {
        id,
        article_id,
        source_url: source_url.clone(),
        status,
        progress: JobProgress::default(),
        metadata: None,
        output_folder: None,
        output_archive: None,
        error: None,
        is_replacement,
    })
}

/// One new Download Job to insert as part of a submission batch. Its initial
/// status is decided in memory before the single batch transaction commits.
pub(crate) struct NewJobSpec {
    pub article_id: u64,
    pub source_url: Url,
    pub status: JobStatus,
    pub is_replacement: bool,
}

/// Persist one whole `submit_text` batch in a single Immediate transaction:
/// first move any already-queued jobs that just claimed freed slots to
/// `resolving`, then insert every new job with its initial status.
///
/// If any row fails, the transaction rolls back every write: the caller can
/// then publish nothing and report `storage_error`.
pub(crate) fn persist_submission_jobs(
    conn: &mut Connection,
    db_path: &Path,
    settings: &JobSettings,
    claimed_existing: &[DownloadJob],
    new_jobs: &[NewJobSpec],
) -> Result<Vec<DownloadJob>, EngineError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin saving a submission in", error))?;
    for job in claimed_existing {
        update_job_row(&transaction, db_path, job)?;
    }
    let mut created = Vec::with_capacity(new_jobs.len());
    for spec in new_jobs {
        let job = insert_job_row(
            &transaction,
            db_path,
            spec.article_id,
            &spec.source_url,
            spec.status,
            settings,
            spec.is_replacement,
        )?;
        created.push(job);
    }
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit a submission to", error))?;
    Ok(created)
}

/// **Slide Sequence**를 읽은 직후 메타데이터, 순서별 URL과 파일 이름, 전체
/// 개수, staging 경로를 한 Immediate 트랜잭션으로 기록한다.
///
/// 호출자는 이 함수 전에 staging 폴더를 만들지 않는다. DB에 기록된 경로만
/// 그 작업의 소유로 본다.
pub(crate) fn persist_slide_sequence(
    conn: &mut Connection,
    db_path: &Path,
    job: &DownloadJob,
    staging_folder: &Path,
    slides: &[(Url, String)],
) -> Result<(), EngineError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin recording the Slide Sequence in", error))?;
    update_job_row_typed(&transaction, db_path, job)?;
    transaction
        .execute(
            "UPDATE jobs SET staging_folder = ?1, final_folder = NULL WHERE id = ?2",
            rusqlite::params![staging_folder.to_string_lossy(), job.id],
        )
        .map_err(|error| path_error(db_path, "record the staging folder in", error))?;
    transaction
        .execute("DELETE FROM job_slides WHERE job_id = ?1", [&job.id])
        .map_err(|error| path_error(db_path, "replace the Slide Sequence in", error))?;
    {
        let mut statement = transaction
            .prepare(
                "INSERT INTO job_slides (job_id, slide_index, url, filename)
                 VALUES (?1, ?2, ?3, ?4)",
            )
            .map_err(|error| path_error(db_path, "record the Slide Sequence in", error))?;
        for (position, (url, filename)) in slides.iter().enumerate() {
            let slide_index = i64::try_from(position + 1).map_err(|_| {
                storage_error("The Slide Sequence is too long to number.")
                    .with_path(db_path.to_string_lossy())
            })?;
            statement
                .execute(rusqlite::params![
                    job.id,
                    slide_index,
                    url.as_str(),
                    filename
                ])
                .map_err(|error| path_error(db_path, "record a Slide in", error))?;
        }
    }
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit the Slide Sequence to", error))?;
    Ok(())
}

/// **Slide** 하나의 크기와 `CRC-32`를 기록하고 검증된 **Slide** 수를 돌려준다.
///
/// 검증 기록과 진행률 갱신은 같은 트랜잭션에서 커밋된다. 이 함수가 성공해야
/// 그 **Slide**를 "검증됨"으로 센다.
pub(crate) fn record_verified_slide(
    conn: &mut Connection,
    db_path: &Path,
    job_id: &str,
    slide_index: u32,
    byte_count: u64,
    crc32: u32,
) -> Result<u32, EngineError> {
    let byte_count_sql = i64::try_from(byte_count).map_err(|_| {
        storage_error(format!(
            "The byte count of Slide {slide_index} in Download Job {job_id} is too large to store."
        ))
        .with_path(db_path.to_string_lossy())
    })?;
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin recording a verified Slide in", error))?;
    let changed = transaction
        .execute(
            "UPDATE job_slides
             SET byte_count = ?1, crc32 = ?2
             WHERE job_id = ?3 AND slide_index = ?4
               AND (byte_count IS NULL OR crc32 IS NULL)",
            rusqlite::params![
                byte_count_sql,
                i64::from(crc32),
                job_id,
                i64::from(slide_index)
            ],
        )
        .map_err(|error| path_error(db_path, "record a verified Slide in", error))?;
    if changed != 1 {
        return Err(storage_error(format!(
            "Slide {slide_index} of Download Job {job_id} was not waiting for its verification record in {}.",
            db_path.display()
        ))
        .with_path(db_path.to_string_lossy()));
    }
    let verified = count_verified_slides(&transaction, db_path, job_id)?;
    transaction
        .execute(
            "UPDATE jobs SET progress_completed = ?1 WHERE id = ?2",
            rusqlite::params![i64::from(verified), job_id],
        )
        .map_err(|error| path_error(db_path, "update the verified Slide count in", error))?;
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit a verified Slide to", error))?;
    Ok(verified)
}

/// 주어진 **Slide**들의 검증 기록을 지우고 남은 검증 **Slide** 수를 돌려준다.
pub(crate) fn clear_slide_verifications(
    conn: &mut Connection,
    db_path: &Path,
    job_id: &str,
    slide_indices: &[u32],
) -> Result<u32, EngineError> {
    if slide_indices.is_empty() {
        return count_verified_slides(conn, db_path, job_id);
    }
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin clearing Slide verification in", error))?;
    for &slide_index in slide_indices {
        let changed = transaction
            .execute(
                "UPDATE job_slides SET byte_count = NULL, crc32 = NULL
                 WHERE job_id = ?1 AND slide_index = ?2",
                rusqlite::params![job_id, i64::from(slide_index)],
            )
            .map_err(|error| path_error(db_path, "clear a Slide verification record in", error))?;
        if changed != 1 {
            return Err(storage_error(format!(
                "Slide {slide_index} of Download Job {job_id} was not found in {}.",
                db_path.display()
            ))
            .with_path(db_path.to_string_lossy()));
        }
    }
    let verified = count_verified_slides(&transaction, db_path, job_id)?;
    transaction
        .execute(
            "UPDATE jobs SET progress_completed = ?1 WHERE id = ?2",
            rusqlite::params![i64::from(verified), job_id],
        )
        .map_err(|error| path_error(db_path, "update the verified Slide count in", error))?;
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit cleared Slide verification to", error))?;
    Ok(verified)
}

/// staging이 사라진 작업을 새 staging에서 다시 받을 준비를 한다.
///
/// 모든 검증 기록을 지우고 새 staging 경로를 기록하며 최종 경로 기록도 비운다.
/// 최종 경로에 있던 파일은 건드리지 않는다.
pub(crate) fn reset_for_new_staging(
    conn: &mut Connection,
    db_path: &Path,
    job_id: &str,
    staging_folder: &Path,
) -> Result<(), EngineError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin starting a new staging attempt in", error))?;
    let changed = transaction
        .execute(
            "UPDATE jobs
             SET staging_folder = ?1, final_folder = NULL, progress_completed = 0,
                 output_folder = NULL, output_archive = NULL
             WHERE id = ?2",
            rusqlite::params![staging_folder.to_string_lossy(), job_id],
        )
        .map_err(|error| path_error(db_path, "record the new staging folder in", error))?;
    if changed != 1 {
        return Err(storage_error(format!(
            "Download Job {job_id} was not found in the database at {}.",
            db_path.display()
        ))
        .with_path(db_path.to_string_lossy()));
    }
    transaction
        .execute(
            "UPDATE job_slides SET byte_count = NULL, crc32 = NULL WHERE job_id = ?1",
            [job_id],
        )
        .map_err(|error| path_error(db_path, "clear Slide verification in", error))?;
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit the new staging attempt to", error))?;
    Ok(())
}

/// 최종 경로 기록 결과.
pub(crate) enum FinalFolderClaim {
    /// 최종 경로를 기록했다.
    Claimed,
    /// 다른 작업이 같은 이름을 예약했거나, 교체 공개에서는 끝나지 않은 다른
    /// 작업이 후보 아래를 이미 차지했다. 다음 이름을 골라야 한다.
    Taken,
    /// 후보의 상위 경로에 폴더 백업이 남은 작업이 있다. 호출자가 그 작업을
    /// 기다리거나 되돌린 뒤 다시 확인하고 기록해야 한다.
    Blocked(Vec<BackupAncestor>),
}

/// 최종 폴더 후보의 상위 경로에 폴더 백업이 남은 다른 작업.
#[derive(Debug, Clone)]
pub(crate) struct BackupAncestor {
    pub(crate) job_id: String,
    pub(crate) final_folder: PathBuf,
}

/// 다른 활성 작업의 예약과 겹치지 않고 후보 위에 폴더 백업이 남은 작업이
/// 없을 때만 최종 경로를 DB에 기록한다. 확인과 기록은 하나의 즉시
/// 트랜잭션에서 하며 [`crate::naming::path_key`]로 비교한다. 자기 자신이 이미
/// 기록한 경로는 다시 기록할 수 있고, 같은 이름이 겹치면 아무것도 쓰지 않고
/// `Taken`, 상위 폴더 백업 작업이 있으면 `Blocked`를 돌려준다. 같은 이름을
/// 기록해 둔 실패한 다른 작업의 기록은 실패한 작업이 `.cbz`를 만드는 모드면
/// 이 작업도 `.cbz`를 만들 때만, 실패한 작업이 `folder`면 이 작업이 폴더를
/// 만들 때만 이 트랜잭션에서 비운다. 이 작업은 자기 Output Mode가 만드는
/// 결과물만 디스크에서 확인하므로 확인하지 않은 결과물이 남아 있을 수 있는
/// 기록은 남긴다. 다만 `folderAndCbz` 작업은 `.cbz`를 폴더보다 먼저 놓으므로
/// `.cbz`가 없는 이름에는 폴더도 남아 있지 않다. `output_folder`는 공개가
/// 끝나 완료를 기록할 때만 값을 가진다.
pub(crate) fn claim_final_folder(
    conn: &mut Connection,
    db_path: &Path,
    job_id: &str,
    final_folder: &Path,
    mode: OutputMode,
) -> Result<FinalFolderClaim, EngineError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin claiming the final folder in", error))?;
    let candidate = naming::path_key(final_folder);
    if reserved_final_folders(&transaction, db_path, job_id)?
        .iter()
        .any(|reserved| naming::path_key(reserved) == candidate)
    {
        return Ok(FinalFolderClaim::Taken);
    }
    let blockers = backup_folder_ancestors(&transaction, db_path, job_id, final_folder)?;
    if !blockers.is_empty() {
        return Ok(FinalFolderClaim::Blocked(blockers));
    }
    clear_failed_final_folder_claims(&transaction, db_path, job_id, &candidate, mode)?;
    let changed = transaction
        .execute(
            "UPDATE jobs SET final_folder = ?1, output_folder = NULL WHERE id = ?2",
            rusqlite::params![final_folder.to_string_lossy(), job_id],
        )
        .map_err(|error| path_error(db_path, "record the final folder in", error))?;
    if changed != 1 {
        return Err(storage_error(format!(
            "Download Job {job_id} was not found in the database at {}.",
            db_path.display()
        ))
        .with_path(db_path.to_string_lossy()));
    }
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit the recorded final folder to", error))?;
    Ok(FinalFolderClaim::Claimed)
}

/// 교체 작업의 최종 이름과 백업 경로를 한 Immediate 트랜잭션으로 기록하고
/// 공개를 시작한다. 다른 활성 작업이 같은 이름을 이미 예약했거나, 폴더를
/// 만드는 형식이면서 끝나지 않은 다른 작업이 후보 아래를 이미 차지했으면
/// 아무것도 쓰지 않고 `Taken`이다. 후보 위에 폴더 백업이 남은 작업이 있으면
/// `Blocked`다. 호출자는 `Claimed`일 때만 이전 결과물을 백업으로 옮긴다.
pub(crate) fn begin_replacement_publishing(
    conn: &mut Connection,
    db_path: &Path,
    job_id: &str,
    final_folder: &Path,
    mode: OutputMode,
    backups: &ReplacementBackups,
) -> Result<FinalFolderClaim, EngineError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin claiming a replacement target in", error))?;
    let candidate = naming::path_key(final_folder);
    if reserved_final_folders(&transaction, db_path, job_id)?
        .iter()
        .any(|reserved| naming::path_key(reserved) == candidate)
    {
        return Ok(FinalFolderClaim::Taken);
    }
    if mode.writes_folder()
        && has_unfinished_descendant_final_folder(&transaction, db_path, job_id, final_folder)?
    {
        return Ok(FinalFolderClaim::Taken);
    }
    let blockers = backup_folder_ancestors(&transaction, db_path, job_id, final_folder)?;
    if !blockers.is_empty() {
        return Ok(FinalFolderClaim::Blocked(blockers));
    }
    clear_failed_final_folder_claims(&transaction, db_path, job_id, &candidate, mode)?;
    let folder_backup = backups
        .folder
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let archive_backup = backups
        .archive
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let changed = transaction
        .execute(
            "UPDATE jobs
             SET final_folder = ?1, output_folder = NULL, output_archive = NULL,
                 replacement_backup_folder = ?2, replacement_backup_archive = ?3
             WHERE id = ?4",
            rusqlite::params![
                final_folder.to_string_lossy(),
                folder_backup,
                archive_backup,
                job_id
            ],
        )
        .map_err(|error| path_error(db_path, "record the replacement target in", error))?;
    if changed != 1 {
        return Err(storage_error(format!(
            "Download Job {job_id} was not found in the database at {}.",
            db_path.display()
        ))
        .with_path(db_path.to_string_lossy()));
    }
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit the replacement target to", error))?;
    Ok(FinalFolderClaim::Claimed)
}

/// 되돌리기가 끝난 실패 작업에서 교체 목표와 백업 기록을 지운다.
///
/// 이전 결과물은 제자리에 있고 새 결과물은 staging에 남아 있거나 다시 받을
/// 수 있으므로, 재시도는 이름과 백업을 새로 계획한다.
pub(crate) fn clear_replacement_after_rollback(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
) -> Result<(), EngineError> {
    conn.execute(
        "UPDATE jobs
         SET final_folder = NULL, output_folder = NULL, output_archive = NULL,
             replacement_backup_folder = NULL, replacement_backup_archive = NULL
         WHERE id = ?1",
        [job_id],
    )
    .map_err(|error| path_error(db_path, "clear the rolled-back replacement of", error))?;
    Ok(())
}

/// 실패한 교체 작업의 오류만 바꿔 저장한다. 상태와 다른 필드는 건드리지 않는다.
pub(crate) fn replace_failed_job_error(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    error: &EngineError,
) -> Result<(), EngineError> {
    let error_json = serde_json::to_string(error).map_err(|serialize| {
        storage_error(format!(
            "Could not serialize the error for Download Job {job_id}: {serialize}"
        ))
        .with_path(db_path.to_string_lossy())
    })?;
    let changed = conn
        .execute(
            "UPDATE jobs SET error_json = ?1 WHERE id = ?2 AND status = 'failed'",
            rusqlite::params![error_json, job_id],
        )
        .map_err(|error| path_error(db_path, "save the replacement failure of", error))?;
    if changed != 1 {
        return Err(storage_error(format!(
            "Failed Download Job {job_id} was not found in the database at {}.",
            db_path.display()
        ))
        .with_path(db_path.to_string_lossy()));
    }
    Ok(())
}

/// 복구 중인 작업 하나의 저장된 메타데이터와 캡처 설정, 백업 기록을 읽는다.
pub(crate) fn load_job_for_recovery(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
) -> Result<Option<LoadedJob>, EngineError> {
    let params: [&dyn rusqlite::ToSql; 1] = [&job_id];
    Ok(query_jobs(conn, db_path, "WHERE id = ?1 LIMIT 1", &params)?
        .into_iter()
        .next())
}

/// 같은 이름을 기록해 둔 실패한 다른 작업의 최종 경로 기록을 비운다.
///
/// 이 작업은 그 이름에 자기 Output Mode의 결과물이 없음을 디스크에서 이미
/// 확인했다. 실패한 작업이 `.cbz`를 만드는 모드(`cbz`, `folderAndCbz`)면 이
/// 작업도 `.cbz`를 만들 때만 기록을 비우고, 실패한 작업이 `folder`면 이 작업이
/// 폴더를 만들 때만 비운다. `folder` 작업은 폴더만 확인하므로 실패한
/// `folderAndCbz` 작업이 남긴 `.cbz`를 확인하지 못하고, `cbz` 작업은 `.cbz`만
/// 확인하므로 실패한 `folder` 작업이 남긴 폴더를 확인하지 못한다. 확인하지 않은
/// 결과물이 남아 있을 수 있는 기록을 비우면 재시도가 다른 작업의 결과물을 자기
/// 것으로 가져갈 수 있다. 실패한 `folderAndCbz` 작업은 `.cbz`를 폴더보다 먼저
/// 놓으므로 `.cbz`가 없는 이름에는 폴더도 남아 있지 않다.
fn clear_failed_final_folder_claims(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    candidate: &str,
    mode: OutputMode,
) -> Result<(), EngineError> {
    let (writes_folder, writes_archive) = (mode.writes_folder(), mode.writes_archive());
    let mut statement = conn
        .prepare(
            "SELECT id, final_folder FROM jobs
             WHERE id <> ?1 AND status = 'failed' AND final_folder IS NOT NULL
               AND replacement_backup_folder IS NULL
               AND replacement_backup_archive IS NULL
               AND ((?2 AND output_mode = 'folder')
                 OR (?3 AND output_mode IN ('cbz', 'folderAndCbz')))",
        )
        .map_err(|error| path_error(db_path, "read failed final folders from", error))?;
    let rows = statement
        .query_map(
            rusqlite::params![job_id, writes_folder, writes_archive],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
        )
        .map_err(|error| path_error(db_path, "read failed final folders from", error))?;
    let mut stale = Vec::new();
    for row in rows {
        let (other_id, recorded) =
            row.map_err(|error| path_error(db_path, "read a failed final folder from", error))?;
        if naming::path_key(Path::new(&recorded)) == candidate {
            stale.push(other_id);
        }
    }
    for other_id in stale {
        conn.execute(
            "UPDATE jobs SET final_folder = NULL WHERE id = ?1",
            [&other_id],
        )
        .map_err(|error| path_error(db_path, "clear the failed final folder of", error))?;
    }
    Ok(())
}

/// 끝나지 않은 다른 작업이 최종 경로로 기록해 둔 폴더 목록.
///
/// 완료·실패·취소한 작업도 기록된 교체 백업이 남아 있으면 그 최종 이름을
/// 계속 예약으로 보호한다.
/// 경로 비교는 호출자가 [`crate::naming::path_key`]로 한다.
pub(crate) fn reserved_final_folders(
    conn: &Connection,
    db_path: &Path,
    exclude_job_id: &str,
) -> Result<Vec<PathBuf>, EngineError> {
    let mut statement = conn
        .prepare(
            "SELECT final_folder FROM jobs
             WHERE id <> ?1 AND final_folder IS NOT NULL
               AND (status NOT IN ('completed', 'failed', 'cancelled')
                    OR replacement_backup_folder IS NOT NULL
                    OR replacement_backup_archive IS NOT NULL)",
        )
        .map_err(|error| path_error(db_path, "read reserved final folders from", error))?;
    let rows = statement
        .query_map([exclude_job_id], |row| row.get::<_, String>(0))
        .map_err(|error| path_error(db_path, "read reserved final folders from", error))?;
    let mut reserved = Vec::new();
    for row in rows {
        let raw =
            row.map_err(|error| path_error(db_path, "read a reserved final folder from", error))?;
        reserved.push(PathBuf::from(raw));
    }
    Ok(reserved)
}

/// 후보의 상위 경로에 폴더 백업이 남은 다른 작업을 찾는다.
pub(crate) fn backup_folder_ancestors(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    candidate: &Path,
) -> Result<Vec<BackupAncestor>, EngineError> {
    let mut statement = conn
        .prepare(
            "SELECT id, final_folder FROM jobs
             WHERE id <> ?1 AND final_folder IS NOT NULL
               AND replacement_backup_folder IS NOT NULL",
        )
        .map_err(|error| path_error(db_path, "read folder backup ancestors from", error))?;
    let rows = statement
        .query_map([job_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| path_error(db_path, "read folder backup ancestors from", error))?;
    let mut blockers = Vec::new();
    for row in rows {
        let (other_job_id, raw) =
            row.map_err(|error| path_error(db_path, "read a folder backup ancestor from", error))?;
        let final_folder = PathBuf::from(raw);
        if naming::is_strict_descendant(candidate, &final_folder) {
            blockers.push(BackupAncestor {
                job_id: other_job_id,
                final_folder,
            });
        }
    }
    Ok(blockers)
}

/// 끝나지 않은 다른 작업이 후보의 하위 경로를 이미 최종 경로로 기록했는지 본다.
fn has_unfinished_descendant_final_folder(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    candidate: &Path,
) -> Result<bool, EngineError> {
    let mut statement = conn
        .prepare(
            "SELECT final_folder FROM jobs
             WHERE id <> ?1 AND final_folder IS NOT NULL
               AND status NOT IN ('completed', 'failed', 'cancelled')",
        )
        .map_err(|error| path_error(db_path, "read unfinished final folders from", error))?;
    let rows = statement
        .query_map([job_id], |row| row.get::<_, String>(0))
        .map_err(|error| path_error(db_path, "read unfinished final folders from", error))?;
    let mut found = false;
    for row in rows {
        let raw = row
            .map_err(|error| path_error(db_path, "read an unfinished final folder from", error))?;
        if naming::is_strict_descendant(Path::new(&raw), candidate) {
            found = true;
            break;
        }
    }
    Ok(found)
}

fn count_verified_slides(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
) -> Result<u32, EngineError> {
    let count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM job_slides
             WHERE job_id = ?1 AND byte_count IS NOT NULL AND crc32 IS NOT NULL",
            [job_id],
            |row| row.get(0),
        )
        .map_err(|error| path_error(db_path, "count verified Slides in", error))?;
    u32::try_from(count)
        .map_err(|_| corrupt_job_error(db_path, job_id, "the verified Slide count is invalid"))
}

/// 대기열에서 빈 활성 슬롯을 배정받은 작업을 저장한다.
///
/// 쓰기에 실패하면 호출자가 메모리 클레임으로 계속해 대기열이 멈추지 않게 한다.
pub(crate) fn persist_claimed_jobs(
    conn: &mut Connection,
    db_path: &Path,
    claimed: &[DownloadJob],
) -> Result<(), EngineError> {
    persist_claimed_jobs_typed(conn, db_path, claimed).map_err(StorageWriteError::into_engine_error)
}

fn persist_claimed_jobs_typed(
    conn: &mut Connection,
    db_path: &Path,
    claimed: &[DownloadJob],
) -> Result<(), StorageWriteError> {
    if claimed.is_empty() {
        return Ok(());
    }
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| {
            StorageWriteError::sqlite(db_path, "begin saving claimed Download Jobs in", error)
        })?;
    for job in claimed {
        update_job_row_typed(&transaction, db_path, job)?;
    }
    transaction.commit().map_err(|error| {
        StorageWriteError::sqlite(db_path, "commit claimed Download Jobs to", error)
    })?;
    Ok(())
}

/// 취소·처음부터 다시 받기로 버릴 staging 폴더와 그 안의 기록된 Slide 파일 이름.
pub(crate) struct StagingCleanupPlan {
    pub(crate) staging: OwnedStagingFolder,
    pub(crate) slide_filenames: Vec<String>,
}

/// 정리 계획에 넣을 안전한 **Slide** 파일 이름만 읽는다.
fn cleanup_slide_filenames(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
) -> Result<Vec<String>, EngineError> {
    Ok(read_slide_rows(conn, db_path, job_id)?
        .into_iter()
        .map(|row| row.filename)
        .filter(|filename| is_plain_slide_filename(filename))
        .collect())
}

/// 작업이 기록해 둔 staging 경로와 Slide 파일 이름을 정리 계획으로 읽는다.
///
/// 소유가 확인되지 않은 staging 경로와 안전하지 않은 파일 이름은 정리하지
/// 않는다. 연결 폴더 확인은 [`OwnedStagingFolder`]의 파일 작업이 다시 한다.
pub(crate) fn staging_cleanup_plan(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    download_root: &Path,
) -> Result<Option<StagingCleanupPlan>, EngineError> {
    let staging_raw = conn
        .query_row(
            "SELECT staging_folder FROM jobs WHERE id = ?1",
            [job_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(|error| path_error(db_path, "read the staging folder of", error))?;
    let Some(Some(staging_raw)) = staging_raw else {
        return Ok(None);
    };
    let Ok(staging) =
        staging::recover_staging_folder(download_root, job_id, Path::new(&staging_raw))
    else {
        return Ok(None);
    };
    let slide_filenames = cleanup_slide_filenames(conn, db_path, job_id)?;
    Ok(Some(StagingCleanupPlan {
        staging,
        slide_filenames,
    }))
}

/// 작업에 기록된 staging 폴더를 소유 확인까지 한 뒤 돌려준다.
///
/// 기록이 없거나 소유 이름이 아니면 `None`이다. 되돌리기가 새 결과물을
/// 원래 staging 자리로 옮길 때 쓴다.
pub(crate) fn load_owned_staging_folder(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    download_root: &Path,
) -> Result<Option<OwnedStagingFolder>, EngineError> {
    let staging_raw = conn
        .query_row(
            "SELECT staging_folder FROM jobs WHERE id = ?1",
            [job_id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map_err(|error| path_error(db_path, "read the staging folder of", error))?;
    let Some(Some(staging_raw)) = staging_raw else {
        return Ok(None);
    };
    Ok(staging::recover_staging_folder(download_root, job_id, Path::new(&staging_raw)).ok())
}

/// 저장 폴더 하나에서 시작 정리할 완료·취소 작업들의 staging 계획.
pub(crate) struct TerminalStagingCleanup {
    pub(crate) download_root: PathBuf,
    pub(crate) plans: Vec<StagingCleanupPlan>,
}

/// 완료·취소로 끝난 작업의 staging 정리 계획을 저장 폴더별로 묶어 돌려준다.
///
/// 시작 정리가 저장 폴더마다 `.hentaipaw-staging`의 존재를 한 번만 확인하고
/// 없으면 그 저장 폴더의 작업을 건너뛸 수 있게 한다. 실패한 작업의 staging은
/// 재시도를 위해 남겨야 하므로 포함하지 않는다. 소유가 확인되지 않은 경로와
/// 안전하지 않은 파일 이름은 정리하지 않는다. 파일은 건드리지 않는다.
pub(crate) fn terminal_staging_cleanups(
    conn: &Connection,
    db_path: &Path,
) -> Result<Vec<TerminalStagingCleanup>, EngineError> {
    let mut statement = conn
        .prepare(
            "SELECT id, staging_folder, download_root FROM jobs
             WHERE status IN ('completed', 'cancelled')
             ORDER BY seq",
        )
        .map_err(|error| path_error(db_path, "read terminal staging folders from", error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|error| path_error(db_path, "read terminal staging folders from", error))?;
    let mut cleanups: Vec<TerminalStagingCleanup> = Vec::new();
    let mut index_by_root: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let (job_id, staging_raw, download_root_raw) =
            row.map_err(|error| path_error(db_path, "read a terminal staging folder from", error))?;
        let Some(download_root) = parse_persisted_download_root(&download_root_raw) else {
            continue;
        };
        let index = match index_by_root.get(&naming::path_key(&download_root)) {
            Some(index) => *index,
            None => {
                cleanups.push(TerminalStagingCleanup {
                    download_root: download_root.clone(),
                    plans: Vec::new(),
                });
                index_by_root.insert(naming::path_key(&download_root), cleanups.len() - 1);
                cleanups.len() - 1
            }
        };
        let Some(staging_raw) = staging_raw else {
            continue;
        };
        let Ok(staging) =
            staging::recover_staging_folder(&download_root, &job_id, Path::new(&staging_raw))
        else {
            continue;
        };
        // 종료된 작업의 Slide 기록이 손상됐더라도 시작 자체를 막지 않도록 그
        // 작업의 staging 정리만 건너뛴다.
        let Ok(slide_filenames) = cleanup_slide_filenames(conn, db_path, &job_id) else {
            continue;
        };
        cleanups[index].plans.push(StagingCleanupPlan {
            staging,
            slide_filenames,
        });
    }
    Ok(cleanups)
}

/// 완료·취소되지 않은 작업이 기록해 둔 staging 폴더 경로.
///
/// 저장된 경로를 읽을 수 없으면 빈 목록으로 넘기지 않고 오류를 돌려준다.
/// 호출자가 이 오류를 무시하고 정리를 진행하면 아직 필요한 임시 폴더가 들어
/// 있는 프로필을 지울 수 있기 때문이다.
pub(crate) fn unfinished_staging_folders(
    conn: &Connection,
    db_path: &Path,
) -> Result<Vec<PathBuf>, EngineError> {
    let mut statement = conn
        .prepare(
            "SELECT id, staging_folder FROM jobs
             WHERE staging_folder IS NOT NULL
               AND status NOT IN ('completed', 'cancelled')
             ORDER BY seq",
        )
        .map_err(|error| path_error(db_path, "read unfinished staging folders from", error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(|error| path_error(db_path, "read unfinished staging folders from", error))?;
    let mut folders = Vec::new();
    for row in rows {
        let (job_id, raw) = row.map_err(|error| {
            path_error(db_path, "read an unfinished staging folder from", error)
        })?;
        let Some(path) = parse_persisted_download_root(&raw) else {
            return Err(corrupt_job_error(
                db_path,
                &job_id,
                "the staging folder is empty or not an absolute path",
            ));
        };
        folders.push(path);
    }
    Ok(folders)
}

/// 제어 명령의 상태 전이와 그로 인해 새로 클레임한 작업을 한 Immediate
/// 트랜잭션으로 저장한다.
///
/// `discard_stored_progress`가 참이면 저장된 **Slide Sequence**, staging·최종
/// 경로 기록과 진행률을 함께 버린다. 이 경우 호출자는 이미 `changed`의 진행률과
/// 작품 정보를 비운 상태를 넘긴다. `claimed`에 `changed`와 같은 작업이 들어
/// 있어도 그 작업은 한 번만 저장한다.
pub(crate) fn persist_job_transition(
    conn: &mut Connection,
    db_path: &Path,
    changed: &DownloadJob,
    claimed: &[DownloadJob],
    discard_stored_progress: bool,
) -> Result<(), EngineError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin a Download Job transition in", error))?;
    update_job_row(&transaction, db_path, changed)?;
    // 개별 제어 명령은 일시정지의 주인을 개별(또는 없음)으로 정한다.
    set_paused_by_all_typed(&transaction, db_path, &changed.id, false)
        .map_err(StorageWriteError::into_engine_error)?;
    if discard_stored_progress {
        transaction
            .execute("DELETE FROM job_slides WHERE job_id = ?1", [&changed.id])
            .map_err(|error| path_error(db_path, "discard the Slide Sequence of", error))?;
        transaction
            .execute(
                "UPDATE jobs SET staging_folder = NULL, final_folder = NULL WHERE id = ?1",
                [&changed.id],
            )
            .map_err(|error| path_error(db_path, "discard the staging paths of", error))?;
    }
    for job in claimed {
        if job.id != changed.id {
            update_job_row(&transaction, db_path, job)?;
        }
    }
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit a Download Job transition to", error))?;
    Ok(())
}

/// 모두 일시정지로 멈춘 작업들을 한 Immediate 트랜잭션으로 저장한다.
///
/// 하나라도 쓰지 못하면 트랜잭션이 전체를 되돌리며, 호출자는 메모리 상태를
/// 바꾸지 않는다.
pub(crate) fn persist_pause_all(
    conn: &mut Connection,
    db_path: &Path,
    paused: &[DownloadJob],
) -> Result<(), EngineError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin pausing all Download Jobs in", error))?;
    for job in paused {
        update_job_row(&transaction, db_path, job)?;
        set_paused_by_all_typed(&transaction, db_path, &job.id, true)
            .map_err(StorageWriteError::into_engine_error)?;
    }
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit pausing all Download Jobs to", error))?;
    Ok(())
}

/// 모두 일시정지로 멈춘 작업들의 재개와 그로 인한 클레임을 한 Immediate
/// 트랜잭션으로 저장한다. `resumed`에 든 작업은 모두 일시정지 표시를 지운다.
pub(crate) fn persist_resume_all(
    conn: &mut Connection,
    db_path: &Path,
    resumed: &[DownloadJob],
    claimed: &[DownloadJob],
) -> Result<(), EngineError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| path_error(db_path, "begin resuming all Download Jobs in", error))?;
    for job in resumed {
        update_job_row(&transaction, db_path, job)?;
        set_paused_by_all_typed(&transaction, db_path, &job.id, false)
            .map_err(StorageWriteError::into_engine_error)?;
    }
    for job in claimed {
        if !resumed.iter().any(|resumed| resumed.id == job.id) {
            update_job_row(&transaction, db_path, job)?;
        }
    }
    transaction
        .commit()
        .map_err(|error| path_error(db_path, "commit resuming all Download Jobs to", error))?;
    Ok(())
}

/// Persist every mutable field of a Download Job. `download_root` is immutable
/// after creation and is intentionally not updated here. `paused_by_all`도
/// 여기서는 바꾸지 않는다. 진행률·종료 기록 갱신이 일시정지 주인을 덮어쓰지
/// 않도록, 그 값은 상태 전이를 저장하는 함수가 같은 트랜잭션에서 따로 정한다.
pub(crate) fn update_job_row(
    conn: &Connection,
    db_path: &Path,
    job: &DownloadJob,
) -> Result<(), EngineError> {
    update_job_row_typed(conn, db_path, job).map_err(StorageWriteError::into_engine_error)
}

fn update_job_row_typed(
    conn: &Connection,
    db_path: &Path,
    job: &DownloadJob,
) -> Result<(), StorageWriteError> {
    let metadata_json = job
        .metadata
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| -> StorageWriteError {
            storage_error(format!(
                "Could not serialize Article metadata for Download Job {}: {error}",
                job.id
            ))
            .with_path(db_path.to_string_lossy())
            .into()
        })?;
    let error_json = job
        .error
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| -> StorageWriteError {
            storage_error(format!(
                "Could not serialize the error for Download Job {}: {error}",
                job.id
            ))
            .with_path(db_path.to_string_lossy())
            .into()
        })?;
    let output_folder = job
        .output_folder
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let output_archive = job
        .output_archive
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let changed = conn
        .execute(
            "UPDATE jobs
             SET status = ?1, progress_completed = ?2, progress_total = ?3,
                 metadata_json = ?4, output_folder = ?5, output_archive = ?6,
                 error_json = ?7
             WHERE id = ?8",
            rusqlite::params![
                status_as_str(job.status),
                i64::from(job.progress.completed),
                job.progress.total.map(i64::from),
                metadata_json,
                output_folder,
                output_archive,
                error_json,
                job.id
            ],
        )
        .map_err(|error| StorageWriteError::sqlite(db_path, "save a Download Job in", error))?;
    if changed != 1 {
        return Err(storage_error(format!(
            "Download Job {} was not found in the database at {}.",
            job.id,
            db_path.display()
        ))
        .with_path(db_path.to_string_lossy())
        .into());
    }
    Ok(())
}

/// 작업 하나의 일시정지 주인을 바꾼다. 일시정지 상태 전이와 같은 트랜잭션에서
/// 호출해야 한다.
fn set_paused_by_all_typed(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    paused_by_all: bool,
) -> Result<(), StorageWriteError> {
    let changed = conn
        .execute(
            "UPDATE jobs SET paused_by_all = ?1 WHERE id = ?2",
            rusqlite::params![paused_by_all, job_id],
        )
        .map_err(|error| StorageWriteError::sqlite(db_path, "save the pause origin of", error))?;
    if changed != 1 {
        return Err(storage_error(format!(
            "Download Job {job_id} was not found in the database at {}.",
            db_path.display()
        ))
        .with_path(db_path.to_string_lossy())
        .into());
    }
    Ok(())
}

/// 저장된 Settings를 읽는다. `None`은 아직 저장한 적이 없다는 뜻이다.
pub(crate) fn load_settings(
    conn: &Connection,
    db_path: &Path,
) -> Result<Option<Settings>, EngineError> {
    let saved = conn
        .query_row(
            "SELECT download_root, metadata_sidecars, output_template, output_mode,
                    max_concurrent_jobs, max_concurrent_slides_per_job, max_concurrent_requests,
                    listing_batch_pages, proxy_mode, proxy_address
             FROM settings WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, bool>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, u32>(4)?,
                    row.get::<_, u32>(5)?,
                    row.get::<_, u32>(6)?,
                    row.get::<_, u32>(7)?,
                    row.get::<_, String>(8)?,
                    row.get::<_, String>(9)?,
                ))
            },
        )
        .optional()
        .map_err(|error| path_error(db_path, "read Settings from", error))?;
    match saved {
        None => Ok(None),
        Some((
            raw,
            metadata_sidecars,
            output_template,
            raw_output_mode,
            max_concurrent_jobs,
            max_concurrent_slides_per_job,
            max_concurrent_requests,
            listing_batch_pages,
            raw_proxy_mode,
            proxy_address,
        )) => {
            let output_mode = parse_output_mode(&raw_output_mode).ok_or_else(|| {
                storage_error(format!(
                    "The stored Settings Output Mode in {} is unknown (stored value: {raw_output_mode:?}).",
                    db_path.display()
                ))
                .with_path(db_path.to_string_lossy())
            })?;
            let proxy_mode = parse_proxy_mode(&raw_proxy_mode).ok_or_else(|| {
                storage_error(format!(
                    "The stored Settings proxy mode in {} is unknown (stored value: {raw_proxy_mode:?}).",
                    db_path.display()
                ))
                .with_path(db_path.to_string_lossy())
            })?;
            let proxy = ProxySettings {
                mode: proxy_mode,
                address: proxy_address,
            };
            if let Err(error) = crate::proxy::validate_proxy_settings(&proxy) {
                return Err(storage_error(format!(
                    "The stored Settings proxy in {} is invalid: {}",
                    db_path.display(),
                    error.message
                ))
                .with_path(db_path.to_string_lossy()));
            }
            match parse_persisted_download_root(&raw) {
                Some(download_root) => Ok(Some(Settings {
                    download_root,
                    metadata_sidecars,
                    output_template,
                    output_mode,
                    max_concurrent_jobs,
                    max_concurrent_slides_per_job,
                    max_concurrent_requests,
                    listing_batch_pages,
                    proxy,
                })),
                None => Err(storage_error(format!(
                    "The stored Settings download root in {} is empty or not an absolute path (stored value: {raw:?}).",
                    db_path.display()
                ))
                .with_path(db_path.to_string_lossy())),
            }
        }
    }
}

pub(crate) fn save_settings(
    conn: &Connection,
    db_path: &Path,
    settings: &Settings,
) -> Result<(), EngineError> {
    let saved = settings.download_root.to_string_lossy().into_owned();
    conn.execute(
        "INSERT INTO settings
             (id, download_root, metadata_sidecars, output_template, output_mode,
              max_concurrent_jobs, max_concurrent_slides_per_job, max_concurrent_requests,
              listing_batch_pages, proxy_mode, proxy_address)
         VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
         ON CONFLICT(id) DO UPDATE SET
             download_root = excluded.download_root,
             metadata_sidecars = excluded.metadata_sidecars,
             output_template = excluded.output_template,
             output_mode = excluded.output_mode,
             max_concurrent_jobs = excluded.max_concurrent_jobs,
             max_concurrent_slides_per_job = excluded.max_concurrent_slides_per_job,
             max_concurrent_requests = excluded.max_concurrent_requests,
             listing_batch_pages = excluded.listing_batch_pages,
             proxy_mode = excluded.proxy_mode,
             proxy_address = excluded.proxy_address",
        rusqlite::params![
            saved,
            settings.metadata_sidecars,
            settings.output_template,
            output_mode_as_str(settings.output_mode),
            settings.max_concurrent_jobs,
            settings.max_concurrent_slides_per_job,
            settings.max_concurrent_requests,
            settings.listing_batch_pages,
            proxy_mode_as_str(settings.proxy.mode),
            settings.proxy.address,
        ],
    )
    .map_err(|error| path_error(db_path, "save Settings to", error))?;
    Ok(())
}

/// Mark `job` completed and upsert its Completed History record inside the
/// caller's transaction. If either write fails, the caller rolls both back.
fn write_completed_job_and_history(
    conn: &Connection,
    db_path: &Path,
    job: &DownloadJob,
    completed_at: OffsetDateTime,
) -> Result<Vec<String>, StorageWriteError> {
    let title = job
        .metadata
        .as_ref()
        .map(|metadata| metadata.title.clone())
        .ok_or_else(|| {
            storage_error(format!(
                "Download Job {} cannot be completed without Article metadata.",
                job.id
            ))
            .with_path(db_path.to_string_lossy())
        })?;
    if job.output_folder.is_none() && job.output_archive.is_none() {
        return Err(storage_error(format!(
            "Download Job {} cannot be completed without an output folder or archive.",
            job.id
        ))
        .with_path(db_path.to_string_lossy())
        .into());
    }
    let slide_count = job.progress.total.ok_or_else(|| {
        storage_error(format!(
            "Download Job {} cannot be completed without a Slide count.",
            job.id
        ))
        .with_path(db_path.to_string_lossy())
    })?;
    let article_id_sql = i64::try_from(job.article_id).map_err(|_| {
        storage_error(format!(
            "Article id {} is too large to store in SQLite.",
            job.article_id
        ))
        .with_path(db_path.to_string_lossy())
    })?;
    let output_folder_sql = job
        .output_folder
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let output_archive_sql = job
        .output_archive
        .as_ref()
        .map(|path| path.to_string_lossy().into_owned());
    let completed_at_sql = completed_at
        .to_offset(time::UtcOffset::UTC)
        .format(&Rfc3339)
        .map_err(|error| {
            storage_error(format!(
                "Could not format the completion time for Article {}: {error}",
                job.article_id
            ))
            .with_path(db_path.to_string_lossy())
        })?;

    update_job_row_typed(conn, db_path, job)?;
    move_replacement_backups_to_pending_cleanup(conn, db_path, &job.id)?;
    let superseded = delete_superseded_completed_jobs(conn, db_path, job)?;
    conn.execute(
        "INSERT INTO completed_history
                 (article_id, title, source_url, output_folder, output_archive, slide_count,
                  completed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(article_id) DO UPDATE SET
                 title = excluded.title,
                 source_url = excluded.source_url,
                 output_folder = excluded.output_folder,
                 output_archive = excluded.output_archive,
                 slide_count = excluded.slide_count,
                 completed_at = excluded.completed_at",
        rusqlite::params![
            article_id_sql,
            title,
            job.source_url.as_str(),
            output_folder_sql,
            output_archive_sql,
            i64::from(slide_count),
            completed_at_sql
        ],
    )
    .map_err(|error| StorageWriteError::sqlite(db_path, "save Completed History in", error))?;
    Ok(superseded)
}

/// 교체가 완료되면 이 작업이 새로 놓은 경로를 가리키던 같은 Article의 이전
/// 완료 작업을 목록에서 없앤다. 다른 이름·위치의 결과물을 가리키던 작업은
/// 남긴다. 완료 기록 갱신과 같은트랜잭션에서 실행된다.
fn delete_superseded_completed_jobs(
    conn: &Connection,
    db_path: &Path,
    job: &DownloadJob,
) -> Result<Vec<String>, StorageWriteError> {
    if !job.is_replacement {
        return Ok(Vec::new());
    }
    let new_folder = job.output_folder.as_deref().map(naming::path_key);
    let new_archive = job.output_archive.as_deref().map(naming::path_key);
    let article_id = i64::try_from(job.article_id).map_err(|_| {
        storage_error(format!(
            "Article id {} is too large to store in SQLite.",
            job.article_id
        ))
        .with_path(db_path.to_string_lossy())
    })?;
    let mut statement = conn
        .prepare(
            "SELECT id, output_folder, output_archive, staging_folder, download_root
             FROM jobs
             WHERE article_id = ?1 AND status = 'completed' AND id <> ?2",
        )
        .map_err(|error| {
            StorageWriteError::sqlite(db_path, "read earlier completed jobs from", error)
        })?;
    let rows = statement
        .query_map(rusqlite::params![article_id, job.id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, String>(4)?,
            ))
        })
        .map_err(|error| {
            StorageWriteError::sqlite(db_path, "read earlier completed jobs from", error)
        })?;
    let mut superseded = Vec::new();
    let mut pending = Vec::new();
    for row in rows {
        let (id, folder, archive, staging, download_root) = row.map_err(|error| {
            StorageWriteError::sqlite(db_path, "read an earlier completed job from", error)
        })?;
        let folder_matches = match (&new_folder, folder.as_deref()) {
            (Some(new), Some(old)) => naming::path_key(Path::new(&old)) == *new,
            _ => false,
        };
        let archive_matches = match (&new_archive, archive.as_deref()) {
            (Some(new), Some(old)) => naming::path_key(Path::new(&old)) == *new,
            _ => false,
        };
        if folder_matches || archive_matches {
            if let Some(staging) = staging {
                pending.push((
                    staging,
                    id.clone(),
                    download_root,
                    PendingCleanupKind::StagingFolder,
                ));
            }
            superseded.push(id);
        }
    }
    drop(statement);
    for (path, old_id, download_root, kind) in pending {
        insert_pending_cleanup(conn, db_path, Some(&path), &old_id, &download_root, kind)?;
    }
    for id in &superseded {
        conn.execute("DELETE FROM jobs WHERE id = ?1", [id])
            .map_err(|error| {
                StorageWriteError::sqlite(db_path, "remove a superseded completed job from", error)
            })?;
    }
    Ok(superseded)
}

/// 완료 트랜잭션 안에서 작업 행의 백업 기록을 `pending_cleanup`으로 옮기고
/// 작업 행에서는 지운다. 커밋 뒤에만 파일을 지우게 하려는 것이다.
fn move_replacement_backups_to_pending_cleanup(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
) -> Result<(), StorageWriteError> {
    let (download_root, folder, archive) = conn
        .query_row(
            "SELECT download_root, replacement_backup_folder, replacement_backup_archive
             FROM jobs WHERE id = ?1",
            [job_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, Option<String>>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            },
        )
        .map_err(|error| {
            StorageWriteError::sqlite(db_path, "read replacement backups of", error)
        })?;
    if folder.is_none() && archive.is_none() {
        return Ok(());
    }
    insert_pending_cleanup(
        conn,
        db_path,
        folder.as_deref(),
        job_id,
        &download_root,
        PendingCleanupKind::BackupFolder,
    )?;
    insert_pending_cleanup(
        conn,
        db_path,
        archive.as_deref(),
        job_id,
        &download_root,
        PendingCleanupKind::BackupArchive,
    )?;
    conn.execute(
        "UPDATE jobs
         SET replacement_backup_folder = NULL, replacement_backup_archive = NULL
         WHERE id = ?1",
        [job_id],
    )
    .map_err(|error| {
        StorageWriteError::sqlite(db_path, "clear completed replacement backups of", error)
    })?;
    Ok(())
}

fn insert_pending_cleanup(
    conn: &Connection,
    db_path: &Path,
    path: Option<&str>,
    job_id: &str,
    download_root: &str,
    kind: PendingCleanupKind,
) -> Result<(), StorageWriteError> {
    let Some(path) = path else {
        return Ok(());
    };
    conn.execute(
        "INSERT OR IGNORE INTO pending_cleanup (path, job_id, download_root, kind)
         VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![path, job_id, download_root, kind.as_str()],
    )
    .map_err(|error| StorageWriteError::sqlite(db_path, "record pending cleanup in", error))?;
    Ok(())
}

/// 완료 기록 커밋 뒤 지워야 할 경로를 모두 읽는다.
pub(crate) fn read_pending_cleanup(
    conn: &Connection,
    db_path: &Path,
) -> Result<Vec<PendingCleanup>, EngineError> {
    let mut statement = conn
        .prepare(
            "SELECT path, job_id, download_root, kind
             FROM pending_cleanup ORDER BY path",
        )
        .map_err(|error| path_error(db_path, "read pending cleanup from", error))?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })
        .map_err(|error| path_error(db_path, "read pending cleanup from", error))?;
    let mut pending = Vec::new();
    for row in rows {
        let (path, job_id, download_root, kind) =
            row.map_err(|error| path_error(db_path, "read a pending cleanup entry from", error))?;
        let Some(download_root) = parse_persisted_download_root(&download_root) else {
            continue;
        };
        let Some(kind) = PendingCleanupKind::parse(&kind) else {
            continue;
        };
        pending.push(PendingCleanup {
            path: PathBuf::from(path),
            job_id,
            download_root,
            kind,
        });
    }
    Ok(pending)
}

/// 지운 경로 하나만 `pending_cleanup`에서 뺀다.
pub(crate) fn remove_pending_cleanup_path(
    conn: &Connection,
    db_path: &Path,
    path: &Path,
) -> Result<(), EngineError> {
    conn.execute(
        "DELETE FROM pending_cleanup WHERE path = ?1",
        [path.to_string_lossy().as_ref()],
    )
    .map_err(|error| {
        path_error(
            db_path,
            "remove a cleaned path from pending cleanup in",
            error,
        )
    })?;
    Ok(())
}

/// Persist a Download Job ending and every waiting job that claimed the freed
/// slot in one Immediate transaction. A successful ending writes both the job
/// row and its Completed History record; a failed ending writes only the job.
/// Any failure rolls back both the terminal row and all claims.
fn persist_job_ending(
    conn: &mut Connection,
    db_path: &Path,
    ending: &DownloadJob,
    claimed: &[DownloadJob],
    completed_at: OffsetDateTime,
) -> Result<Vec<String>, StorageWriteError> {
    let transaction = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|error| {
            StorageWriteError::sqlite(db_path, "begin saving the completion of", error)
        })?;
    let superseded = if ending.status == JobStatus::Completed {
        write_completed_job_and_history(&transaction, db_path, ending, completed_at)?
    } else {
        update_job_row_typed(&transaction, db_path, ending)?;
        Vec::new()
    };
    for job in claimed {
        update_job_row_typed(&transaction, db_path, job)?;
    }
    transaction
        .commit()
        .map_err(|error| StorageWriteError::sqlite(db_path, "commit the completion of", error))?;
    Ok(superseded)
}

/// 작업 종료 영속화 연산이 SQLite에 실제로 커밋한 내용.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndingOutcome {
    /// 요청한 종료(Completed + 히스토리, 또는 원래의 Failed)와 모든 클레임이
    /// 커밋되었다.
    EndingAndClaims,
    /// 요청한 종료는 커밋되었지만 클레임은 커밋되지 않았다.
    EndingOnly,
    /// 성공한 완료를 영속화하지 못해 대신 `failed(storage_error)` 종료와 모든
    /// 클레임이 커밋되었다.
    FailedInsteadOfCompletedAndClaims,
    /// 요청한 완료 대신 `failed(storage_error)` 종료가 커밋되었지만 클레임은
    /// 커밋되지 않았다.
    FailedInsteadOfCompletedOnly,
    /// 아무것도 커밋되지 않았다. 종료 상태와 클레임은 메모리에만 있다.
    Nothing,
}

/// 메모리에 표시할 최종 종료 상태, SQLite가 받아들인 결과, 그리고 폴백을
/// 일으킨 마지막 오류.
pub(crate) struct EndingPersistence {
    pub(crate) ending: DownloadJob,
    pub(crate) outcome: EndingOutcome,
    pub(crate) fallback_error: Option<EngineError>,
    /// 완료 트랜잭션에서 목록에서 지운 이전 완료 작업 id.
    pub(crate) superseded: Vec<String>,
}

impl EndingPersistence {
    fn new(
        ending: DownloadJob,
        outcome: EndingOutcome,
        fallback_error: Option<EngineError>,
    ) -> Self {
        Self {
            ending,
            outcome,
            fallback_error,
            superseded: Vec::new(),
        }
    }

    fn with_superseded(mut self, superseded: Vec<String>) -> Self {
        self.superseded = superseded;
        self
    }
}

/// busy 실패 뒤에는 더 시도하지 않고 슬롯을 메모리에서 비운다. 요청한 종료가
/// Completed였더라도 이제 Failed(storage_error)로 보여 준다.
fn release_after_busy(mut ending: DownloadJob, error: StorageWriteError) -> EndingPersistence {
    let error = error.into_engine_error();
    if ending.status == JobStatus::Completed {
        ending.status = JobStatus::Failed;
        ending.error = Some(error.clone());
        ending.output_folder = None;
        ending.output_archive = None;
    }
    EndingPersistence::new(ending, EndingOutcome::Nothing, Some(error))
}

/// 작업 종료를 영속화하고, busy가 아닌 쓰기 실패에는 단계적으로 폴백한다.
/// 완료 히스토리나 터미널 UPDATE를 거부하는 트리거처럼 첫 시도가 실패하면
/// 터미널 상태만 먼저 커밋하고, Completed를 저장할 수 없으면 Failed 상태로
/// 다시 시도한다.
///
/// 반환값은 메모리에 적용할 최종 종료 상태, 실제로 커밋된 내용을 나타내는
/// [`EndingOutcome`], 폴백을 일으킨 마지막 오류다. 이 함수는 로그를 남기지
/// 않으며 호출자가 outcome으로 로그 한 줄을 만든다.
///
/// busy 실패는 한 번의 5초 busy timeout 뒤 즉시 멈추고 나머지 폴백 시도를
/// 실행하지 않는다. 따라서 최악의 경우에도 작업 종료당 busy 대기는 한 번뿐이고
/// 네 번까지 반복되지 않는다.
pub(crate) fn persist_ending_with_fallback(
    conn: &mut Connection,
    db_path: &Path,
    requested_ending: &DownloadJob,
    claimed: &[DownloadJob],
    completed_at: OffsetDateTime,
) -> EndingPersistence {
    let requested_success = requested_ending.status == JobStatus::Completed;
    let mut ending = requested_ending.clone();
    let claims_requested = !claimed.is_empty();

    let first_error = match persist_job_ending(conn, db_path, &ending, claimed, completed_at) {
        Ok(superseded) => {
            return EndingPersistence::new(ending, EndingOutcome::EndingAndClaims, None)
                .with_superseded(superseded);
        }
        Err(error) => error,
    };
    if first_error.is_busy() {
        return release_after_busy(ending, first_error);
    }
    let first_error = first_error.into_engine_error();

    // 클레임 행(또는 히스토리 삽입)이 거부되어도 터미널 상태는 쓸 수 있을 수
    // 있다. 종료의 의미를 바꾸기 전에 터미널 상태만 먼저 커밋한다.
    let terminal_error = match persist_job_ending(conn, db_path, &ending, &[], completed_at) {
        Ok(superseded) => {
            if !claims_requested {
                return EndingPersistence::new(
                    ending,
                    EndingOutcome::EndingAndClaims,
                    Some(first_error),
                )
                .with_superseded(superseded);
            }
            return match persist_claimed_jobs_typed(conn, db_path, claimed) {
                Ok(()) => EndingPersistence::new(
                    ending,
                    EndingOutcome::EndingAndClaims,
                    Some(first_error),
                )
                .with_superseded(superseded),
                Err(claim_error) => EndingPersistence::new(
                    ending,
                    EndingOutcome::EndingOnly,
                    Some(claim_error.into_engine_error()),
                )
                .with_superseded(superseded),
            };
        }
        Err(error) => error,
    };
    if terminal_error.is_busy() {
        return release_after_busy(ending, terminal_error);
    }
    let terminal_error = terminal_error.into_engine_error();
    if !requested_success {
        return EndingPersistence::new(ending, EndingOutcome::Nothing, Some(terminal_error));
    }

    // 요청한 Completed 상태나 히스토리를 쓸 수 없으므로 이 작업은
    // Failed(storage_error)로 끝난다. 사용자에게 보여 준 상태와 같다.
    ending.status = JobStatus::Failed;
    ending.error = Some(terminal_error.clone());
    ending.output_folder = None;
    ending.output_archive = None;
    match persist_job_ending(conn, db_path, &ending, claimed, completed_at) {
        Ok(_) => EndingPersistence::new(
            ending,
            EndingOutcome::FailedInsteadOfCompletedAndClaims,
            Some(terminal_error),
        ),
        Err(error) if error.is_busy() => release_after_busy(ending, error),
        Err(error) => {
            let error = error.into_engine_error();
            match persist_job_ending(conn, db_path, &ending, &[], completed_at) {
                Ok(_) => EndingPersistence::new(
                    ending,
                    EndingOutcome::FailedInsteadOfCompletedOnly,
                    Some(error),
                ),
                Err(error) => EndingPersistence::new(
                    ending,
                    EndingOutcome::Nothing,
                    Some(error.into_engine_error()),
                ),
            }
        }
    }
}
struct RawHistoryRow {
    article_id: i64,
    title: String,
    source_url: String,
    output_folder: Option<String>,
    output_archive: Option<String>,
    slide_count: i64,
    completed_at: String,
}

fn corrupt_history_error(
    db_path: &Path,
    article_id: i64,
    detail: impl std::fmt::Display,
) -> EngineError {
    storage_error(format!(
        "The stored Completed History record for Article {article_id} in {} could not be read: {detail}",
        db_path.display()
    ))
    .with_path(db_path.to_string_lossy())
}

const HISTORY_COLUMNS: &str =
    "article_id, title, source_url, output_folder, output_archive, slide_count, completed_at";

fn read_history_matching(
    conn: &Connection,
    db_path: &Path,
    article_ids: Option<&[u64]>,
) -> Result<Vec<CompletedHistoryRecord>, EngineError> {
    let filter = match article_ids {
        Some(article_ids) => {
            // id는 i64 정수로 확인한 값만 숫자 리터럴로 넣는다.
            let ids = article_ids
                .iter()
                .filter_map(|id| i64::try_from(*id).ok())
                .map(|id| id.to_string())
                .collect::<Vec<_>>()
                .join(",");
            if ids.is_empty() {
                return Ok(Vec::new());
            }
            format!(" WHERE article_id IN ({ids})")
        }
        None => String::new(),
    };
    let sql =
        format!("SELECT {HISTORY_COLUMNS} FROM completed_history{filter} ORDER BY article_id");
    let mut statement = conn
        .prepare(&sql)
        .map_err(|error| path_error(db_path, "read Completed History from", error))?;
    let rows = statement
        .query_map([], |row| {
            Ok(RawHistoryRow {
                article_id: row.get(0)?,
                title: row.get(1)?,
                source_url: row.get(2)?,
                output_folder: row.get(3)?,
                output_archive: row.get(4)?,
                slide_count: row.get(5)?,
                completed_at: row.get(6)?,
            })
        })
        .map_err(|error| path_error(db_path, "read Completed History from", error))?;
    let mut records = Vec::new();
    for row in rows {
        let raw = row
            .map_err(|error| path_error(db_path, "read a Completed History record from", error))?;
        let article_id = u64::try_from(raw.article_id).map_err(|_| {
            corrupt_history_error(db_path, raw.article_id, "the Article id is negative")
        })?;
        let source_url = Url::parse(&raw.source_url).map_err(|error| {
            corrupt_history_error(
                db_path,
                raw.article_id,
                format!("the source URL is invalid: {error}"),
            )
        })?;
        let slide_count = u32::try_from(raw.slide_count).map_err(|_| {
            corrupt_history_error(db_path, raw.article_id, "the Slide count is invalid")
        })?;
        let completed_at = OffsetDateTime::parse(&raw.completed_at, &Rfc3339).map_err(|error| {
            corrupt_history_error(
                db_path,
                raw.article_id,
                format!("the completion time is invalid: {error}"),
            )
        })?;
        if raw.output_folder.is_none() && raw.output_archive.is_none() {
            return Err(corrupt_history_error(
                db_path,
                raw.article_id,
                "the record has neither an output folder nor an output archive",
            ));
        }
        records.push(CompletedHistoryRecord {
            article_id,
            title: raw.title,
            source_url,
            output_folder: raw.output_folder.map(PathBuf::from),
            output_archive: raw.output_archive.map(PathBuf::from),
            slide_count,
            completed_at: completed_at.to_offset(time::UtcOffset::UTC),
        });
    }
    Ok(records)
}

/// **Completed History** 기록을 모두 Article id 순서로 읽는다.
pub(crate) fn read_completed_history(
    conn: &Connection,
    db_path: &Path,
) -> Result<Vec<CompletedHistoryRecord>, EngineError> {
    read_history_matching(conn, db_path, None)
}

/// 주어진 Article들의 **Completed History** 기록만 읽는다.
pub(crate) fn read_completed_history_for_articles(
    conn: &Connection,
    db_path: &Path,
    article_ids: &[u64],
) -> Result<Vec<CompletedHistoryRecord>, EngineError> {
    read_history_matching(conn, db_path, Some(article_ids))
}

/// Download Job 행 하나를 지운다. `job_slides`는 외래 키 연쇄 삭제로 함께 지워진다.
pub(crate) fn delete_job_row(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
) -> Result<(), EngineError> {
    let changed = conn
        .execute("DELETE FROM jobs WHERE id = ?1", [job_id])
        .map_err(|error| path_error(db_path, "delete a Download Job from", error))?;
    if changed != 1 {
        return Err(storage_error(format!(
            "Download Job {job_id} was not found in the database at {}.",
            db_path.display()
        ))
        .with_path(db_path.to_string_lossy()));
    }
    Ok(())
}

/// 결과물을 휴지통으로 보낸 뒤 그 종류의 저장 위치만 비운다.
pub(crate) fn clear_job_output_field(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    folder: bool,
) -> Result<(), EngineError> {
    let sql = if folder {
        "UPDATE jobs SET output_folder = NULL WHERE id = ?1"
    } else {
        "UPDATE jobs SET output_archive = NULL WHERE id = ?1"
    };
    let changed = conn
        .execute(sql, [job_id])
        .map_err(|error| path_error(db_path, "clear a saved location of", error))?;
    if changed != 1 {
        return Err(storage_error(format!(
            "Download Job {job_id} was not found in the database at {}.",
            db_path.display()
        ))
        .with_path(db_path.to_string_lossy()));
    }
    Ok(())
}

/// **Completed History** 전체를 지운다. 작업 목록과 파일은 건드리지 않는다.
pub(crate) fn clear_completed_history(
    conn: &Connection,
    db_path: &Path,
) -> Result<(), EngineError> {
    conn.execute("DELETE FROM completed_history", [])
        .map_err(|error| path_error(db_path, "clear Completed History in", error))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use rusqlite::Connection;
    use tempfile::tempdir;

    use super::*;
    use crate::error::ErrorCode;

    fn table_names(conn: &Connection) -> Vec<String> {
        let mut statement = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .expect("query sqlite_master");
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .expect("map table names");
        rows.map(|name| name.expect("table name")).collect()
    }

    #[test]
    fn bundled_sqlite_meets_the_minimum_version() {
        assert!(
            rusqlite::version_number() >= MINIMUM_SQLITE_VERSION_NUMBER,
            "bundled SQLite {} is older than {MINIMUM_SQLITE_VERSION}",
            rusqlite::version()
        );
        assert!(assert_sqlite_version(Path::new("probe.db")).is_ok());
    }

    #[test]
    fn creates_a_migrated_wal_database_directly_under_the_data_root() {
        let temp = tempdir().expect("tempdir");
        let data_root = temp.path().join("data");
        assert!(
            !data_root.exists(),
            "the database open creates the data root"
        );

        let database = Database::open(&data_root).expect("open database");
        assert_eq!(database.path(), data_root.join(DATABASE_FILE_NAME));
        assert_eq!(database.path(), database_path(&data_root));
        assert!(database.path().is_file());

        let conn = database.lock();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("schema version");
        assert_eq!(version, i64::from(CURRENT_SCHEMA_VERSION));
        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal mode");
        assert_eq!(
            journal_mode.to_ascii_lowercase(),
            "wal",
            "a database on a local disk must use WAL"
        );
        let foreign_keys: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |row| row.get(0))
            .expect("foreign keys pragma");
        assert_eq!(foreign_keys, 1, "foreign keys must be on");
        let busy_timeout: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .expect("busy timeout pragma");
        assert_eq!(busy_timeout, 5000, "busy timeout must be 5 seconds");

        let tables = table_names(&conn);
        assert_eq!(
            tables,
            vec![
                "completed_history",
                "job_slides",
                "jobs",
                "pending_cleanup",
                "settings",
                "sqlite_sequence"
            ]
        );
    }

    #[test]
    fn reopening_keeps_the_schema_and_data_without_rerunning_migrations() {
        let temp = tempdir().expect("tempdir");
        let data_root = temp.path().join("data");
        {
            let database = Database::open(&data_root).expect("open database");
            let conn = database.lock();
            conn.execute(
                "INSERT INTO settings (id, download_root) VALUES (1, ?1)",
                [r"C:\saved"],
            )
            .expect("insert setting");
        }
        let database = Database::open(&data_root).expect("reopen database");
        let conn = database.lock();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("schema version");
        assert_eq!(version, i64::from(CURRENT_SCHEMA_VERSION));
        let saved: String = conn
            .query_row(
                "SELECT download_root FROM settings WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .expect("saved setting survived reopening");
        assert_eq!(saved, r"C:\saved");
        assert_eq!(
            table_names(&conn),
            vec![
                "completed_history",
                "job_slides",
                "jobs",
                "pending_cleanup",
                "settings",
                "sqlite_sequence"
            ]
        );
    }

    #[test]
    fn refuses_a_newer_schema_version_that_exists_only_in_the_wal_without_modifying_files() {
        let temp = tempdir().expect("tempdir");
        let data_root = temp.path().join("data");
        let database = Database::open(&data_root).expect("open database");
        let path = database.path().to_path_buf();
        drop(database);

        // Simulate a newer build that committed its migration only to the WAL
        // and left it uncheckpointed. Keeping the writer connection open keeps
        // the committed frame in -wal (the same on-disk shape a crash leaves).
        let writer = Connection::open(&path).expect("newer writer connection");
        writer
            .execute_batch(&format!(
                "PRAGMA wal_autocheckpoint = 0;
                 CREATE TABLE future_only (id INTEGER PRIMARY KEY);
                 PRAGMA user_version = {};",
                CURRENT_SCHEMA_VERSION + 1
            ))
            .expect("write a newer schema into the WAL");
        let header = fs::read(&path).expect("read main header");
        let header_version = i32::from_be_bytes([header[60], header[61], header[62], header[63]]);
        assert_eq!(
            header_version, CURRENT_SCHEMA_VERSION as i32,
            "the main header must still look old while the newer version lives only in WAL"
        );
        let wal_path = sidecar_path(&path, "-wal");
        let shm_path = sidecar_path(&path, "-shm");
        assert!(
            fs::metadata(&wal_path).expect("wal metadata").len() > 0,
            "the test needs a non-empty WAL"
        );
        let database_before = fs::read(&path).expect("read main database");
        let wal_before = fs::read(&wal_path).expect("read WAL");
        let shm_before = fs::read(&shm_path).expect("read shared-memory file");

        let error = match Database::open(&data_root) {
            Ok(_) => panic!("a newer schema version committed only to WAL must be refused"),
            Err(error) => error,
        };
        assert_eq!(error.code, ErrorCode::StorageError);
        let lower = error.message.to_lowercase();
        assert!(
            lower.contains("newer") && lower.contains("schema version"),
            "{}",
            error.message
        );
        assert_eq!(
            fs::read(&path).expect("read main database after refusal"),
            database_before,
            "refusal must not recover or checkpoint the database into the main file"
        );
        assert_eq!(
            fs::read(&wal_path).expect("read WAL after refusal"),
            wal_before,
            "refusal must not modify or remove the pending WAL"
        );
        assert_eq!(
            fs::read(&shm_path).expect("read shared-memory file after refusal"),
            shm_before,
            "refusal must not modify the shared-memory sidecar"
        );
        drop(writer);
    }

    #[test]
    fn local_paths_use_wal_and_unc_and_remote_drive_paths_use_delete() {
        let fixed = |_: char| Some(3u32);
        let remote = |_: char| Some(4u32);
        let unknown = |_: char| None;

        let local_temp = tempdir().expect("tempdir");
        assert_eq!(
            journal_mode_for_data_root(local_temp.path()),
            JournalMode::Wal,
            "a temporary directory on a local disk uses WAL"
        );

        for unc in [
            r"\\server\share\data",
            r"\\server\share",
            r"\\?\UNC\server\share\data",
            "//server/share/data",
        ] {
            assert_eq!(
                journal_mode_for_data_root(Path::new(unc)),
                JournalMode::Delete,
                "{unc} is a UNC network path"
            );
        }

        assert!(
            is_network_path_with(Path::new(r"Z:\data"), remote),
            "a mapped network drive is remote"
        );
        assert!(
            !is_network_path_with(Path::new(r"c:\data"), fixed),
            "a local drive is not remote"
        );
        assert!(
            is_network_path_with(Path::new(r"\\?\Z:\data"), remote),
            "an extended-path form of a mapped network drive is remote"
        );
        assert!(
            !is_network_path_with(Path::new(r"\\?\C:\data"), fixed),
            "an extended local path is not remote"
        );
        assert!(
            !is_network_path_with(Path::new(r"Z:\data"), unknown),
            "an unclassifiable drive is treated as local"
        );
        assert!(
            !is_network_path_with(Path::new(r"data\relative"), remote),
            "a relative path is not classified as a network path"
        );
    }

    #[test]
    fn the_delete_journal_mode_pragma_is_applied_for_network_filesystems() {
        let temp = tempdir().expect("tempdir");
        let path = temp.path().join("delete-mode.db");
        let conn = Connection::open(&path).expect("open raw connection");
        apply_journal_mode(&conn, JournalMode::Delete, &path).expect("switch to DELETE");
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal mode");
        assert_eq!(mode.to_ascii_lowercase(), "delete");

        apply_journal_mode(&conn, JournalMode::Wal, &path).expect("switch to WAL");
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .expect("journal mode");
        assert_eq!(mode.to_ascii_lowercase(), "wal");
    }

    #[test]
    fn pending_wal_metadata_errors_other_than_not_found_are_reported() {
        let temp = tempdir().expect("tempdir");
        let missing = temp.path().join(DATABASE_FILE_NAME);
        assert_eq!(
            schema_version_from_pending_wal(&missing).expect("missing WAL is not an error"),
            None
        );
        fs::write(sidecar_path(&missing, "-wal"), b"").expect("write an empty WAL");
        assert_eq!(
            schema_version_from_pending_wal(&missing).expect("empty WAL is not an error"),
            None
        );

        let invalid = PathBuf::from("bad\0wal-path").join(DATABASE_FILE_NAME);
        let error = schema_version_from_pending_wal(&invalid)
            .expect_err("metadata errors other than NotFound must not look like no WAL");
        assert_eq!(error.code, ErrorCode::StorageError);
    }

    #[test]
    fn schema_five_keeps_rows_slide_references_and_autoincrement_and_allows_new_statuses() {
        let temp = tempdir().expect("tempdir");
        let data_root = temp.path().join("data");
        fs::create_dir_all(&data_root).expect("create data root");
        let path = database_path(&data_root);
        {
            let connection = Connection::open(&path).expect("open raw schema 4 connection");
            for migration in [MIGRATION_1, MIGRATION_2, MIGRATION_3, MIGRATION_4] {
                connection
                    .execute_batch(migration)
                    .expect("apply an old migration");
            }
            connection
                .execute_batch("PRAGMA user_version = 4;")
                .expect("mark schema 4");
            connection
                .execute(
                    "INSERT INTO settings (id, download_root, metadata_sidecars, output_template)
                     VALUES (1, ?1, 0, '[{artist}] {title} ({id})')",
                    [r"C:\saved"],
                )
                .expect("insert settings");
            connection
                .execute(
                    "INSERT INTO completed_history
                         (article_id, title, source_url, output_folder, slide_count, completed_at)
                     VALUES (1, 'Kept', 'https://hentaipaw.com/articles/1', ?1, 2,
                             '2026-01-02T03:04:05Z')",
                    [r"C:\saved\1"],
                )
                .expect("insert history");
            connection
                .execute(
                    "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                        progress_total, metadata_json, output_folder, error_json,
                                        download_root, staging_folder, final_folder,
                                        metadata_sidecars, output_template)
                     VALUES ('job-1', 1, 'https://hentaipaw.com/articles/1', 'completed', 2, 2,
                             NULL, ?1, NULL, ?2, NULL, NULL, 0, '{id}')",
                    [r"C:\saved\1", r"C:\saved"],
                )
                .expect("insert completed job");
            connection
                .execute(
                    "INSERT INTO jobs (id, article_id, source_url, status, progress_completed,
                                        progress_total, metadata_json, output_folder, error_json,
                                        download_root, staging_folder, final_folder,
                                        metadata_sidecars, output_template)
                     VALUES ('job-2', 2, 'https://hentaipaw.com/articles/2', 'downloading', 1, 3,
                             NULL, NULL, NULL, ?1, ?2, NULL, 1, 'legacy')",
                    [r"C:\saved", r"C:\saved\.hentaipaw-staging\job-2-x"],
                )
                .expect("insert unfinished job");
            connection
                .execute(
                    "INSERT INTO job_slides (job_id, slide_index, url, filename, byte_count, crc32)
                     VALUES ('job-2', 1, 'https://cdn.example/1.webp', '001.webp', 3, 7),
                            ('job-2', 2, 'https://cdn.example/2.webp', '002.webp', NULL, NULL)",
                    [],
                )
                .expect("insert Slide rows");
        }

        let database = Database::open(&data_root).expect("open and migrate schema 4 database");
        let connection = database.lock();
        let version: i64 = connection
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .expect("read schema version");
        assert_eq!(version, i64::from(CURRENT_SCHEMA_VERSION));
        let statuses: Vec<(String, String, String)> = connection
            .prepare("SELECT id, status, output_template FROM jobs ORDER BY seq")
            .expect("prepare jobs query")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .expect("query jobs")
            .map(|row| row.expect("job row"))
            .collect();
        assert_eq!(
            statuses,
            vec![
                (
                    "job-1".to_string(),
                    "completed".to_string(),
                    "{id}".to_string()
                ),
                (
                    "job-2".to_string(),
                    "downloading".to_string(),
                    "legacy".to_string()
                ),
            ],
            "기존 작업 행과 템플릿이 그대로 남아야 한다"
        );
        let slides: Vec<(String, i64, Option<i64>, Option<i64>)> = connection
            .prepare(
                "SELECT filename, slide_index, byte_count, crc32
                 FROM job_slides WHERE job_id = 'job-2' ORDER BY slide_index",
            )
            .expect("prepare slides query")
            .query_map([], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .expect("query slides")
            .map(|row| row.expect("slide row"))
            .collect();
        assert_eq!(
            slides,
            vec![
                ("001.webp".to_string(), 1, Some(3), Some(7)),
                ("002.webp".to_string(), 2, None, None),
            ]
        );
        let history: (String, i64) = connection
            .query_row(
                "SELECT title, slide_count FROM completed_history WHERE article_id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("read preserved history");
        assert_eq!(history, ("Kept".to_string(), 2));
        let settings: (String, bool, String) = connection
            .query_row(
                "SELECT download_root, metadata_sidecars, output_template FROM settings WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("read preserved settings");
        assert_eq!(
            settings,
            (
                r"C:\saved".to_string(),
                false,
                "[{artist}] {title} ({id})".to_string()
            )
        );

        // 새 상태를 저장할 수 있고 id는 기존 seq 뒤로 이어진다.
        connection
            .execute(
                "INSERT INTO jobs (id, article_id, source_url, status, download_root)
                 VALUES ('job-3', 3, 'https://hentaipaw.com/articles/3', 'paused', ?1),
                        ('job-4', 4, 'https://hentaipaw.com/articles/4', 'cancelled', ?1)",
                [r"C:\saved"],
            )
            .expect("insert paused and cancelled rows");
        let next_seq: i64 = connection
            .query_row("SELECT seq FROM jobs WHERE id = 'job-3'", [], |row| {
                row.get(0)
            })
            .expect("read the next seq");
        assert_eq!(
            next_seq, 3,
            "AUTOINCREMENT must continue past copied seq values"
        );
        connection
            .execute(
                "UPDATE jobs SET status = 'cancelled' WHERE id = 'job-2'",
                [],
            )
            .expect("update status to a newly allowed value");

        // 외래 키 연쇄 삭제와 인덱스가 보존되어야 한다.
        let indexes: Vec<String> = connection
            .prepare("PRAGMA index_list('jobs')")
            .expect("prepare index list")
            .query_map([], |row| row.get::<_, String>(1))
            .expect("query indexes")
            .map(|row| row.expect("index name"))
            .collect();
        assert!(
            indexes.contains(&"jobs_article_id".to_string()),
            "{indexes:?}"
        );
        connection
            .execute("DELETE FROM jobs WHERE id = 'job-2'", [])
            .expect("delete parent row");
        let remaining: i64 = connection
            .query_row(
                "SELECT COUNT(*) FROM job_slides WHERE job_id = 'job-2'",
                [],
                |row| row.get(0),
            )
            .expect("count remaining slides");
        assert_eq!(remaining, 0, "ON DELETE CASCADE must survive the rebuild");
        assert!(
            connection
                .execute(
                    "INSERT INTO job_slides (job_id, slide_index, url, filename)
                     VALUES ('missing-job', 1, 'https://cdn.example/1.webp', '001.webp')",
                    [],
                )
                .is_err(),
            "the rebuilt job_slides must still reference jobs(id)"
        );
    }

    #[test]
    fn terminal_staging_cleanups_group_terminal_jobs_by_download_root() {
        let temp = tempdir().expect("tempdir");
        let download_root = temp.path().join("downloads");
        let other_root = temp.path().join("other-downloads");
        let staging_parent = download_root.join(".hentaipaw-staging");
        let other_parent = other_root.join(".hentaipaw-staging");
        let present = staging_parent.join("job-present-1");
        let cancelled = staging_parent.join("job-cancelled-1");
        let missing = staging_parent.join("job-missing-1");
        let failed = staging_parent.join("job-failed-1");
        let other = other_parent.join("job-other-1");
        // 존재 확인은 백그라운드 정리 몫이므로 저장소는 디스크를 보지 않는다.
        // 그래서 `missing`과 `other` 폴더는 만들지 않는다.

        let database = Database::open(&temp.path().join("data")).expect("open database");
        let connection = database.lock();
        for (job_id, status, download_root, staging) in [
            (
                "job-present",
                "completed",
                download_root.as_path(),
                Some(present.to_string_lossy().into_owned()),
            ),
            (
                "job-cancelled",
                "cancelled",
                download_root.as_path(),
                Some(cancelled.to_string_lossy().into_owned()),
            ),
            (
                "job-missing",
                "completed",
                download_root.as_path(),
                Some(missing.to_string_lossy().into_owned()),
            ),
            (
                "job-failed",
                "failed",
                download_root.as_path(),
                Some(failed.to_string_lossy().into_owned()),
            ),
            ("job-no-staging", "completed", download_root.as_path(), None),
            (
                "job-other",
                "cancelled",
                other_root.as_path(),
                Some(other.to_string_lossy().into_owned()),
            ),
        ] {
            connection
                .execute(
                    "INSERT INTO jobs
                         (id, article_id, source_url, status, download_root, staging_folder)
                     VALUES (?1, 1, 'https://hentaipaw.com/articles/1', ?2, ?3, ?4)",
                    rusqlite::params![job_id, status, download_root.to_string_lossy(), staging],
                )
                .expect("insert job row");
        }
        for (job_id, filenames) in [
            (
                "job-present",
                vec!["001.webp", "../escape.webp", r"dir\002.webp"],
            ),
            ("job-cancelled", vec!["003.webp"]),
            ("job-missing", vec!["001.webp"]),
            ("job-failed", vec!["001.webp"]),
            ("job-other", vec!["004.webp"]),
        ] {
            for (position, filename) in filenames.into_iter().enumerate() {
                connection
                    .execute(
                        "INSERT INTO job_slides (job_id, slide_index, url, filename)
                         VALUES (?1, ?2, 'https://cdn.example/1.webp', ?3)",
                        rusqlite::params![job_id, position as i64 + 1, filename],
                    )
                    .expect("insert Slide row");
            }
        }

        let cleanups = terminal_staging_cleanups(&connection, database.path())
            .expect("read terminal staging cleanups");
        assert_eq!(cleanups.len(), 2, "one cleanup per download root");
        let first = &cleanups[0];
        assert_eq!(first.download_root, download_root);
        assert_eq!(
            first
                .plans
                .iter()
                .map(|plan| plan.staging.path().to_path_buf())
                .collect::<Vec<_>>(),
            vec![present, cancelled, missing],
            "completed and cancelled jobs are planned without checking the disk, and failed jobs are excluded"
        );
        assert_eq!(
            first.plans[0].slide_filenames,
            vec!["001.webp"],
            "unsafe recorded filenames must not become cleanup targets"
        );
        assert_eq!(first.plans[1].slide_filenames, vec!["003.webp"]);
        assert_eq!(cleanups[1].download_root, other_root);
        assert_eq!(
            cleanups[1]
                .plans
                .iter()
                .map(|plan| plan.staging.path().to_path_buf())
                .collect::<Vec<_>>(),
            vec![other]
        );
    }
}
