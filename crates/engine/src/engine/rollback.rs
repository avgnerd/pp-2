use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Connection;

use super::slides::archive_entries;
use super::{wait_unless_cancelled, Attempt, Inner, JobError};
use crate::archive::ArchiveEntry;
use crate::error::{EngineError, ErrorCode};
use crate::model::{JobStatus, OutputMode};
use crate::naming;
use crate::replacement::{self, ReplacementBackups};
use crate::sidecar;
use crate::staging::{self, OwnedStagingFolder, SlideRecord};
use crate::storage::{self, LoadedJob};

struct RollbackInput {
    target: PathBuf,
    backups: ReplacementBackups,
    mode: OutputMode,
    staging: Option<OwnedStagingFolder>,
    slides: Vec<SlideRecord>,
    sidecars: Vec<(String, Vec<u8>)>,
    archive_entries: Vec<ArchiveEntry>,
}

/// 실패·취소·일시정지 상태로 남은 교체 작업의 되돌리기에 필요한 새 결과물
/// 기대값을 읽는다. 새 결과물이 아직 staging에 남아 있으면 기록에서, 이미
/// 놓였다면 최종 경로 검증에서 **Slide**를 가져온다.
fn prepare_rollback_input(
    conn: &Connection,
    db_path: &Path,
    loaded: &LoadedJob,
    target: PathBuf,
) -> Result<RollbackInput, EngineError> {
    let download_root = &loaded.settings.download_root;
    let (sequence_staging, slides, slide_count) = match storage::load_stored_record(
        conn,
        db_path,
        &loaded.job.id,
        download_root,
        &loaded.settings.output_template,
        loaded.job.metadata.as_ref(),
    )? {
        storage::StoredRecord::Valid(sequence) => {
            let total = sequence.total();
            let (staging, _, slides) = sequence.into_parts();
            (Some(staging), slides, total)
        }
        storage::StoredRecord::Absent | storage::StoredRecord::Invalid(_) => (None, Vec::new(), 0),
    };
    let staging = match sequence_staging {
        Some(staging) => Some(staging),
        None => storage::load_owned_staging_folder(conn, db_path, &loaded.job.id, download_root)?,
    };
    let sidecars = loaded
        .settings
        .metadata_sidecars
        .then(|| {
            loaded.job.metadata.as_ref().map(|metadata| {
                sidecar::metadata_sidecars(metadata, &loaded.job.source_url, slide_count)
            })
        })
        .flatten()
        .unwrap_or_default();
    let archive_entries = if !slides.is_empty() && slides.iter().all(SlideRecord::is_verified) {
        archive_entries(&slides, &sidecars)
    } else {
        Vec::new()
    };
    Ok(RollbackInput {
        target,
        backups: loaded.backups.clone(),
        mode: loaded.settings.output_mode,
        staging,
        slides,
        sidecars,
        archive_entries,
    })
}

fn replacement_backup_remaining_error(
    failure: &replacement::BackupOperationFailure,
) -> EngineError {
    let mut message = String::from(
        "The completed files could not be replaced and the previous files could not be restored.",
    );
    if !failure.leftovers.is_empty() {
        let locations = failure
            .leftovers
            .iter()
            .map(|path| path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        message.push_str(&format!(
            " The previous files remain intact at the recorded backup location: {locations}."
        ));
    }
    if !failure.detail.is_empty() {
        message.push(' ');
        message.push_str(&failure.detail);
    }
    let error = EngineError::new(ErrorCode::ReplacementBackupRemaining, message);
    match failure.leftovers.first() {
        Some(path) => error.with_path(path.to_string_lossy()),
        None => error,
    }
}

fn replacement_failed_error(original: EngineError, target: Option<&Path>) -> EngineError {
    let path = original
        .path
        .or_else(|| target.map(|target| target.to_string_lossy().into_owned()));
    let error = EngineError::new(
        ErrorCode::ReplacementFailed,
        format!(
            "Could not replace the completed files; the previous files remain in their original location. {}",
            original.message
        ),
    );
    match path {
        Some(path) => error.with_path(path),
        None => error,
    }
}

fn replacement_restored_error() -> EngineError {
    EngineError::new(
        ErrorCode::ReplacementFailed,
        "The replacement could not be completed. The previous files were restored to their original location.",
    )
}

/// 작업 하나의 교체 되돌리기 결과.
pub(super) enum RollbackOutcome {
    /// 백업 기록이 없다.
    NotNeeded,
    /// 이전 결과물을 원래 자리로 되돌리고 기록을 비웠다.
    Restored { target: PathBuf },
    /// 되돌리지 못했다. 남은 백업이 있으면 `replacement_backup_remaining`,
    /// 없으면 `replacement_failed`다.
    Failed(EngineError),
}

/// 시도가 끝난 교체 작업의 되돌리기 결과로 사용자에게 보여 줄 최종 오류를 정한다.
pub(super) fn ended_replacement_error(
    job_id: &str,
    original: EngineError,
    rollback: Result<RollbackOutcome, EngineError>,
) -> EngineError {
    match rollback {
        Ok(RollbackOutcome::Restored { target }) => {
            replacement_failed_error(original, Some(&target))
        }
        Ok(RollbackOutcome::Failed(error))
            if error.code == ErrorCode::ReplacementBackupRemaining =>
        {
            error
        }
        Ok(RollbackOutcome::Failed(error)) => {
            eprintln!(
                "HentaiPaw Downloader: replacement rollback of Download Job {job_id} did not finish cleanly: {}",
                error.message
            );
            replacement_failed_error(original, None)
        }
        Ok(RollbackOutcome::NotNeeded) => original,
        Err(error) => {
            eprintln!(
                "HentaiPaw Downloader: could not roll back the replacement Download Job {job_id}: {error}"
            );
            original
        }
    }
}

/// 작업 하나의 백업 기록을 읽고, 이전 결과물을 되돌린 뒤 기록을 비우고,
/// 실패한 작업의 오류를 실제 상태에 맞춰 DB·메모리·스냅샷에 반영한다.
///
/// 백업 기록이 없는 작업은 교체를 시작하지 않은 작업이므로 결과물을 지우지
/// 않는다. 백업 기록은 있는데 복원 대상이 없으면 `NotNeeded`가 아니라
/// `replacement_backup_remaining`으로 실패한다. 호출자는 DB 연결 잠금을 쥐고
/// 있어야 하며, `inner`가 있으면 오류 갱신을 메모리와 스냅샷에도 반영한다.
pub(super) fn rollback_replacement_for_job(
    conn: &Connection,
    db_path: &Path,
    inner: Option<&Inner>,
    job_id: &str,
) -> Result<RollbackOutcome, EngineError> {
    let Some(loaded) = storage::load_job_for_recovery(conn, db_path, job_id)? else {
        return Ok(RollbackOutcome::NotNeeded);
    };
    if loaded.backups.is_empty() {
        return Ok(RollbackOutcome::NotNeeded);
    }
    let download_root = loaded.settings.download_root.clone();
    staging::ensure_download_root_accessible(&download_root)?;
    let outcome = rollback_loaded_replacement(conn, db_path, job_id, &loaded, &download_root)?;

    // 되돌리기 결과에 맞춰 실패 작업의 오류를 DB와 메모리·스냅샷에 반영한다.
    // 성공 시에는 남은 백업 오류를, 남은 백업 실패 시에는 저장된 오류 종류와
    // 관계없이 새 결과를 쓴다.
    let refreshed = match &outcome {
        RollbackOutcome::Restored { .. } => {
            let Some(current) = storage::load_job_for_recovery(conn, db_path, job_id)? else {
                return Ok(outcome);
            };
            if current.job.status == JobStatus::Failed
                && current
                    .job
                    .error
                    .as_ref()
                    .is_some_and(|error| error.code == ErrorCode::ReplacementBackupRemaining)
            {
                let restored = replacement_restored_error();
                storage::replace_failed_job_error(conn, db_path, job_id, &restored)?;
                Some(restored)
            } else {
                None
            }
        }
        RollbackOutcome::Failed(error) if error.code == ErrorCode::ReplacementBackupRemaining => {
            let Some(current) = storage::load_job_for_recovery(conn, db_path, job_id)? else {
                return Ok(outcome);
            };
            if current.job.status == JobStatus::Failed {
                storage::replace_failed_job_error(conn, db_path, job_id, error)?;
                Some(error.clone())
            } else {
                None
            }
        }
        _ => None,
    };
    if let Some(inner) = inner {
        let mut state = inner.state.lock().expect("engine state mutex poisoned");
        let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
            return Ok(outcome);
        };
        let mut changed = false;
        if let Some(error) = refreshed {
            job.error = Some(error);
            changed = true;
        } else if matches!(&outcome, RollbackOutcome::Restored { .. })
            && job.status == JobStatus::Failed
            && job
                .error
                .as_ref()
                .is_some_and(|error| error.code == ErrorCode::ReplacementBackupRemaining)
        {
            job.error = Some(replacement_restored_error());
            changed = true;
        }
        if changed {
            inner.publish_locked(&mut state);
        }
    }
    Ok(outcome)
}

/// 다운로드 루트 접근성 확인을 마친 작업의 백업을 실제로 되돌린다.
fn rollback_loaded_replacement(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    loaded: &LoadedJob,
    download_root: &Path,
) -> Result<RollbackOutcome, EngineError> {
    let Some(raw_target) = loaded.final_folder.clone() else {
        let failure = replacement::backup_remaining_failure(
            &loaded.backups,
            format!(
                "Download Job {job_id} has recorded replacement backups but no recorded target."
            ),
        );
        return Ok(RollbackOutcome::Failed(replacement_backup_remaining_error(
            &failure,
        )));
    };
    let Some(metadata) = loaded.job.metadata.as_ref() else {
        let failure = replacement::backup_remaining_failure(
            &loaded.backups,
            format!(
                "Download Job {job_id} has recorded replacement backups but no Article metadata for its target."
            ),
        );
        return Ok(RollbackOutcome::Failed(replacement_backup_remaining_error(
            &failure,
        )));
    };
    let target_by_name = match staging::recover_final_folder(
        download_root,
        &loaded.settings.output_template,
        metadata,
        &raw_target,
    ) {
        Ok(target) => target.path().to_path_buf(),
        Err(detail) => {
            let failure = replacement::backup_remaining_failure(
                &loaded.backups,
                format!(
                    "Download Job {job_id} has recorded replacement backups but its recorded target is not an owned output name: {detail}"
                ),
            );
            return Ok(RollbackOutcome::Failed(replacement_backup_remaining_error(
                &failure,
            )));
        }
    };
    let input = prepare_rollback_input(conn, db_path, loaded, target_by_name)?;
    let context = replacement::RollbackContext {
        download_root,
        job_id,
        target: &input.target,
        mode: input.mode,
        staging: input.staging.as_ref(),
        slides: &input.slides,
        sidecars: &input.sidecars,
        archive_entries: &input.archive_entries,
    };
    let outcome = match replacement::rollback_replacement(&context, &input.backups) {
        Ok(()) => {
            storage::clear_replacement_after_rollback(conn, db_path, job_id)?;
            RollbackOutcome::Restored {
                target: input.target,
            }
        }
        Err(failure) if failure.leftovers.is_empty() => RollbackOutcome::Failed(EngineError::new(
            ErrorCode::ReplacementFailed,
            format!(
                "The replacement could not be restored cleanly: {}",
                failure.detail
            ),
        )),
        Err(failure) => RollbackOutcome::Failed(replacement_backup_remaining_error(&failure)),
    };
    let _ = staging::remove_staging_parent_if_empty(download_root);
    Ok(outcome)
}

/// [`rollback_replacement_for_job`]을 blocking thread에서 실행한다. 되돌리기와
/// 오류 갱신, 기록 비우기는 DB 연결 잠금 아래에서 한 번에 끝난다.
pub(super) async fn roll_back_replacement(
    inner: &Arc<Inner>,
    job_id: &str,
) -> Result<RollbackOutcome, EngineError> {
    let job_id_owned = job_id.to_string();
    inner
        .run_db_op(move |inner| {
            let conn = inner.db.lock();
            rollback_replacement_for_job(&conn, inner.db.path(), Some(inner), &job_id_owned)
        })
        .await
}

/// 시작 때 완료되지 않은 교체 작업의 백업을 상태·최신 여부와 관계없이 먼저
/// 되돌린다. 되돌리지 못한 작업은 `replacement_backup_remaining`으로 실패하고
/// 백업 기록과 최종 이름 예약을 남긴다. 대기열의 작업은 staging에서 이어서
/// 완료한다.
pub(super) fn recover_unfinished_replacements_at_startup(
    conn: &Connection,
    db_path: &Path,
) -> Result<(), EngineError> {
    for loaded_job in storage::load_jobs(conn, db_path)? {
        if loaded_job.backups.is_empty() {
            continue;
        }
        let job_id = &loaded_job.job.id;
        if loaded_job.job.status == JobStatus::Completed {
            // 완료된 작업 행에는 백업 기록이 남지 않는다.
            continue;
        }
        let outcome = match rollback_replacement_for_job(conn, db_path, None, job_id) {
            Ok(outcome) => outcome,
            Err(error) if error.code == ErrorCode::IoError => {
                eprintln!(
                    "HentaiPaw Downloader: could not restore the previous files of Download Job {} on startup: {}",
                    job_id, error.message
                );
                if loaded_job.job.status == JobStatus::Failed {
                    // 이미 실패한 작업에 저장된 오류는 이 io_error로 덮어쓰지 않는다.
                    continue;
                }
                RollbackOutcome::Failed(error)
            }
            Err(error) => return Err(error),
        };
        match outcome {
            RollbackOutcome::Restored { .. } => {}
            RollbackOutcome::Failed(error) => {
                eprintln!(
                    "HentaiPaw Downloader: could not restore the previous files of Download Job {} on startup: {}",
                    job_id, error.message
                );
                let mut failed = loaded_job.job.clone();
                failed.status = JobStatus::Failed;
                failed.error = Some(error);
                failed.output_folder = None;
                failed.output_archive = None;
                storage::update_job_row(conn, db_path, &failed)?;
            }
            RollbackOutcome::NotNeeded => {}
        }
    }
    Ok(())
}

/// 시도가 시작되기 전에 남아 있는 교체 백업을 먼저 되돌린다. 되돌리지 못하면
/// 그 작업을 시작하지 않고 오류로 실패시킨다.
pub(super) async fn roll_back_replacement_before_attempt(
    inner: &Arc<Inner>,
    job_id: &str,
) -> Result<(), EngineError> {
    let job_id_owned = job_id.to_string();
    inner
        .run_db_op(move |inner| {
            let conn = inner.db.lock();
            let outcome =
                rollback_replacement_for_job(&conn, inner.db.path(), Some(inner), &job_id_owned)?;
            match outcome {
                RollbackOutcome::Restored { .. } => Ok(()),
                RollbackOutcome::Failed(error) => Err(error),
                RollbackOutcome::NotNeeded => Ok(()),
            }
        })
        .await
}

/// 같은 Article의 다른 교체 작업이 같은 최종 이름을 예약한 채 백업을 남기고
/// 있으면, 이 작업이 이름을 정하기 전에 그 백업을 먼저 되돌린다. 되돌리지
/// 못한 작업은 건드리지 않으며, 그 최종 이름은 예약으로 남아 다음 이름을 쓴다.
pub(super) async fn roll_back_competing_replacements(
    inner: &Arc<Inner>,
    article_id: u64,
    current_job_id: &str,
    target: &Path,
) -> Result<(), EngineError> {
    let target_key = naming::path_key(target);
    let current_job_id = current_job_id.to_string();
    let candidates = inner
        .run_db_op(move |inner| {
            let connection = inner.db.lock();
            let loaded = storage::load_jobs(&connection, inner.db.path())?;
            Ok(loaded
                .into_iter()
                .filter(|other| {
                    other.job.id != current_job_id
                        && other.job.article_id == article_id
                        && other.job.status != JobStatus::Completed
                        && !other.backups.is_empty()
                        && other
                            .final_folder
                            .as_ref()
                            .is_some_and(|path| naming::path_key(path) == target_key)
                })
                .map(|other| other.job.id)
                .collect::<Vec<_>>())
        })
        .await?;
    for competing_id in candidates {
        inner
            .run_db_op(move |inner| {
                let connection = inner.db.lock();
                rollback_replacement_for_job(
                    &connection,
                    inner.db.path(),
                    Some(inner),
                    &competing_id,
                )?;
                Ok(())
            })
            .await?;
    }
    Ok(())
}

/// 백업 기록이 사라진 상위 작업을 끝없이 기다리지 않기 위해 한 번에 기다리는
/// 최대 시간.
const BACKUP_ANCESTOR_WAIT_SLICE: std::time::Duration = std::time::Duration::from_millis(200);

/// 최종 폴더 후보 위에 폴더 백업이 남은 작업을 정리한다.
///
/// 그 작업이 교체를 공개하는 중이면 한 번에 [`BACKUP_ANCESTOR_WAIT_SLICE`]만
/// 기다리고 돌아가, 호출자가 DB의 백업 기록을 다시 확인하게 한다. 실행 중이
/// 아니면 먼저 되돌려 본다. 되돌리지 못하면 후보를 기록하지 않고
/// `io_error`(`path`는 그 작업의 최종 폴더)로 실패시킨다. 성공하면 호출자가
/// 같은 후보로 확인과 기록을 다시 시도한다.
pub(super) async fn settle_backup_ancestors(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
    blockers: &[storage::BackupAncestor],
) -> Result<(), JobError> {
    let Some(blocker) = blockers.first() else {
        return Ok(());
    };
    if attempt.is_cancelled() {
        return Err(JobError::Stopped);
    }
    let running = {
        let state = inner.state.lock().expect("engine state mutex poisoned");
        state.running.get(&blocker.job_id).cloned()
    };
    if let Some(running) = running {
        // 기다리는 동안에도 이 작업의 일시정지·취소는 바로 받는다.
        if let Ok(result) = tokio::time::timeout(
            BACKUP_ANCESTOR_WAIT_SLICE,
            wait_unless_cancelled(attempt, running.wait_finished()),
        )
        .await
        {
            result?;
        }
        return Ok(());
    }
    match roll_back_replacement(inner, &blocker.job_id).await {
        Ok(RollbackOutcome::Restored { .. }) | Ok(RollbackOutcome::NotNeeded) => Ok(()),
        Ok(RollbackOutcome::Failed(error)) => {
            Err(ancestor_rollback_error(&blocker.final_folder, &error).into())
        }
        Err(error) => Err(ancestor_rollback_error(&blocker.final_folder, &error).into()),
    }
}

/// 상위 폴더 백업 작업을 되돌리지 못해 다른 작업을 실패시킬 때 쓰는 `io_error`.
fn ancestor_rollback_error(final_folder: &Path, error: &EngineError) -> EngineError {
    EngineError::new(
        ErrorCode::IoError,
        format!(
            "Could not save the output under {} because the previous replacement could not be restored: {}",
            final_folder.display(),
            error.message
        ),
    )
    .with_path(final_folder.to_string_lossy())
}
