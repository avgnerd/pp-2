use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;

use tokio::sync::watch;
use tokio::task::JoinSet;
use url::Url;

use super::cleanup::{cleanup_pending_leftovers, cleanup_staging_folder, CleanupRetry};
use super::requests::fetch_with_clearance;
use super::rollback::{
    ended_replacement_error, roll_back_competing_replacements, roll_back_replacement,
    roll_back_replacement_before_attempt, settle_backup_ancestors, RollbackOutcome,
};
use super::slides::{
    accept_slide_body, archive_entries, prepare_fresh_download, prepare_resumed_download,
    record_verified_slide_for_attempt, report_slide_mismatch, PreparedDownload,
    ResumedOutputContext,
};
use super::{
    io_error, wait_unless_cancelled, Attempt, CompletedOutputs, Inner, JobEnding, JobError,
};
use crate::archive::{self, ArchiveError, ArchiveMatch};
use crate::error::{EngineError, ErrorCode};
use crate::model::{JobStatus, OutputMode};
use crate::naming;
use crate::replacement::{self, ReplacementBackups};
use crate::request_slots::{FirstRequestGuard, FirstRequestOrder};
use crate::sidecar;
use crate::staging::{
    self, ArchiveMove, CleanupOutcome, FolderMove, OwnedFinalFolder, OwnedStagingFolder,
    SlideMismatch, SlideRecord,
};
use crate::storage;
use crate::transport::{origin_key, RateLimitWaiter, SiteRequest};

impl Inner {
    /// 폴더를 옮기기 직전에 "취소되지 않았으면 공개 시작"을 한 번에 정한다.
    ///
    /// 일시정지·취소 전이와 같은 DB 연결 잠금 아래에서 취소 깃발을 확인하므로
    /// 취소가 먼저였으면 [`JobError::Stopped`]이고, 아니면 `publishing`을 켠다.
    async fn begin_publishing(self: &Arc<Self>, attempt: &Arc<Attempt>) -> Result<(), JobError> {
        let attempt_for_publish = Arc::clone(attempt);
        self.run_db_for_attempt(attempt, move |_, _| {
            attempt_for_publish.publishing.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await
    }
}

/// 공개가 끝난 Download Job. 완료 기록이 성공한 뒤 빈 staging 부모를 정리할
/// 수 있도록 소유가 확인된 staging 경로를 함께 돌려준다.
struct CompletedDownload {
    outputs: CompletedOutputs,
    staging_folder: OwnedStagingFolder,
    slide_filenames: Vec<String>,
}

pub(super) async fn run_job(
    inner: Arc<Inner>,
    attempt: Arc<Attempt>,
    _worker_done: watch::Receiver<()>,
    first_request: FirstRequestGuard,
) {
    let job_id = attempt.job_id.clone();
    if let Err(error) = roll_back_replacement_before_attempt(&inner, &job_id).await {
        eprintln!(
            "HentaiPaw Downloader: could not roll back the unfinished replacement Download Job {job_id} before starting it: {}",
            error.message
        );
        drop(first_request);
        inner
            .finish_job(attempt, Some(JobEnding::Failed(error)))
            .await;
        return;
    }
    match execute_job(&inner, &attempt, first_request).await {
        Ok(completed) => {
            // 종료 기록이 보이기 전에 표시를 세워, 방금 끝난 작업을 정리하려는
            // 명령이 worker의 백업·staging 정리와 겹치지 않게 한다.
            let post_processing = inner.begin_post_processing(&job_id);
            inner
                .finish_job(
                    Arc::clone(&attempt),
                    Some(JobEnding::Completed(completed.outputs)),
                )
                .await;
            // 완료 기록이 실제로 저장된 경우에만 staging 파일과 빈 부모를 지운다.
            // `.cbz`만 만든 작업은 staging이 아직 Slide를 갖고 있고, 폴더를 옮긴
            // 작업은 기록된 경로에 파일이 없다.
            let Some(final_job) = inner.job(&job_id) else {
                return;
            };
            if final_job.status == JobStatus::Completed {
                let mut retries = cleanup_pending_leftovers(&inner).await;
                let staging = completed.staging_folder;
                let slide_filenames = completed.slide_filenames;
                let retry_staging = staging.clone();
                let retry_filenames = slide_filenames.clone();
                let result = inner
                    .run_file_op(move || cleanup_staging_folder(&staging, &slide_filenames))
                    .await;
                match result {
                    Ok(CleanupOutcome::Done) => {}
                    Ok(CleanupOutcome::Retry) => {
                        retries.push(CleanupRetry::Staging {
                            staging: retry_staging,
                            slide_filenames: retry_filenames,
                        });
                    }
                    Err(error) => eprintln!(
                        "HentaiPaw Downloader: could not remove staging after completion: {error}"
                    ),
                }
                drop(post_processing);
                for retry in retries {
                    inner.spawn_cleanup_retry(retry);
                }
            }
        }
        Err(JobError::Stopped) => {
            if inner.job(&job_id).is_some_and(|job| job.is_replacement) {
                match roll_back_replacement(&inner, &job_id).await {
                    Ok(RollbackOutcome::Failed(error)) => eprintln!(
                        "HentaiPaw Downloader: could not roll back a stopped replacement Download Job {job_id}: {}",
                        error.message
                    ),
                    Err(error) => eprintln!(
                        "HentaiPaw Downloader: could not roll back a stopped replacement Download Job {job_id}: {error}"
                    ),
                    _ => {}
                }
            }
            inner.finish_job(attempt, None).await;
        }
        Err(JobError::Failed(error)) => {
            let job_is_replacement = inner.job(&job_id).is_some_and(|job| job.is_replacement);
            let error = if job_is_replacement {
                let rollback = roll_back_replacement(&inner, &job_id).await;
                ended_replacement_error(&job_id, error, rollback)
            } else {
                error
            };
            inner
                .finish_job(attempt, Some(JobEnding::Failed(error)))
                .await;
        }
    }
}

/// 요청 대기와 DB 쓰기의 취소 확인은 각 도우미가 맡고, 폴더를 옮기기 직전의
/// 공개 시작만 여기서 따로 확인한다. 그 밖의 파일 작업 중 취소되면 다음
/// 도우미나 공개 시작 확인에서 `Stopped`가 되고, worker가 끝난 뒤 정리된다.
async fn execute_job(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
    first_request: FirstRequestGuard,
) -> Result<CompletedDownload, JobError> {
    let job_id = attempt.job_id.as_str();
    let Some(current) = inner.job(job_id) else {
        return Err(EngineError::new(
            ErrorCode::InternalError,
            format!("Download Job {job_id} disappeared before it started."),
        )
        .into());
    };
    let article_id = current.article_id;
    let captured = inner.job_settings(job_id).ok_or_else(|| {
        EngineError::new(
            ErrorCode::InternalError,
            format!("Download Job {job_id} has no captured download root."),
        )
    })?;
    let download_root = captured.download_root.clone();
    let mode = captured.output_mode;
    let is_replacement = current.is_replacement;
    let stored_source_url = current.source_url.clone();
    let stored_metadata = current.metadata.clone();
    let record = {
        let job_id = job_id.to_string();
        let root = download_root.clone();
        let template = captured.output_template.clone();
        let metadata = current.metadata.clone();
        inner
            .run_db_op(move |inner| {
                let connection = inner.db.lock();
                storage::load_stored_record(
                    &connection,
                    inner.db.path(),
                    &job_id,
                    &root,
                    &template,
                    metadata.as_ref(),
                )
            })
            .await?
    };
    let prepared = match record {
        storage::StoredRecord::Absent => {
            prepare_fresh_download(
                inner,
                job_id,
                current,
                article_id,
                &download_root,
                attempt,
                first_request.ticket(),
            )
            .await?
        }
        storage::StoredRecord::Valid(sequence) => {
            first_request.release();
            prepare_resumed_download(
                inner,
                job_id,
                article_id,
                &download_root,
                sequence,
                attempt,
                ResumedOutputContext {
                    captured: &captured,
                    metadata: stored_metadata.as_ref(),
                    source_url: &stored_source_url,
                },
            )
            .await?
        }
        storage::StoredRecord::Invalid(error) => return Err(error.into()),
    };
    let (staging_folder, mut slides, verified, mut recorded_final) = match prepared {
        PreparedDownload::AlreadyPublished {
            outputs,
            staging_folder,
            slide_filenames,
        } => {
            inner.begin_publishing(attempt).await?;
            return Ok(CompletedDownload {
                outputs,
                staging_folder,
                slide_filenames,
            });
        }
        PreparedDownload::Ready {
            staging_folder,
            slides,
            verified,
            recorded_final,
        } => (staging_folder, slides, verified, recorded_final),
    };
    let pending = slides
        .iter()
        .enumerate()
        .filter(|(_, slide)| !verified.contains(&slide.index))
        .map(|(position, slide)| {
            (
                position,
                slide.index,
                slide.url.clone(),
                slide.filename.clone(),
            )
        })
        .collect::<Vec<_>>();
    download_pending_slides(inner, attempt, &staging_folder, &mut slides, pending).await?;

    // 모든 **Slide**가 검증되면 staging에 파일이 모두 있고 크기가 맞는지 다시 본다.
    let mismatch = {
        let staging_for_check = staging_folder.clone();
        let slides_for_check = slides.clone();
        inner
            .run_file_op(move || staging_for_check.check_sizes(&slides_for_check))
            .await?
    };
    if let Some(mismatch) = mismatch {
        return Err(
            report_slide_mismatch(inner, job_id, &staging_folder, mismatch, attempt)
                .await?
                .into(),
        );
    }

    // 모든 Slide 검증을 마쳤다. Metadata Sidecar와 `.cbz`는 작업을 추가할 때
    // 캡처한 설정대로 만들고, Sidecar 바이트는 `.cbz`와 폴더가 함께 쓴다.
    let Some(job) = inner.job(job_id) else {
        return Err(EngineError::new(
            ErrorCode::InternalError,
            format!("Download Job {job_id} disappeared before its Metadata Sidecars were written."),
        )
        .into());
    };
    let Some(metadata) = job.metadata else {
        return Err(EngineError::new(
            ErrorCode::InternalError,
            format!(
                "Download Job {job_id} has no stored Article metadata for its Metadata Sidecars."
            ),
        )
        .into());
    };
    let source_url = job.source_url;
    let slide_count = u32::try_from(slides.len()).unwrap_or(u32::MAX);
    let sidecars = if captured.metadata_sidecars {
        sidecar::metadata_sidecars(&metadata, &source_url, slide_count)
    } else {
        Vec::new()
    };
    if !sidecars.is_empty() {
        let staging_for_sidecars = staging_folder.clone();
        let sidecars_for_write = sidecars.clone();
        inner
            .run_file_op(move || staging_for_sidecars.write_metadata_sidecars(&sidecars_for_write))
            .await?;
    }

    let slide_filenames = slides
        .iter()
        .map(|slide| slide.filename.clone())
        .collect::<Vec<_>>();
    let expected_entries = mode
        .writes_archive()
        .then(|| archive_entries(&slides, &sidecars));
    // `.cbz` 만들기·검증은 앱 전체에서 한 번에 하나만 한다. 차례를 기다리는
    // 동안에도 일시정지·취소는 즉시 통한다. 다른 작업의 Slide 다운로드는 이
    // 차례를 기다리지 않는다.
    if let Some(expected) = &expected_entries {
        let turn = wait_unless_cancelled(attempt, inner.archive_turn.lock()).await?;
        let mut archive_restored = false;
        if let Some(recorded) = &recorded_final {
            let final_archive = naming::archive_path(recorded.path());
            let path_for_check = final_archive.clone();
            let expected_for_check = expected.clone();
            let attempt_for_cancel = Arc::clone(attempt);
            let matches = inner
                .run_file_op(move || {
                    archive::matches(&path_for_check, &expected_for_check, &|| {
                        attempt_for_cancel.is_cancelled()
                    })
                })
                .await?;
            match matches {
                ArchiveMatch::Matches if mode == OutputMode::Cbz => {
                    // `.cbz`를 놓은 뒤 완료 기록을 커밋하기 전에 멈춘 작업이다.
                    // staging이 남아 있어도 결과물은 이미 제자리에 있다.
                    let outputs = CompletedOutputs::for_mode(mode, recorded.path());
                    drop(turn);
                    inner.begin_publishing(attempt).await?;
                    return Ok(CompletedDownload {
                        outputs,
                        staging_folder,
                        slide_filenames,
                    });
                }
                ArchiveMatch::Matches => {
                    // `folderAndCbz`에서 staging이 남아 있다는 것은 폴더를 아직
                    // 옮기지 않았다는 뜻이다. 폴더 공개는 staging의 이름 바꾸기라서
                    // staging이 남은 채 폴더까지 일치할 수는 없다. `.cbz`만 먼저
                    // 놓인 채 앱이 종료된 경우이므로 staging으로 되돌린다.
                    let staging_for_restore = staging_folder.clone();
                    let source = final_archive.clone();
                    inner
                        .run_file_op(move || staging_for_restore.restore_archive_from(&source))
                        .await?;
                    archive_restored = true;
                }
                ArchiveMatch::Differs => {}
                ArchiveMatch::Cancelled => {
                    drop(turn);
                    return Err(JobError::Stopped);
                }
            }
        }
        if !archive_restored {
            let staging_for_build = staging_folder.clone();
            let slides_for_build = slides.clone();
            let sidecars_for_build = sidecars.clone();
            let attempt_for_cancel = Arc::clone(attempt);
            let outcome = inner
                .run_file_op(move || {
                    Ok(staging_for_build.build_archive(
                        &slides_for_build,
                        &sidecars_for_build,
                        &|| attempt_for_cancel.is_cancelled(),
                    ))
                })
                .await?;
            drop(turn);
            match outcome {
                Ok(()) => {}
                Err(ArchiveError::Cancelled) => return Err(JobError::Stopped),
                Err(ArchiveError::SlideMismatch {
                    index,
                    filename,
                    detail,
                }) => {
                    let mismatch = SlideMismatch {
                        index,
                        path: staging_folder.path().join(filename),
                        detail,
                    };
                    return Err(report_slide_mismatch(
                        inner,
                        job_id,
                        &staging_folder,
                        mismatch,
                        attempt,
                    )
                    .await?
                    .into());
                }
                Err(ArchiveError::Mismatch(detail)) => {
                    let part = staging_folder.archive_part_path();
                    return Err(io_error(format!(
                        "The archive {} failed verification: {detail}",
                        part.display()
                    ))
                    .with_path(part.to_string_lossy())
                    .into());
                }
                Err(ArchiveError::Io(error)) => return Err(error.into()),
            }
        } else {
            drop(turn);
        }
    }

    // 교체 작업은 파일 삭제의 확인~휴지통 이동이 끝날 때까지 최종 이름 계획과
    // 공개를 시작하지 않는다. 일반 작업은 삭제 중인 이름만 예약 집합에 더해
    // 피하고, 다른 이름을 향한 이름 경합은 기존 DB 예약 그대로 둔다.
    let _deletion_turn = if is_replacement {
        Some(wait_unless_cancelled(attempt, inner.deletion_gate.lock()).await?)
    } else {
        None
    };
    let template = captured.output_template.clone();
    // 교체 작업이면 새 설정의 기본 이름이 이전 결과물과 겹치는지 먼저 계획하고,
    // 예약과 공개 시작을 한 트랜잭션에서 정한다. 이 트랜잭션 전에는 이전
    // 결과물을 건드리지 않으므로 일시정지·취소는 그대로 이전 결과물을 남긴다.
    if is_replacement && recorded_final.is_none() {
        let history = inner
            .run_db_op(|inner| {
                let connection = inner.db.lock();
                storage::read_completed_history(&connection, inner.db.path())
            })
            .await?;
        let target_for_competitors = {
            let root_for_target = download_root.clone();
            let template_for_target = template.clone();
            let metadata_for_target = metadata.clone();
            let history_for_target = history.clone();
            inner
                .run_file_op(move || {
                    replacement::replacement_target(
                        &root_for_target,
                        &template_for_target,
                        &metadata_for_target,
                        mode,
                        &history_for_target,
                    )
                })
                .await?
        };
        if let Some(target) = target_for_competitors.as_deref() {
            roll_back_competing_replacements(inner, article_id, job_id, target).await?;
        }
        let root_for_plan = download_root.clone();
        let template_for_plan = template.clone();
        let metadata_for_plan = metadata.clone();
        let job_id_for_plan = job_id.to_string();
        let plan = inner
            .run_file_op(move || {
                replacement::plan_replacement(
                    &root_for_plan,
                    &template_for_plan,
                    &metadata_for_plan,
                    mode,
                    &job_id_for_plan,
                    &history,
                )
            })
            .await?;
        if let Some(plan) = plan {
            let target_for_claim = plan.target.clone();
            let backups_for_claim = plan.backups.clone();
            let job_id_owned = job_id.to_string();
            let attempt_for_publish = Arc::clone(attempt);
            let claimed = loop {
                let outcome = inner
                    .run_db_for_attempt(attempt, {
                        let target_for_claim = target_for_claim.clone();
                        let backups_for_claim = backups_for_claim.clone();
                        let job_id_owned = job_id_owned.clone();
                        let attempt_for_publish = Arc::clone(&attempt_for_publish);
                        move |inner, connection| {
                            let claim = storage::begin_replacement_publishing(
                                connection,
                                inner.db.path(),
                                &job_id_owned,
                                &target_for_claim,
                                mode,
                                &backups_for_claim,
                            )?;
                            if matches!(&claim, storage::FinalFolderClaim::Claimed) {
                                attempt_for_publish.publishing.store(true, Ordering::SeqCst);
                            }
                            Ok(claim)
                        }
                    })
                    .await?;
                match outcome {
                    storage::FinalFolderClaim::Claimed => break true,
                    storage::FinalFolderClaim::Taken => break false,
                    storage::FinalFolderClaim::Blocked(blockers) => {
                        settle_backup_ancestors(inner, attempt, &blockers).await?;
                    }
                }
            };
            if claimed {
                let target = staging::recover_final_folder(
                    &download_root,
                    &template,
                    &metadata,
                    &plan.target,
                )
                .map_err(|detail| io_error(detail).with_path(plan.target.to_string_lossy()))?;
                return publish_replacement_target(
                    inner,
                    attempt,
                    job_id,
                    ReplacementPublish {
                        download_root: &download_root,
                        staging: &staging_folder,
                        target,
                        backups: &plan.backups,
                        old_folder_slide_count: plan.old_folder_slide_count,
                        slides: &slides,
                        mode,
                    },
                )
                .await;
            }
        }
    }
    // 최종 경로를 기록한 뒤 결과물을 공개한다. 그 사이 대상이 생겼거나 다른
    // 작업이 같은 이름을 먼저 기록했으면 다음 이름을 골라 다시 기록한다.
    // 예약 재확인과 기록은 같은 DB 트랜잭션이며 파일 작업 동안 잠금을 잡지 않는다.
    loop {
        let mut reserved = {
            let job_id_owned = job_id.to_string();
            inner
                .run_db_op(move |inner| {
                    let connection = inner.db.lock();
                    storage::reserved_final_folders(&connection, inner.db.path(), &job_id_owned)
                })
                .await?
        }
        .iter()
        .map(|path| naming::path_key(path))
        .collect::<HashSet<String>>();
        reserved.extend(inner.deleting_output_keys());
        let root_for_choice = download_root.clone();
        let template_for_choice = template.clone();
        let metadata_for_choice = metadata.clone();
        let candidate = inner
            .run_file_op(move || {
                staging::next_free_final_folder(
                    &root_for_choice,
                    &template_for_choice,
                    &metadata_for_choice,
                    mode,
                    &reserved,
                )
            })
            .await?;
        let candidate_path = candidate.path().to_path_buf();
        let claimed =
            if recorded_final.as_ref().map(OwnedFinalFolder::path) == Some(candidate.path()) {
                // 이미 기록된 최종 경로는 다시 쓰지 않는다. 같은 상위 백업 확인만
                // 거치며, 확인 뒤 다른 작업이 이 경로 위로 교체를 시작하는 것은
                // 이미 기록된 최종 경로 예약이 막는다.
                loop {
                    let candidate_for_check = candidate_path.clone();
                    let job_id_owned = job_id.to_string();
                    let blockers = inner
                        .run_db_for_attempt(attempt, move |inner, connection| {
                            storage::backup_folder_ancestors(
                                connection,
                                inner.db.path(),
                                &job_id_owned,
                                &candidate_for_check,
                            )
                        })
                        .await?;
                    if blockers.is_empty() {
                        break true;
                    }
                    settle_backup_ancestors(inner, attempt, &blockers).await?;
                }
            } else {
                loop {
                    let candidate_for_claim_path = candidate_path.clone();
                    let job_id_owned = job_id.to_string();
                    let outcome = inner
                        .run_db_for_attempt(attempt, move |inner, connection| {
                            if inner.is_output_path_deleting(&candidate_for_claim_path) {
                                return Ok(storage::FinalFolderClaim::Taken);
                            }
                            storage::claim_final_folder(
                                connection,
                                inner.db.path(),
                                &job_id_owned,
                                &candidate_for_claim_path,
                                mode,
                            )
                        })
                        .await?;
                    match outcome {
                        storage::FinalFolderClaim::Claimed => break true,
                        storage::FinalFolderClaim::Taken => break false,
                        storage::FinalFolderClaim::Blocked(blockers) => {
                            settle_backup_ancestors(inner, attempt, &blockers).await?;
                        }
                    }
                }
            };
        if !claimed {
            continue;
        }
        // 이번 반복에서 기록한 최종 경로가 DB의 마지막 기록이다. 다음 반복에서
        // 이름이 다시 바뀌지 않았다면 이 값을 기준으로 이미 기록된 경로인지 본다.
        recorded_final = Some(candidate.clone());
        // 결과물을 놓기 직전에 DB 연결 잠금 안에서 취소되지 않았음을 확인하고
        // 공개를 시작한다. 공개가 시작된 뒤의 일시정지·취소는 상태를 바꾸지 않고
        // 이 시도가 끝나기를 기다린다.
        inner.begin_publishing(attempt).await?;
        // `.cbz`를 만드는 모드면 먼저 `.cbz`를 놓는다. 폴더를 옮기지 못하면
        // 이 결과물을 staging으로 되돌린다.
        let mut placed_archive: Option<PathBuf> = None;
        if mode.writes_archive() {
            let staging_for_archive = staging_folder.clone();
            let target_for_archive = candidate.clone();
            let outcome = inner
                .run_file_op(move || {
                    Ok(staging_for_archive.publish_archive(&target_for_archive, mode))
                })
                .await?;
            match outcome {
                ArchiveMove::Moved => {
                    placed_archive = Some(naming::archive_path(candidate.path()));
                }
                ArchiveMove::TargetExists => continue,
                ArchiveMove::Failed(error) => return Err(error.into()),
            }
        }
        if !mode.writes_folder() {
            return Ok(CompletedDownload {
                outputs: CompletedOutputs::for_mode(mode, candidate.path()),
                staging_folder,
                slide_filenames,
            });
        }
        let staging_for_move = staging_folder.clone();
        let target_for_move = candidate.clone();
        let slides_for_move = slides.clone();
        let outcome = inner
            .run_file_op(move || Ok(staging_for_move.publish(&target_for_move, &slides_for_move)))
            .await?;
        match outcome {
            FolderMove::Moved => {
                return Ok(CompletedDownload {
                    outputs: CompletedOutputs::for_mode(mode, candidate.path()),
                    staging_folder,
                    slide_filenames,
                });
            }
            FolderMove::TargetExists => {
                // 폴더 이름이 그 사이 겹쳤다. 먼저 놓은 `.cbz`를 옛 이름에 남기지
                // 않고 staging으로 되돌린 뒤 둘 다 새 이름으로 간다.
                if let Some(archive) = &placed_archive {
                    restore_published_archive(inner, &staging_folder, archive).await?;
                }
                continue;
            }
            FolderMove::Mismatch(mismatch) => {
                if let Some(archive) = &placed_archive {
                    if let Err(error) =
                        restore_published_archive(inner, &staging_folder, archive).await
                    {
                        eprintln!(
                            "HentaiPaw Downloader: could not restore the archive after a Slide mismatch: {error}"
                        );
                    }
                }
                return Err(report_slide_mismatch(
                    inner,
                    job_id,
                    &staging_folder,
                    mismatch,
                    attempt,
                )
                .await?
                .into());
            }
            FolderMove::Failed(error) => {
                if let Some(archive) = &placed_archive {
                    if let Err(restore_error) =
                        restore_published_archive(inner, &staging_folder, archive).await
                    {
                        eprintln!(
                            "HentaiPaw Downloader: could not restore the archive after a folder publish failure: {restore_error}"
                        );
                    }
                }
                return Err(error.into());
            }
        }
    }
}

type SlideTaskOutcome = (String, Result<(usize, u64, u32), JobError>);

/// 남은 **Slide**를 서버마다 설정된 수만큼 시작해 파일로 쓰고 검증 기록을 남긴다.
///
/// 실제 동시 전송 수는 전송 계층의 자리 배정이 작업별 한도로 막는다. 자리나
/// `429`를 기다리는 **Slide**는 전송 자리를 쓰지 않아 다른 서버의 **Slide**를
/// 막지 않는다. 시작한 **Slide**는 파일 쓰기와 검증 기록을 마칠 때까지 시작
/// 창에 남아 받아 둔 본문이 한없이 쌓이지 않는다. 같은 서버로 가는 **Slide**는
/// Slide Sequence 순서대로 전송을 시작한다.
///
/// 한 **Slide**가 실패하면 새 **Slide**를 시작하지 않고 이미 시작한 **Slide**의
/// 요청만 중단한 뒤, 시작한 파일 쓰기와 검증 기록이 모두 끝날 때까지 기다려
/// 처음 난 오류 하나를 돌려준다.
async fn download_pending_slides(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
    staging_folder: &OwnedStagingFolder,
    slides: &mut [SlideRecord],
    pending: Vec<(usize, u32, Url, String)>,
) -> Result<(), JobError> {
    let mut slide_limit = inner.slide_limit_tx.subscribe();
    let mut tasks: JoinSet<SlideTaskOutcome> = JoinSet::new();
    let mut started = vec![false; pending.len()];
    let mut remaining = pending.len();
    let mut started_by_origin: HashMap<String, usize> = HashMap::new();
    // 같은 서버로 가는 Slide끼리 Slide Sequence 순서를 지킨다. 각 서버의
    // 차례 표는 그 요청이 실제로 전송 단계에 들어갈 때까지(또는 태스크가
    // 끝날 때까지) 유지되어, 자리 대기열에서 밀려났다 다시 들어가도 순서가
    // 유지된다. 서버가 다른 Slide는 서로의 429 대기를 기다리지 않는다.
    let mut origin_orders: HashMap<String, Arc<FirstRequestOrder>> = HashMap::new();
    let mut first_error: Option<JobError> = None;
    loop {
        if first_error.is_none() && !attempt.is_stopped() {
            let limit = *slide_limit.borrow() as usize;
            for (pending_index, (position, index, url, filename)) in pending.iter().enumerate() {
                if started[pending_index] {
                    continue;
                }
                let origin = origin_key(url);
                if started_by_origin.get(&origin).copied().unwrap_or(0) >= limit {
                    continue;
                }
                started[pending_index] = true;
                remaining -= 1;
                *started_by_origin.entry(origin.clone()).or_insert(0) += 1;
                let position = *position;
                let index = *index;
                let url = url.clone();
                let filename = filename.clone();
                let order = Arc::clone(
                    origin_orders
                        .entry(origin.clone())
                        .or_insert_with(FirstRequestOrder::new),
                );
                let ticket = order.register();
                let ticket_guard = FirstRequestGuard::new(Arc::clone(&ticket));
                let inner_task = Arc::clone(inner);
                let attempt_task = Arc::clone(attempt);
                let staging_task = staging_folder.clone();
                let job_id_task = attempt.job_id.clone();
                let slide_task = inner.slide_tasks.enter();
                let origin_task = origin;
                tasks.spawn(async move {
                    let _slide_task = slide_task;
                    let _ticket_guard = ticket_guard;
                    let label = format!("Slide {index} ({url})");
                    let result: Result<(usize, u64, u32), JobError> = async {
                        let response = fetch_with_clearance(
                            &inner_task,
                            SiteRequest::slide(url.clone()),
                            &label,
                            Some(index),
                            &attempt_task,
                            RateLimitWaiter::Job(job_id_task.clone()),
                            Some(ticket),
                        )
                        .await?;
                        accept_slide_body(index, &url, &response.bytes)?;
                        let bytes = response.bytes;
                        // 파일 쓰기·sync·이름 바꾸기는 DB 연결 잠금이나 상태 잠금 없이
                        // blocking thread에서 끝낸다. 이 작업이 끝날 때까지 한 Slide의
                        // 자리를 쥐고 있어 받아 둔 본문이 한없이 쌓이지 않는다.
                        let staging_for_write = staging_task;
                        let written = inner_task
                            .run_file_op(move || {
                                staging_for_write.write_slide(index, &filename, &bytes)
                            })
                            .await?;
                        let byte_count = written.byte_count;
                        let crc32 = written.crc32;
                        record_verified_slide_for_attempt(
                            &inner_task,
                            &job_id_task,
                            index,
                            written,
                            &attempt_task,
                        )
                        .await?;
                        Ok((position, byte_count, crc32))
                    }
                    .await;
                    if matches!(result, Err(JobError::Failed(_))) {
                        attempt_task.halt();
                    }
                    (origin_task, result)
                });
            }
        }
        if tasks.is_empty() {
            break;
        }
        tokio::select! {
            biased;
            joined = tasks.join_next() => {
                match joined {
                    Some(Ok((origin, result))) => {
                        *started_by_origin
                            .get_mut(&origin)
                            .expect("a finished Slide's origin was started") -= 1;
                        match result {
                            Ok((position, byte_count, crc32)) => {
                                // DB 기록이 커밋된 뒤에만 메모리의 Slide 기록을 맞춘다.
                                slides[position].byte_count = Some(byte_count);
                                slides[position].crc32 = Some(crc32);
                            }
                            Err(error) => {
                                match (&first_error, &error) {
                                    // 처음 난 진짜 오류를 유지하고, 형제 중단으로 받은
                                    // Stopped가 먼저 왔더라도 뒤에 온 실패로 바꾼다.
                                    (Some(JobError::Failed(_)), _) => {}
                                    _ => first_error = Some(error),
                                }
                            }
                        }
                    }
                    Some(Err(join_error)) if first_error.is_none() => {
                        attempt.halt();
                        first_error = Some(JobError::Failed(EngineError::new(
                            ErrorCode::InternalError,
                            format!("A Slide worker did not finish: {join_error}"),
                        )));
                    }
                    Some(Err(_)) | None => {}
                }
            }
            changed = slide_limit.changed(),
                if first_error.is_none()
                    && !attempt.is_stopped()
                    && remaining > 0 =>
            {
                let _ = changed;
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    if attempt.is_stopped() {
        return Err(JobError::Stopped);
    }
    Ok(())
}

/// 폴더 공개가 끝나지 않아 먼저 놓은 `.cbz`를 staging의 `.cbz.part`로 되돌린다.
async fn restore_published_archive(
    inner: &Arc<Inner>,
    staging_folder: &OwnedStagingFolder,
    archive: &Path,
) -> Result<(), EngineError> {
    let staging_for_restore = staging_folder.clone();
    let source = archive.to_path_buf();
    inner
        .run_file_op(move || staging_for_restore.restore_archive_from(&source))
        .await
}

/// 이미 시작된 교체 작업의 나머지 공개 단계를 이어서 한다.
///
/// 먼저 이전 결과물을 백업으로 옮기고(이미 옮긴 쪽은 건너뜀), `.cbz`를 만드는
/// 모드면 새 `.cbz`를, 폴더를 만드는 모드면 새 폴더를 최종 이름에 놓는다.
/// 여기서 실패하면 호출자가 공개를 되돌리고 `replacement_failed` 또는
/// `replacement_backup_remaining`으로 끝낸다.
struct ReplacementPublish<'a> {
    download_root: &'a Path,
    staging: &'a OwnedStagingFolder,
    target: OwnedFinalFolder,
    backups: &'a ReplacementBackups,
    old_folder_slide_count: Option<u32>,
    slides: &'a [SlideRecord],
    mode: OutputMode,
}

async fn publish_replacement_target(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
    job_id: &str,
    publication: ReplacementPublish<'_>,
) -> Result<CompletedDownload, JobError> {
    let ReplacementPublish {
        download_root,
        staging,
        target,
        backups,
        old_folder_slide_count,
        slides,
        mode,
    } = publication;
    let target_for_backup = target.clone();
    let backups_for_move = backups.clone();
    let job_id_for_backup = job_id.to_string();
    let download_root_for_backup = download_root.to_path_buf();
    inner
        .run_file_op(move || {
            replacement::take_old_outputs(
                &download_root_for_backup,
                target_for_backup.path(),
                &job_id_for_backup,
                &backups_for_move,
                old_folder_slide_count,
            )
        })
        .await?;
    if mode.writes_archive() {
        let staging_for_archive = staging.clone();
        let target_for_archive = target.clone();
        let outcome = inner
            .run_file_op(move || Ok(staging_for_archive.publish_archive(&target_for_archive, mode)))
            .await?;
        match outcome {
            ArchiveMove::Moved => {}
            ArchiveMove::TargetExists => {
                return Err(io_error(format!(
                    "Could not place the replacement archive {} because the path appeared.",
                    naming::archive_path(target.path()).display()
                ))
                .with_path(naming::archive_path(target.path()).to_string_lossy())
                .into());
            }
            ArchiveMove::Failed(error) => return Err(error.into()),
        }
    }
    if mode.writes_folder() {
        let staging_for_move = staging.clone();
        let target_for_move = target.clone();
        let slides_for_move = slides.to_vec();
        let outcome = inner
            .run_file_op(move || Ok(staging_for_move.publish(&target_for_move, &slides_for_move)))
            .await?;
        match outcome {
            FolderMove::Moved => {}
            FolderMove::TargetExists => {
                return Err(io_error(format!(
                    "Could not place the replacement folder {} because the path appeared.",
                    target.path().display()
                ))
                .with_path(target.path().to_string_lossy())
                .into());
            }
            FolderMove::Mismatch(mismatch) => {
                return Err(
                    report_slide_mismatch(inner, job_id, staging, mismatch, attempt)
                        .await?
                        .into(),
                );
            }
            FolderMove::Failed(error) => return Err(error.into()),
        }
    }
    Ok(CompletedDownload {
        outputs: CompletedOutputs::for_mode(mode, target.path()),
        staging_folder: staging.clone(),
        slide_filenames: slides.iter().map(|slide| slide.filename.clone()).collect(),
    })
}
