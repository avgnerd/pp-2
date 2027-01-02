//! #12: 완료된 결과물을 새 사본으로 안전하게 교체하기 위한 계획·파일 이동·되돌리기.
//!
//! 이 모듈은 DB를 모른다. 어떤 경로를 백업할지와, 이미 기록된 백업을 어떻게
//! 이동·복원·정리하는지만 다룬다. DB 기록과 한 트랜잭션의 경계는
//! `storage.rs`, 호출 순서와 시작 복구는 `engine.rs`가 맡는다.
//!
//! 백업은 그 작업의 download root 아래 `.hentaipaw-staging` 안에 작업 id로
//! 정해진 이름으로 둔다. 이름 규칙은 이 이름을 만들 수 없고, staging 경로
//! 예산보다 짧다. 되돌리기는 이름 바꾸기만 한다.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::archive::{self, ArchiveEntry, ArchiveMatch};
use crate::error::{EngineError, ErrorCode};
use crate::model::{ArticleMetadata, CompletedHistoryRecord, OutputMode};
use crate::naming;
use crate::sidecar;
use crate::staging::{self, OwnedStagingFolder, SlideRecord};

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
    /// 계획 때 확인한 이전 폴더의 Slide 수. 옮긴 뒤 같은 기준으로 다시 본다.
    pub(crate) old_folder_slide_count: Option<u32>,
}

/// 되돌리거나 정리가 끝나지 않은 이유와 남아 있는 기록된 백업 경로.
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
    pub(crate) download_root: &'a Path,
    pub(crate) job_id: &'a str,
    pub(crate) target: &'a Path,
    pub(crate) mode: OutputMode,
    pub(crate) staging: Option<&'a OwnedStagingFolder>,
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

fn inspect_or_error(
    path: &Path,
    label: &str,
    errors: &mut Vec<String>,
) -> Option<Option<fs::Metadata>> {
    match inspect(path, label) {
        Ok(metadata) => Some(metadata),
        Err(error) => {
            errors.push(error.message);
            None
        }
    }
}

fn is_link(metadata: &fs::Metadata) -> bool {
    metadata.file_type().is_symlink()
}

/// 교체와 되돌리기가 다루는 결과물의 종류. 폴더와 `.cbz`의 차이만 여기서 정하고
/// 계획·백업·되돌리기·정리 흐름은 한 벌로 쓴다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputPart {
    Folder,
    Archive,
}

const ALL_PARTS: [OutputPart; 2] = [OutputPart::Folder, OutputPart::Archive];

impl OutputPart {
    fn for_mode(mode: OutputMode) -> impl Iterator<Item = Self> {
        ALL_PARTS.into_iter().filter(move |part| match part {
            Self::Folder => mode.writes_folder(),
            Self::Archive => mode.writes_archive(),
        })
    }

    fn pick<T>(self, folder: T, archive: T) -> T {
        match self {
            Self::Folder => folder,
            Self::Archive => archive,
        }
    }

    fn label(self) -> &'static str {
        self.pick("folder", "archive")
    }

    fn output_path(self, target: &Path) -> PathBuf {
        self.pick(target.to_path_buf(), naming::archive_path(target))
    }

    fn backup_path(self, download_root: &Path, job_id: &str) -> PathBuf {
        self.pick(
            naming::backup_folder_path(download_root, job_id),
            naming::backup_archive_path(download_root, job_id),
        )
    }

    fn recorded_path(self, record: &CompletedHistoryRecord) -> Option<&Path> {
        self.pick(
            record.output_folder.as_deref(),
            record.output_archive.as_deref(),
        )
    }

    fn backup_for(self, backups: &ReplacementBackups) -> Option<&Path> {
        self.pick(backups.folder.as_deref(), backups.archive.as_deref())
    }

    fn set_backup(self, backups: &mut ReplacementBackups, backup: PathBuf) {
        if let Self::Folder = self {
            backups.folder = Some(backup);
        } else {
            backups.archive = Some(backup);
        }
    }

    fn accepts_type(self, metadata: &fs::Metadata) -> bool {
        !is_link(metadata) && self.pick(metadata.is_dir(), metadata.is_file())
    }

    fn backup_type_error(self, backup: &Path) -> EngineError {
        let message = format!(
            "The recorded replacement backup {} is not the expected non-link {}.",
            backup.display(),
            self.label()
        );
        io_error_at(message, backup)
    }
}

/// 기록된 백업 경로가 이 작업과 download root에 대한 이 앱의 백업 이름인지 확인한다.
pub(crate) fn backups_match_target(
    download_root: &Path,
    job_id: &str,
    backups: &ReplacementBackups,
) -> bool {
    ALL_PARTS.into_iter().all(|part| {
        part.backup_for(backups).is_none_or(|backup| {
            naming::path_key(backup) == naming::path_key(&part.backup_path(download_root, job_id))
        })
    })
}

/// 계획 때 확인할 이전 결과물의 기본 이름. 없으면 `None`이다.
pub(crate) fn replacement_target(
    download_root: &Path,
    template: &str,
    metadata: &ArticleMetadata,
    mode: OutputMode,
    history: &[CompletedHistoryRecord],
) -> Result<Option<PathBuf>, EngineError> {
    let Some(old_record) = history
        .iter()
        .find(|record| record.article_id == metadata.article_id)
    else {
        return Ok(None);
    };
    let mut target = None;
    for part in OutputPart::for_mode(mode) {
        let Some(recorded) = part.recorded_path(old_record) else {
            continue;
        };
        let base = match part {
            OutputPart::Folder => recorded.to_path_buf(),
            OutputPart::Archive => match archive_base(recorded) {
                Some(base) => base,
                None => continue,
            },
        };
        if naming::recorded_final_folder_is_owned(download_root, template, metadata, &base)? {
            target = Some(base);
            break;
        }
    }
    Ok(target)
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
    let Some(target) = replacement_target(download_root, template, metadata, mode, history)? else {
        return Ok(None);
    };
    let targets = OutputPart::for_mode(mode)
        .map(|part| part.output_path(&target))
        .collect::<Vec<_>>();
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
                .iter()
                .any(|target| naming::path_key(other_path) == naming::path_key(target))
        })
    });
    if conflicts_with_other_history {
        return Ok(None);
    }

    let mut backups = ReplacementBackups::default();
    let mut old_folder_slide_count = None;
    for part in OutputPart::for_mode(mode) {
        let output = part.output_path(&target);
        let Some(metadata) = inspect(&output, &format!("old output {}", part.label()))? else {
            continue;
        };
        let recorded_matches = part
            .recorded_path(old_record)
            .is_some_and(|old| naming::path_key(old) == naming::path_key(&output));
        let replaceable = recorded_matches
            && part.accepts_type(&metadata)
            && match part {
                OutputPart::Folder => old_folder_replaceable(&output, old_record.slide_count)?,
                OutputPart::Archive => true,
            };
        if !replaceable {
            return Ok(None);
        }
        let backup = part.backup_path(download_root, job_id);
        if inspect(&backup, &format!("replacement {} backup", part.label()))?.is_some() {
            return Ok(None);
        }
        part.set_backup(&mut backups, backup);
        if part == OutputPart::Folder {
            old_folder_slide_count = Some(old_record.slide_count);
        }
    }
    if backups.is_empty() {
        // 만들 경로에 실제 이전 결과물이 없으면 교체가 아니라 평소 이름 규칙으로 저장한다.
        return Ok(None);
    }
    Ok(Some(ReplacementPlan {
        target,
        backups,
        old_folder_slide_count,
    }))
}

/// 기록된 `.cbz` 경로에서 같은 이름의 폴더 기준 경로를 구한다.
fn archive_base(archive: &Path) -> Option<PathBuf> {
    let name = archive.file_name()?.to_str()?.strip_suffix(".cbz")?;
    Some(archive.with_file_name(name))
}

/// 이전 결과물 폴더가 이 앱이 만든 **Slide**와 **Metadata Sidecar**만
/// 기록된 수만큼 갖고 있는지 본다. 호출자가 연결이 아닌 폴더임을 확인했다.
fn old_folder_replaceable(folder: &Path, slide_count: u32) -> Result<bool, EngineError> {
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

/// 이전 결과물 중 존재하는 쪽을 모두 먼저 staging 안의 백업 이름으로 옮긴다.
///
/// 옮긴 뒤에는 새 결과물을 놓기 전에 계획 때와 같은 기준으로 백업 폴더를 다시
/// 본다. 옮기는 동안 폴더 안에 다른 결과물이 들어왔으면 여기서 실패하고,
/// 호출자가 되돌린다.
pub(crate) fn take_old_outputs(
    download_root: &Path,
    target: &Path,
    job_id: &str,
    backups: &ReplacementBackups,
    old_folder_slide_count: Option<u32>,
) -> Result<(), EngineError> {
    if !backups_match_target(download_root, job_id, backups) {
        return Err(io_error_at(
            format!(
                "The recorded replacement backups for {} do not belong to this target.",
                target.display()
            ),
            target,
        ));
    }
    let staging_parent = staging::staging_parent(download_root);
    staging::ensure_not_link(&staging_parent, "staging parent folder")?;
    fs::create_dir_all(&staging_parent).map_err(|error| {
        io_error_at(
            format!(
                "Could not create the staging parent folder {}: {error}",
                staging_parent.display()
            ),
            &staging_parent,
        )
    })?;
    for part in ALL_PARTS {
        let Some(backup) = part.backup_for(backups) else {
            continue;
        };
        ensure_backed_up(part, &part.output_path(target), backup)?;
    }
    if let Some(backup) = backups.folder.as_deref() {
        let metadata = inspect(backup, "replacement folder backup")?.ok_or_else(|| {
            io_error_at(
                format!(
                    "The previous output folder {} disappeared instead of being backed up.",
                    target.display()
                ),
                backup,
            )
        })?;
        if !OutputPart::Folder.accepts_type(&metadata) {
            return Err(OutputPart::Folder.backup_type_error(backup));
        }
        let slide_count = old_folder_slide_count.ok_or_else(|| {
            io_error_at(
                format!(
                    "The replacement folder backup {} has no recorded Slide count to recheck.",
                    backup.display()
                ),
                backup,
            )
        })?;
        if !old_folder_replaceable(backup, slide_count)? {
            return Err(io_error_at(
                format!(
                    "The previous output folder {} no longer contains only this app's Slides and Metadata Sidecars; refusing to place the replacement.",
                    backup.display()
                ),
                backup,
            ));
        }
    }
    if let Some(backup) = backups.archive.as_deref() {
        let metadata = inspect(backup, "replacement archive backup")?.ok_or_else(|| {
            io_error_at(
                format!(
                    "The previous output archive {} disappeared instead of being backed up.",
                    naming::archive_path(target).display()
                ),
                backup,
            )
        })?;
        if !OutputPart::Archive.accepts_type(&metadata) {
            return Err(OutputPart::Archive.backup_type_error(backup));
        }
    }
    Ok(())
}

fn ensure_backed_up(part: OutputPart, source: &Path, backup: &Path) -> Result<(), EngineError> {
    if let Some(metadata) = inspect(backup, "replacement backup")? {
        if !part.accepts_type(&metadata) {
            return Err(part.backup_type_error(backup));
        }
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
    if !part.accepts_type(&source_metadata) {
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
    metadata: &fs::Metadata,
    slides: &[SlideRecord],
    sidecars: &[(String, Vec<u8>)],
) -> Result<bool, EngineError> {
    if is_link(metadata) || !metadata.is_dir() {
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

/// 실패한 교체를 원래 상태로 되돌린다.
///
/// 되돌리기는 이름 바꾸기만 한다. 새 폴더는 원래 staging 자리로, 새 `.cbz`는
/// staging의 `.cbz.part`로 돌려놓고, 백업은 원래 이름으로 옮긴다. 어느 이동
/// 뒤에 멈춰도 다시 부르면 나머지만 이어서 한다.
///
/// 백업이 계획된 쪽은 백업이 디스크에 있을 때만 최종 이름의 결과물을 새것으로
/// 본다. 백업이 없으면 그 자리에 있는 것은 이전 결과물이므로 그대로 둔다.
/// 백업 계획이 없던 쪽은 지금처럼 최종 이름의 내용이 이 새 결과물과 맞을 때만
/// staging으로 돌려놓는다.
pub(crate) fn rollback_replacement(
    context: &RollbackContext<'_>,
    backups: &ReplacementBackups,
) -> Result<(), BackupOperationFailure> {
    if backups.is_empty() {
        return Ok(());
    }
    let mut errors = Vec::new();
    if !backups_match_target(context.download_root, context.job_id, backups) {
        return Err(not_owned_backup_failure(context.target, backups));
    }

    for part in OutputPart::for_mode(context.mode) {
        rollback_part(context, part, part.backup_for(backups), &mut errors);
    }

    let leftovers = existing_backups(backups);
    if errors.is_empty() && leftovers.is_empty() {
        Ok(())
    } else {
        Err(BackupOperationFailure::new(errors, leftovers))
    }
}

impl RollbackContext<'_> {
    fn new_output_matches(
        &self,
        part: OutputPart,
        path: &Path,
        metadata: &fs::Metadata,
    ) -> Result<bool, EngineError> {
        match part {
            OutputPart::Folder => new_folder_matches(path, metadata, self.slides, self.sidecars),
            OutputPart::Archive => {
                Ok(archive::matches(path, self.archive_entries, &|| false)?
                    == ArchiveMatch::Matches)
            }
        }
    }

    fn restore_new_output(&self, part: OutputPart, path: &Path) -> Result<(), EngineError> {
        let Some(staging) = self.staging else {
            return Err(io_error_at(
                format!(
                    "The new output {} cannot be returned to staging because the staging folder is not recorded.",
                    path.display()
                ),
                path,
            ));
        };
        match part {
            OutputPart::Folder => staging.restore_folder_from(path),
            OutputPart::Archive => staging.restore_archive_from(path),
        }
    }
}

fn rollback_part(
    context: &RollbackContext<'_>,
    part: OutputPart,
    backup: Option<&Path>,
    errors: &mut Vec<String>,
) {
    let target = part.output_path(context.target);
    let target_metadata =
        inspect_or_error(&target, &format!("new output {}", part.label()), errors);
    let Some(backup) = backup else {
        // 원래 이 자리에 이전 결과물이 없었다. 내용이 이 새 결과물과 맞을 때만
        // 이름을 staging으로 되돌린다.
        let Some(Some(metadata)) = target_metadata else {
            return;
        };
        match context.new_output_matches(part, &target, &metadata) {
            Ok(true) => {
                if let Err(error) = context.restore_new_output(part, &target) {
                    errors.push(error.message);
                }
            }
            Ok(false) => {}
            Err(error) => errors.push(error.message),
        }
        return;
    };
    let Some(backup_metadata) = inspect_or_error(
        backup,
        &format!("replacement {} backup", part.label()),
        errors,
    ) else {
        return;
    };
    let Some(backup_metadata) = backup_metadata else {
        // 백업이 아직 만들어지지 않았거나 이미 복원됐다. 최종 이름의 것은
        // 이전 결과물이므로 건드리지 않는다.
        return;
    };
    if !part.accepts_type(&backup_metadata) {
        errors.push(part.backup_type_error(backup).message);
        return;
    }
    if let Some(Some(metadata)) = target_metadata {
        if !part.accepts_type(&metadata) {
            errors.push(
                io_error_at(
                    format!(
                        "The output at {} is not the expected non-link {}; refusing to move it back to staging.",
                        target.display(),
                        part.label()
                    ),
                    &target,
                )
                .message,
            );
            return;
        }
        if matches!(part, OutputPart::Folder) {
            match folder_has_only_job_names(&target, context.slides, context.sidecars) {
                Ok(true) => {}
                Ok(false) => {
                    errors.push(format!(
                        "Could not return the new output folder {} to staging because it contains files or folders not created by Download Job {}.",
                        target.display(),
                        context.job_id
                    ));
                    return;
                }
                Err(error) => {
                    errors.push(error.message);
                    return;
                }
            }
        }
        if let Err(error) = context.restore_new_output(part, &target) {
            errors.push(error.message);
            return;
        }
    }
    let Some(restored) = inspect_or_error(
        &target,
        &format!("restored output {}", part.label()),
        errors,
    ) else {
        return;
    };
    if restored.is_some() {
        errors.push(format!(
            "Could not restore the old {} to {} because the path is occupied.",
            part.label(),
            target.display()
        ));
        return;
    }
    match staging::move_no_replace(backup, &target) {
        Ok(staging::MoveNoReplace::Moved) => {}
        Ok(staging::MoveNoReplace::TargetExists) => errors.push(format!(
            "Could not restore the old {} to {} because the path appeared.",
            part.label(),
            target.display()
        )),
        Err(error) => errors.push(error.message),
    }
}

/// 최종 폴더에 이 작업이 만드는 **Slide**와 **Metadata Sidecar** 이름의
/// 파일만 있는지 본다. 내용·크기·개수는 보지 않는다.
fn folder_has_only_job_names(
    folder: &Path,
    slides: &[SlideRecord],
    sidecars: &[(String, Vec<u8>)],
) -> Result<bool, EngineError> {
    let (expected_names, _) = expected_folder_entries(slides, sidecars);
    let entries = fs::read_dir(folder).map_err(|error| {
        io_error_at(
            format!(
                "Could not read the new output folder {}: {error}",
                folder.display()
            ),
            folder,
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            io_error_at(
                format!(
                    "Could not read an entry in the new output folder {}: {error}",
                    folder.display()
                ),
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
    }
    Ok(true)
}

fn existing_backups(backups: &ReplacementBackups) -> Vec<PathBuf> {
    ALL_PARTS
        .into_iter()
        .filter_map(|part| part.backup_for(backups))
        .filter(|path| fs::symlink_metadata(path).is_ok())
        .map(Path::to_path_buf)
        .collect()
}

fn not_owned_backup_failure(target: &Path, backups: &ReplacementBackups) -> BackupOperationFailure {
    BackupOperationFailure::new(
        vec![format!(
            "The recorded replacement backups for {} are not owned backup names.",
            target.display()
        )],
        existing_backups(backups),
    )
}

/// 복원 대상이 없거나 기록이 잘못된 작업을 `replacement_backup_remaining`으로
/// 만들 때 쓰는 실패 값. 남아 있는 백업 경로를 그대로 채운다.
pub(crate) fn backup_remaining_failure(
    backups: &ReplacementBackups,
    detail: impl Into<String>,
) -> BackupOperationFailure {
    BackupOperationFailure::new(vec![detail.into()], existing_backups(backups))
}

/// 완료 기록이 커밋된 뒤 `pending_cleanup`에 옮겨진 백업 하나를 지운다.
///
/// 기록된 백업 경로가 이 작업의 download root와 job id로 정해진 이름인지 다시
/// 확인하고, 폴더는 앱이 만드는 이름의 파일만 지워 빈 폴더만 없앤다.
/// 첫 정리 뒤의 재시도는 [`remove_empty_recorded_backup_folder`]로 빈 폴더만
/// 지운다.
pub(crate) fn cleanup_recorded_backup(
    download_root: &Path,
    job_id: &str,
    path: &Path,
    folder: bool,
) -> Result<staging::FolderCleanup, EngineError> {
    ensure_recorded_backup_owned(download_root, job_id, path, folder)?;
    let parent = staging::staging_parent(download_root);
    staging::ensure_not_link(&parent, "staging parent folder")?;
    let target_removed = if folder {
        match staging::remove_app_created_folder(path, false, "replacement folder backup")? {
            staging::CleanupOutcome::Done => true,
            staging::CleanupOutcome::Retry => false,
        }
    } else {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(io_error_at(
                    format!(
                        "The recorded replacement archive backup {} is a link; refusing to delete it.",
                        path.display()
                    ),
                    path,
                ));
            }
            Ok(metadata) if metadata.is_file() => {
                fs::remove_file(path).map_err(|error| {
                    io_error_at(
                        format!(
                            "Could not remove the replacement archive backup {}: {error}",
                            path.display()
                        ),
                        path,
                    )
                })?;
            }
            Ok(_) => {
                return Err(io_error_at(
                    format!(
                        "The recorded replacement archive backup {} is not a file; refusing to delete it.",
                        path.display()
                    ),
                    path,
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(io_error_at(
                    format!(
                        "Could not inspect the replacement archive backup {}: {error}",
                        path.display()
                    ),
                    path,
                ));
            }
        }
        true
    };
    if !target_removed {
        return Ok(staging::FolderCleanup {
            target_removed: false,
            parent: staging::CleanupOutcome::Retry,
        });
    }
    Ok(staging::FolderCleanup {
        target_removed: true,
        parent: staging::remove_staging_parent_if_empty(download_root)?,
    })
}

/// 재시도에서 기록된 교체 백업 폴더 안의 파일은 건드리지 않고 빈 폴더만 지운다.
pub(crate) fn remove_empty_recorded_backup_folder(
    download_root: &Path,
    job_id: &str,
    path: &Path,
) -> Result<staging::CleanupOutcome, EngineError> {
    ensure_recorded_backup_owned(download_root, job_id, path, true)?;
    let parent = staging::staging_parent(download_root);
    staging::ensure_not_link(&parent, "staging parent folder")?;
    staging::remove_folder_if_empty(path, "replacement folder backup")
}

fn ensure_recorded_backup_owned(
    download_root: &Path,
    job_id: &str,
    path: &Path,
    folder: bool,
) -> Result<(), EngineError> {
    let expected = if folder {
        naming::backup_folder_path(download_root, job_id)
    } else {
        naming::backup_archive_path(download_root, job_id)
    };
    if naming::path_key(path) != naming::path_key(&expected) {
        return Err(io_error_at(
            format!(
                "The recorded replacement backup {} is not an owned backup name for Download Job {job_id}.",
                path.display()
            ),
            path,
        ));
    }
    Ok(())
}
