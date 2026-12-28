//! #12: 완료된 결과물을 새 사본으로 안전하게 교체하기 위한 계획·파일 이동·되돌리기.
//!
//! 이 모듈은 DB를 모른다. 어떤 경로를 백업할지와, 이미 기록된 백업을 어떻게
//! 이동·복원·삭제하는지만 다룬다. DB 기록과 한 트랜잭션의 경계는
//! `storage.rs`, 호출 순서와 시작 복구는 `engine.rs`가 맡는다.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::archive::{self, ArchiveEntry, ArchiveMatch};
use crate::error::{EngineError, ErrorCode};
use crate::model::{ArticleMetadata, CompletedHistoryRecord, OutputMode};
use crate::naming;
use crate::sidecar;
use crate::staging::{self, SlideRecord};

/// 교체 전에 옮겨 둔 이전 결과물의 백업 위치. 없는 쪽은 `None`이다.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ReplacementBackups {
    pub(crate) folder: Option<PathBuf>,
    pub(crate) archive: Option<PathBuf>,
}

impl ReplacementBackups {
    pub(crate) fn is_empty(&self) -> bool {
        self.folder.is_none() && self.archive.is_none()
    }
}

/// 새 결과물을 놓을 이름과, 그 이름에서 옮겨 둘 이전 결과물의 백업.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReplacementPlan {
    pub(crate) target: PathBuf,
    pub(crate) backups: ReplacementBackups,
}

/// 되돌리기나 백업 정리가 끝나지 않은 이유와 남아 있는 기록된 백업 경로.
#[derive(Debug)]
pub(crate) struct BackupOperationFailure {
    pub(crate) leftovers: Vec<PathBuf>,
    pub(crate) detail: String,
}

impl BackupOperationFailure {
    fn new(errors: Vec<String>, leftovers: Vec<PathBuf>) -> Self {
        Self {
            leftovers,
            detail: errors.join("; "),
        }
    }
}

/// 교체 뒤 되돌릴 때 새 결과물이 정말 이 작업의 것인지 확인하는 데 쓰는 기대값.
pub(crate) struct RollbackContext<'a> {
    pub(crate) job_id: &'a str,
    pub(crate) target: &'a Path,
    pub(crate) mode: OutputMode,
    pub(crate) slides: &'a [SlideRecord],
    pub(crate) sidecars: &'a [(String, Vec<u8>)],
    pub(crate) archive_entries: &'a [ArchiveEntry],
}

fn io_error_at(message: impl Into<String>, path: &Path) -> EngineError {
    EngineError::new(ErrorCode::IoError, message).with_path(path.to_string_lossy())
}

fn inspect(path: &Path, label: &str) -> Result<Option<fs::Metadata>, EngineError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error_at(
            format!("Could not inspect the {label} {}: {error}", path.display()),
            path,
        )),
    }
}

fn is_link(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// 기록된 백업 경로가 이 작업과 최종 이름에 대한 이 앱의 백업 이름인지 확인한다.
pub(crate) fn backups_match_target(
    target: &Path,
    job_id: &str,
    backups: &ReplacementBackups,
) -> bool {
    let folder_matches = backups.folder.as_deref().is_none_or(|backup| {
        naming::path_key(backup) == naming::path_key(&naming::backup_folder_path(target, job_id))
    });
    let archive_matches = backups.archive.as_deref().is_none_or(|backup| {
        naming::path_key(backup) == naming::path_key(&naming::backup_archive_path(target, job_id))
    });
    folder_matches && archive_matches
}

/// 새 작업의 설정으로 정한 기본 이름이 이 Article의 이전 결과물과 겹칠 때만
/// 교체 계획을 만든다.
///
/// 이전 결과물의 종류(폴더/`.cbz`) 중 새 작업이 만드는 경로만 본다. 폴더에
/// 앱이 만든 **Slide**와 **Metadata Sidecar** 말고 다른 파일·하위 폴더가
/// 있거나 Slide 수가 기록과 다르면, 연결이면, 다른 Article의 완료 기록도 그
/// 경로를 가리키면 교체하지 않는다. 둘 다 만드는 형식은 한쪽이라도 교체할 수
/// 없으면 둘 다 교체하지 않는다. 이 경우 호출자는 지금의 이름 겹침 규칙으로
/// 다음 이름을 고른다.
pub(crate) fn plan_replacement(
    download_root: &Path,
    template: &str,
    metadata: &ArticleMetadata,
    mode: OutputMode,
    job_id: &str,
    history: &[CompletedHistoryRecord],
) -> Result<Option<ReplacementPlan>, EngineError> {
    let Some(old_record) = history
        .iter()
        .find(|record| record.article_id == metadata.article_id)
    else {
        return Ok(None);
    };
    let recorded_folder = old_record.output_folder.as_deref();
    let recorded_archive_base = old_record.output_archive.as_deref().and_then(archive_base);
    let mut target = None;
    if mode.writes_folder() {
        if let Some(folder) = recorded_folder {
            if naming::recorded_final_folder_is_owned(download_root, template, metadata, folder)? {
                target = Some(folder.to_path_buf());
            }
        }
    }
    if target.is_none() && mode.writes_archive() {
        if let Some(base) = recorded_archive_base.as_deref() {
            if naming::recorded_final_folder_is_owned(download_root, template, metadata, base)? {
                target = Some(base.to_path_buf());
            }
        }
    }
    let Some(target) = target else {
        return Ok(None);
    };
    let folder_target = mode.writes_folder().then(|| target.clone());
    let archive_target = mode.writes_archive().then(|| naming::archive_path(&target));

    let old_folder_matches = folder_target.as_ref().is_some_and(|target| {
        recorded_folder.is_some_and(|old| naming::path_key(old) == naming::path_key(target))
    });
    let old_archive_matches = archive_target.as_ref().is_some_and(|target| {
        old_record
            .output_archive
            .as_ref()
            .is_some_and(|old| naming::path_key(old) == naming::path_key(target))
    });
    if !old_folder_matches && !old_archive_matches {
        return Ok(None);
    }

    let targets = [folder_target.as_deref(), archive_target.as_deref()];
    let conflicts_with_other_history = history.iter().any(|other| {
        if other.article_id == metadata.article_id {
            return false;
        }
        [
            other.output_folder.as_deref(),
            other.output_archive.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|other_path| {
            targets
                .into_iter()
                .flatten()
                .any(|target| naming::path_key(other_path) == naming::path_key(target))
        })
    });
    if conflicts_with_other_history {
        return Ok(None);
    }

    let mut backups = ReplacementBackups::default();
    let backup_budget_fits = naming::replacement_backup_paths_fit(&target, job_id);
    if let Some(folder) = &folder_target {
        if inspect(folder, "old output folder")?.is_some() {
            if !old_folder_matches || !old_folder_replaceable(folder, old_record.slide_count)? {
                return Ok(None);
            }
            if !backup_budget_fits {
                return Ok(None);
            }
            let backup = naming::backup_folder_path(folder, job_id);
            if inspect(&backup, "replacement folder backup")?.is_some() {
                return Ok(None);
            }
            backups.folder = Some(backup);
        }
    }
    if let Some(archive) = &archive_target {
        if let Some(metadata) = inspect(archive, "old output archive")? {
            if !old_archive_matches || is_link(&metadata) || !metadata.is_file() {
                return Ok(None);
            }
            if !backup_budget_fits {
                return Ok(None);
            }
            let backup = naming::backup_archive_path(&target, job_id);
            if inspect(&backup, "replacement archive backup")?.is_some() {
                return Ok(None);
            }
            backups.archive = Some(backup);
        }
    }
    Ok(Some(ReplacementPlan { target, backups }))
}

/// 기록된 `.cbz` 경로에서 같은 이름의 폴더 기준 경로를 구한다.
fn archive_base(archive: &Path) -> Option<PathBuf> {
    let name = archive.file_name()?.to_str()?.strip_suffix(".cbz")?;
    Some(archive.with_file_name(name))
}

/// 이전 결과물 폴더가 이 앱이 만든 **Slide**와 **Metadata Sidecar**만
/// 기록된 수만큼 갖고 있는지 본다. 파일 내용은 비교하지 않는다.
fn old_folder_replaceable(folder: &Path, slide_count: u32) -> Result<bool, EngineError> {
    let metadata = inspect(folder, "old output folder")?;
    let Some(metadata) = metadata else {
        return Ok(false);
    };
    if is_link(&metadata) || !metadata.is_dir() {
        return Ok(false);
    }
    let width = slide_count.to_string().len().max(3);
    let mut seen = HashSet::new();
    let mut slide_files = 0u32;
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) => {
            return Err(io_error_at(
                format!(
                    "Could not read the old output folder {}: {error}",
                    folder.display()
                ),
                folder,
            ));
        }
    };
    for entry in entries {
        let entry = entry.map_err(|error| {
            io_error_at(
                format!(
                    "Could not read an entry in the old output folder {}: {error}",
                    folder.display()
                ),
                folder,
            )
        })?;
        let file_type = entry.file_type().map_err(|error| {
            let path = entry.path();
            io_error_at(
                format!(
                    "Could not inspect the old output entry {}: {error}",
                    path.display()
                ),
                &path,
            )
        })?;
        if !file_type.is_file() {
            return Ok(false);
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Ok(false);
        };
        if name == sidecar::COMIC_INFO_XML || name == sidecar::INFO_JSON {
            continue;
        }
        let Some(index) = slide_index_from_name(name, width, slide_count) else {
            return Ok(false);
        };
        if !seen.insert(index) {
            return Ok(false);
        }
        slide_files += 1;
    }
    Ok(slide_files == slide_count && seen.len() == slide_count as usize)
}

fn slide_index_from_name(name: &str, width: usize, slide_count: u32) -> Option<u32> {
    let (stem, extension) = name.rsplit_once('.')?;
    if stem.len() != width
        || stem.is_empty()
        || !stem.bytes().all(|byte| byte.is_ascii_digit())
        || extension.is_empty()
        || extension.len() > 10
        || !extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        return None;
    }
    let index: u32 = stem.parse().ok()?;
    (1..=slide_count).contains(&index).then_some(index)
}

/// 이전 결과물 중 존재하는 쪽을 모두 먼저 백업 이름으로 옮긴다.
///
/// 백업이 이미 있으면 그 작업이 앞서 옮긴 것으로 보고 건너뛴다. 그래서 어느
/// 이동 뒤에 멈춰도 다시 부르면 나머지만 이어서 할 수 있다.
pub(crate) fn take_old_outputs(
    target: &Path,
    job_id: &str,
    backups: &ReplacementBackups,
) -> Result<(), EngineError> {
    if !backups_match_target(target, job_id, backups) {
        return Err(io_error_at(
            format!(
                "The recorded replacement backups for {} do not belong to this target.",
                target.display()
            ),
            target,
        ));
    }
    if let Some(backup) = &backups.folder {
        ensure_backed_up(target, backup, true)?;
    }
    if let Some(backup) = &backups.archive {
        ensure_backed_up(&naming::archive_path(target), backup, false)?;
    }
    Ok(())
}

fn ensure_backed_up(source: &Path, backup: &Path, is_folder: bool) -> Result<(), EngineError> {
    if let Some(metadata) = inspect(backup, "replacement backup")? {
        validate_backup_type(backup, &metadata, is_folder)?;
        return Ok(());
    }
    let Some(source_metadata) = inspect(source, "old output")? else {
        return Ok(());
    };
    if is_link(&source_metadata) {
        return Err(io_error_at(
            format!(
                "The old output {} is a symbolic link or junction and will not be moved.",
                source.display()
            ),
            source,
        ));
    }
    if (is_folder && !source_metadata.is_dir()) || (!is_folder && !source_metadata.is_file()) {
        return Err(io_error_at(
            format!(
                "The old output {} does not have the expected file type for replacement.",
                source.display()
            ),
            source,
        ));
    }
    match staging::move_no_replace(source, backup)? {
        staging::MoveNoReplace::Moved => Ok(()),
        staging::MoveNoReplace::TargetExists => Err(io_error_at(
            format!(
                "Could not back up the old output {} to {} because the backup name already exists.",
                source.display(),
                backup.display()
            ),
            backup,
        )),
    }
}

fn validate_backup_type(
    backup: &Path,
    metadata: &fs::Metadata,
    is_folder: bool,
) -> Result<(), EngineError> {
    if is_link(metadata) || (is_folder && !metadata.is_dir()) || (!is_folder && !metadata.is_file())
    {
        return Err(io_error_at(
            format!(
                "The recorded replacement backup {} is not the expected non-link {}.",
                backup.display(),
                if is_folder { "folder" } else { "file" }
            ),
            backup,
        ));
    }
    Ok(())
}

fn path_exists(path: &Path, label: &str) -> Result<bool, EngineError> {
    Ok(inspect(path, label)?.is_some())
}

fn expected_folder_entries<'a>(
    slides: &'a [SlideRecord],
    sidecars: &'a [(String, Vec<u8>)],
) -> (HashSet<&'a str>, HashMap<&'a str, &'a [u8]>) {
    let mut names = HashSet::with_capacity(slides.len() + sidecars.len());
    for slide in slides {
        names.insert(slide.filename.as_str());
    }
    let mut sidecar_bytes = HashMap::with_capacity(sidecars.len());
    for (name, bytes) in sidecars {
        names.insert(name.as_str());
        sidecar_bytes.insert(name.as_str(), bytes.as_slice());
    }
    (names, sidecar_bytes)
}

/// 대상 폴더가 이 작업이 방금 만든 새 결과물과 정확히 같은지 본다.
fn new_folder_matches(
    folder: &Path,
    slides: &[SlideRecord],
    sidecars: &[(String, Vec<u8>)],
) -> Result<bool, EngineError> {
    let Some(metadata) = inspect(folder, "new output folder")? else {
        return Ok(false);
    };
    if is_link(&metadata) || !metadata.is_dir() {
        return Ok(false);
    }
    if !staging::final_folder_matches(folder, slides)? {
        return Ok(false);
    }
    let (expected_names, sidecar_bytes) = expected_folder_entries(slides, sidecars);
    let entries = fs::read_dir(folder).map_err(|error| {
        io_error_at(
            format!(
                "Could not read the new output folder {}: {error}",
                folder.display()
            ),
            folder,
        )
    })?;
    let mut count = 0usize;
    for entry in entries {
        let entry = entry.map_err(|error| {
            io_error_at(
                format!("Could not read an entry in {}: {error}", folder.display()),
                folder,
            )
        })?;
        let file_type = entry.file_type().map_err(|error| {
            let path = entry.path();
            io_error_at(
                format!("Could not inspect {}: {error}", path.display()),
                &path,
            )
        })?;
        if !file_type.is_file() {
            return Ok(false);
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Ok(false);
        };
        if !expected_names.contains(name) {
            return Ok(false);
        }
        if let Some(expected) = sidecar_bytes.get(name) {
            let path = entry.path();
            let bytes = fs::read(&path).map_err(|error| {
                io_error_at(
                    format!(
                        "Could not read the new Metadata Sidecar {}: {error}",
                        path.display()
                    ),
                    &path,
                )
            })?;
            if bytes != *expected {
                return Ok(false);
            }
        }
        count += 1;
    }
    Ok(count == expected_names.len())
}

fn remove_new_folder(
    folder: &Path,
    slides: &[SlideRecord],
    sidecars: &[(String, Vec<u8>)],
) -> Result<(), EngineError> {
    let (names, _) = expected_folder_entries(slides, sidecars);
    for name in names {
        let path = folder.join(name);
        match fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io_error_at(
                    format!(
                        "Could not remove the new output file {}: {error}",
                        path.display()
                    ),
                    &path,
                ));
            }
        }
    }
    fs::remove_dir(folder).map_err(|error| {
        io_error_at(
            format!(
                "Could not remove the new output folder {}: {error}",
                folder.display()
            ),
            folder,
        )
    })
}

/// 실패한 교체를 원래 상태로 되돌린다.
///
/// 백업이 실제로 만들어진 쪽만 복원한다. 백업이 없는 쪽은 이전 결과물이 아직
/// 제자리에 있거나 원래 없었던 쪽이므로, 새 결과물과 정확히 일치할 때만
/// 새 결과물을 지운다. 백업을 되돌리지 못한 경로는 결과의 `leftovers`에 남는다.
pub(crate) fn rollback_replacement(
    context: &RollbackContext<'_>,
    backups: &ReplacementBackups,
) -> Result<(), BackupOperationFailure> {
    let mut errors = Vec::new();
    if !backups_match_target(context.target, context.job_id, backups) {
        errors.push(format!(
            "The recorded replacement backups for {} are not owned backup names.",
            context.target.display()
        ));
        return Err(BackupOperationFailure::new(
            errors,
            existing_backups(backups),
        ));
    }

    if context.mode.writes_folder() {
        rollback_folder(context, backups.folder.as_deref(), &mut errors);
    }
    if context.mode.writes_archive() {
        rollback_archive(context, backups.archive.as_deref(), &mut errors);
    }

    let leftovers = existing_backups(backups);
    if errors.is_empty() && leftovers.is_empty() {
        Ok(())
    } else {
        Err(BackupOperationFailure::new(errors, leftovers))
    }
}

fn rollback_folder(context: &RollbackContext<'_>, backup: Option<&Path>, errors: &mut Vec<String>) {
    let target = context.target;
    let target_exists = match path_exists(target, "new output folder") {
        Ok(exists) => exists,
        Err(error) => {
            errors.push(error.message);
            return;
        }
    };
    let Some(backup) = backup else {
        // 원래 이 자리에 이전 폴더가 없었다. 방금 놓은 새 폴더만 지운다.
        if target_exists {
            match new_folder_matches(target, context.slides, context.sidecars) {
                Ok(true) => {
                    if let Err(error) = remove_new_folder(target, context.slides, context.sidecars)
                    {
                        errors.push(error.message);
                    }
                }
                Ok(false) => {}
                Err(error) => errors.push(error.message),
            }
        }
        return;
    };
    let backup_exists = match path_exists(backup, "replacement folder backup") {
        Ok(exists) => exists,
        Err(error) => {
            errors.push(error.message);
            return;
        }
    };
    if !backup_exists {
        // 이전 폴더가 아직 제자리에 있거나 이미 복원됐다.
        return;
    }
    if let Err(error) =
        inspect(backup, "replacement folder backup").and_then(|metadata| match metadata {
            Some(metadata) => validate_backup_type(backup, &metadata, true),
            None => Ok(()),
        })
    {
        errors.push(error.message);
        return;
    }
    if target_exists {
        match new_folder_matches(target, context.slides, context.sidecars) {
            Ok(true) => {
                if let Err(error) = remove_new_folder(target, context.slides, context.sidecars) {
                    errors.push(error.message);
                    return;
                }
            }
            Ok(false) => {
                errors.push(format!(
                    "The new output folder {} no longer matches this Download Job; the old folder stays at {}.",
                    target.display(),
                    backup.display()
                ));
                return;
            }
            Err(error) => {
                errors.push(error.message);
                return;
            }
        }
    }
    match path_exists(target, "restored output folder") {
        Ok(false) => {}
        Ok(true) => {
            errors.push(format!(
                "Could not restore the old folder to {} because the path is occupied.",
                target.display()
            ));
            return;
        }
        Err(error) => {
            errors.push(error.message);
            return;
        }
    }
    match staging::move_no_replace(backup, target) {
        Ok(staging::MoveNoReplace::Moved) => {}
        Ok(staging::MoveNoReplace::TargetExists) => errors.push(format!(
            "Could not restore the old folder to {} because the path appeared.",
            target.display()
        )),
        Err(error) => errors.push(error.message),
    }
}

fn rollback_archive(
    context: &RollbackContext<'_>,
    backup: Option<&Path>,
    errors: &mut Vec<String>,
) {
    let target = naming::archive_path(context.target);
    let target_exists = match path_exists(&target, "new output archive") {
        Ok(exists) => exists,
        Err(error) => {
            errors.push(error.message);
            return;
        }
    };
    let Some(backup) = backup else {
        if target_exists {
            match archive::matches(&target, context.archive_entries, &|| false) {
                Ok(ArchiveMatch::Matches) => {
                    if let Err(error) = fs::remove_file(&target) {
                        errors.push(
                            io_error_at(
                                format!(
                                    "Could not remove the new output archive {}: {error}",
                                    target.display()
                                ),
                                &target,
                            )
                            .message,
                        );
                    }
                }
                Ok(ArchiveMatch::Differs | ArchiveMatch::Cancelled) => {}
                Err(error) => errors.push(error.message),
            }
        }
        return;
    };
    let backup_exists = match path_exists(backup, "replacement archive backup") {
        Ok(exists) => exists,
        Err(error) => {
            errors.push(error.message);
            return;
        }
    };
    if !backup_exists {
        // 이전 `.cbz`가 아직 제자리에 있거나 이미 복원됐다.
        return;
    }
    if let Err(error) =
        inspect(backup, "replacement archive backup").and_then(|metadata| match metadata {
            Some(metadata) => validate_backup_type(backup, &metadata, false),
            None => Ok(()),
        })
    {
        errors.push(error.message);
        return;
    }
    if target_exists {
        match archive::matches(&target, context.archive_entries, &|| false) {
            Ok(ArchiveMatch::Matches) => {
                if let Err(error) = fs::remove_file(&target) {
                    errors.push(
                        io_error_at(
                            format!(
                                "Could not remove the new output archive {}: {error}",
                                target.display()
                            ),
                            &target,
                        )
                        .message,
                    );
                    return;
                }
            }
            Ok(ArchiveMatch::Differs | ArchiveMatch::Cancelled) => {
                errors.push(format!(
                    "The new output archive {} no longer matches this Download Job; the old archive stays at {}.",
                    target.display(),
                    backup.display()
                ));
                return;
            }
            Err(error) => {
                errors.push(error.message);
                return;
            }
        }
    }
    match path_exists(&target, "restored output archive") {
        Ok(false) => {}
        Ok(true) => {
            errors.push(format!(
                "Could not restore the old archive to {} because the path is occupied.",
                target.display()
            ));
            return;
        }
        Err(error) => {
            errors.push(error.message);
            return;
        }
    }
    match staging::move_no_replace(backup, &target) {
        Ok(staging::MoveNoReplace::Moved) => {}
        Ok(staging::MoveNoReplace::TargetExists) => errors.push(format!(
            "Could not restore the old archive to {} because the path appeared.",
            target.display()
        )),
        Err(error) => errors.push(error.message),
    }
}

fn existing_backups(backups: &ReplacementBackups) -> Vec<PathBuf> {
    [backups.folder.as_deref(), backups.archive.as_deref()]
        .into_iter()
        .flatten()
        .filter(|path| fs::symlink_metadata(path).is_ok())
        .map(Path::to_path_buf)
        .collect()
}

/// 완료 기록이 커밋된 뒤 기록된 백업만 지운다. 지우지 못한 백업은 다음
/// 시작에서 다시 지울 수 있도록 그대로 둔다.
pub(crate) fn cleanup_completed_backups(
    target: &Path,
    job_id: &str,
    backups: &ReplacementBackups,
) -> Result<(), BackupOperationFailure> {
    if !backups_match_target(target, job_id, backups) {
        return Err(BackupOperationFailure::new(
            vec![format!(
                "The recorded replacement backups for {} are not owned backup names.",
                target.display()
            )],
            Vec::new(),
        ));
    }
    let mut errors = Vec::new();
    if let Some(backup) = &backups.folder {
        cleanup_folder_backup(backup, &mut errors);
    }
    if let Some(backup) = &backups.archive {
        cleanup_archive_backup(backup, &mut errors);
    }
    let leftovers = existing_backups(backups);
    if errors.is_empty() && leftovers.is_empty() {
        Ok(())
    } else {
        Err(BackupOperationFailure::new(errors, leftovers))
    }
}

fn cleanup_folder_backup(backup: &Path, errors: &mut Vec<String>) {
    match inspect(backup, "replacement folder backup") {
        Ok(None) => return,
        Ok(Some(metadata)) => {
            if is_link(&metadata) || !metadata.is_dir() {
                errors.push(format!(
                    "The recorded replacement folder backup {} is not a non-link folder; refusing to delete it.",
                    backup.display()
                ));
                return;
            }
        }
        Err(error) => {
            errors.push(error.message);
            return;
        }
    }
    if let Err(error) = fs::remove_dir_all(backup) {
        errors.push(format!(
            "Could not remove the replacement folder backup {}: {error}",
            backup.display()
        ));
    }
}

fn cleanup_archive_backup(backup: &Path, errors: &mut Vec<String>) {
    match inspect(backup, "replacement archive backup") {
        Ok(None) => return,
        Ok(Some(metadata)) => {
            if is_link(&metadata) || !metadata.is_file() {
                errors.push(format!(
                    "The recorded replacement archive backup {} is not a non-link file; refusing to delete it.",
                    backup.display()
                ));
                return;
            }
        }
        Err(error) => {
            errors.push(error.message);
            return;
        }
    }
    if let Err(error) = fs::remove_file(backup) {
        errors.push(format!(
            "Could not remove the replacement archive backup {}: {error}",
            backup.display()
        ));
    }
}
