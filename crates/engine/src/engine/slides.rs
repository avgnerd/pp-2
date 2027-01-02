use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use url::Url;

use super::requests::fetch_with_clearance;
use super::{
    configuration_error, decode_html, io_error, site_layout_job_error, wait_unless_cancelled,
    Attempt, CompletedOutputs, Inner, JobError,
};
use crate::archive::{self, ArchiveEntry, ArchiveMatch};
use crate::article::parse_article_metadata;
use crate::error::{EngineError, ErrorCode, SiteLayoutError};
use crate::model::{ArticleMetadata, DownloadJob, JobProgress, JobSettings, JobStatus};
use crate::naming;
use crate::request_slots::FirstRequestTicket;
use crate::sidecar;
use crate::staging::{
    self, OwnedFinalFolder, OwnedStagingFolder, SlideMismatch, SlideRecord, WrittenSlide,
};
use crate::storage;
use crate::transport::{RateLimitWaiter, SiteRequest};
use crate::viewer::parse_slide_sequence;

impl Inner {
    async fn commit_job_for_attempt(
        self: &Arc<Self>,
        job: DownloadJob,
        attempt: &Arc<Attempt>,
    ) -> Result<(), JobError> {
        self.run_db_for_attempt(attempt, move |inner, connection| {
            storage::update_job_row(connection, inner.db.path(), &job)?;
            let mut state = inner.state.lock().expect("engine state mutex poisoned");
            let Some(existing) = state.jobs.iter_mut().find(|existing| existing.id == job.id)
            else {
                return Err(EngineError::new(
                    ErrorCode::InternalError,
                    format!(
                        "Download Job {} disappeared while it was being saved.",
                        job.id
                    ),
                ));
            };
            *existing = job;
            inner.publish_locked(&mut state);
            Ok(())
        })
        .await
    }

    /// **Slide Sequence**를 DB에 기록하고 같은 내용을 상태에 적용해 스냅샷을
    /// 한 번 발행한다. DB 연결 잠금을 먼저 쥐고 상태 잠금은 SQLite 작업이
    /// 끝난 뒤에만 잡는다.
    async fn save_sequence_for_attempt(
        self: &Arc<Self>,
        job: DownloadJob,
        staging_folder: PathBuf,
        slides: Vec<(Url, String)>,
        attempt: &Arc<Attempt>,
    ) -> Result<(), JobError> {
        self.run_db_for_attempt(attempt, move |inner, connection| {
            storage::persist_slide_sequence(
                connection,
                inner.db.path(),
                &job,
                &staging_folder,
                &slides,
            )?;
            let mut state = inner.state.lock().expect("engine state mutex poisoned");
            let Some(existing) = state.jobs.iter_mut().find(|existing| existing.id == job.id)
            else {
                return Err(EngineError::new(
                    ErrorCode::InternalError,
                    format!(
                        "Download Job {} disappeared while its Slide Sequence was being saved.",
                        job.id
                    ),
                ));
            };
            *existing = job;
            inner.publish_locked(&mut state);
            Ok(())
        })
        .await
    }

    /// 검증 기록이 커밋된 **Slide** 수로 진행률을 갱신한다.
    ///
    /// 호출자는 DB 연결 잠금을 쥐고 있어야 한다. 진행률은 커밋된 검증 기록과
    /// 같은 SQLite 트랜잭션 뒤에 메모리 상태에 적용해, 그 사이에 들어온
    /// 일시정지 전이가 뒤처진 진행률을 저장하지 않게 한다. 받아 둔 **Slide**가
    /// 없던 작업에 처음으로 **Slide**가 생기면 화면이 다음 진행률 간격을
    /// 기다리지 않고 알 수 있도록 상태 변경과 같은 전체 Snapshot을 즉시
    /// 발행한다. 그 뒤 증가는 단일 진행률 발행기가 간격을 지켜 발행한다.
    fn update_progress_locked(&self, job_id: &str, completed: u32) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
            return;
        };
        let first_verified_slide = job.progress.completed == 0 && completed > 0;
        job.progress.completed = completed;
        if first_verified_slide {
            self.publish_locked(&mut state);
        }
    }

    /// 복구한 작업이 이어서 내려받기 시작함을 표시한다.
    ///
    /// 검증된 **Slide** 수에서 이어지는 진행률과 상태만 메모리에 적용한다.
    /// 복구 경로에서는 이 시점에 추가 DB 쓰기를 하지 않아 끝나지 않은 작업의
    /// 기록을 불필요하게 막지 않는다.
    /// 일시정지·취소가 먼저 받아들여졌으면 상태가 이미 `paused`·`cancelled`라
    /// 아래 상태 확인에서 빠진다.
    fn mark_downloading(&self, job_id: &str, completed: u32, total: u32) {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id) else {
            return;
        };
        if !matches!(job.status, JobStatus::Resolving | JobStatus::Downloading) {
            return;
        }
        job.status = JobStatus::Downloading;
        job.error = None;
        job.output_folder = None;
        job.output_archive = None;
        job.progress = JobProgress {
            completed,
            total: Some(total),
            bytes_per_second: None,
        };
        self.publish_locked(&mut state);
    }
}

/// [처음부터 하기]와 [저장된 **Slide Sequence**로 복구하기]가 공통으로
/// 이어받는 준비 결과.
pub(super) enum PreparedDownload {
    /// 공개할 준비가 된 staging과 검증된 **Slide** 집합.
    Ready {
        staging_folder: OwnedStagingFolder,
        slides: Vec<SlideRecord>,
        verified: HashSet<u32>,
        recorded_final: Option<OwnedFinalFolder>,
    },
    /// 이 모드의 결과물이 이미 모두 제자리에 있고 내용도 기록과 맞아
    /// 네트워크 요청 없이 완료만 기록하면 되는 경우.
    AlreadyPublished {
        outputs: CompletedOutputs,
        staging_folder: OwnedStagingFolder,
        slide_filenames: Vec<String>,
    },
}

/// 검증된 **Slide**와 **Metadata Sidecar**에서 `.cbz`가 가져야 할 항목 목록을
/// 순서대로 만든다. **Slide**는 **Slide Sequence** 순서, 그 뒤에 Sidecar 순서다.
pub(super) fn archive_entries(
    slides: &[SlideRecord],
    sidecars: &[(String, Vec<u8>)],
) -> Vec<ArchiveEntry> {
    let mut entries = Vec::with_capacity(slides.len() + sidecars.len());
    for slide in slides {
        entries.push(ArchiveEntry {
            name: slide.filename.clone(),
            byte_count: slide
                .byte_count
                .expect("every Slide is verified before an archive entry is expected"),
            crc32: slide
                .crc32
                .expect("every Slide is verified before an archive entry is expected"),
        });
    }
    for (name, bytes) in sidecars {
        entries.push(ArchiveEntry::from_bytes(name, bytes));
    }
    entries
}

/// **Slide** 하나의 검증 기록을 커밋하고 진행률을 같은 DB 잠금 안에서 맞춘다.
///
/// 일시정지·취소가 먼저 받아들여졌으면 [`JobError::Stopped`]이고 아무것도 쓰지 않는다.
pub(super) async fn record_verified_slide_for_attempt(
    inner: &Arc<Inner>,
    job_id: &str,
    slide_index: u32,
    written: WrittenSlide,
    attempt: &Arc<Attempt>,
) -> Result<(), JobError> {
    let job_id_owned = job_id.to_string();
    inner
        .run_db_for_attempt(attempt, move |inner, connection| {
            let verified = storage::record_verified_slide(
                connection,
                inner.db.path(),
                &job_id_owned,
                slide_index,
                written.byte_count,
                written.crc32,
            )?;
            // DB 기록이 커밋된 뒤에만 메모리의 Slide 기록을 맞춘다.
            inner.update_progress_locked(&job_id_owned, verified);
            Ok(())
        })
        .await
}

/// 검증 기록을 지우고 그 결과를 메모리 진행률과 스냅샷에 바로 반영한다.
///
/// DB의 검증 기록과 `progress_completed`, 메모리 진행률과 스냅샷을 한 번에
/// 맞춘다. 이 함수 뒤에 이어지는 파일 정리나 폴더 생성이 실패해도 두 값은
/// 실제 검증된 **Slide** 수와 같다. 일시정지·취소가 먼저 받아들여졌으면
/// [`JobError::Stopped`]다.
async fn clear_slide_verifications_and_progress(
    inner: &Arc<Inner>,
    job_id: &str,
    slide_indices: &[u32],
    attempt: &Arc<Attempt>,
) -> Result<u32, JobError> {
    let job_id_owned = job_id.to_string();
    let indices = slide_indices.to_vec();
    inner
        .run_db_for_attempt(attempt, move |inner, connection| {
            let verified_count = storage::clear_slide_verifications(
                connection,
                inner.db.path(),
                &job_id_owned,
                &indices,
            )?;
            inner.update_progress_locked(&job_id_owned, verified_count);
            Ok(verified_count)
        })
        .await
}

/// staging이 사라진 작업을 새 staging에서 다시 받도록 기록을 비우고 메모리
/// 진행률을 0으로 맞춘다. 일시정지·취소가 먼저 받아들여졌으면
/// [`JobError::Stopped`]다.
async fn reset_for_new_staging_and_progress(
    inner: &Arc<Inner>,
    job_id: &str,
    staging_folder: &Path,
    attempt: &Arc<Attempt>,
) -> Result<(), JobError> {
    let job_id_owned = job_id.to_string();
    let staging_for_db = staging_folder.to_path_buf();
    inner
        .run_db_for_attempt(attempt, move |inner, connection| {
            storage::reset_for_new_staging(
                connection,
                inner.db.path(),
                &job_id_owned,
                &staging_for_db,
            )?;
            inner.update_progress_locked(&job_id_owned, 0);
            Ok(())
        })
        .await
}

fn slide_mismatch_error(staging_folder: &Path, mismatch: &SlideMismatch) -> EngineError {
    io_error(format!(
        "Slide {} in the staging folder {} is missing or does not match its verification record: {}.",
        mismatch.index,
        staging_folder.display(),
        mismatch.detail
    ))
    .with_path(mismatch.path.to_string_lossy())
    .with_slide_index(mismatch.index)
}

/// 불일치한 **Slide**의 검증 기록을 지우고 메모리 진행률을 맞춘 뒤
/// `io_error`를 만든다. 기록 정리 중 취소되면 `Stopped`, 저장소 오류면 그
/// 오류를 돌려준다.
pub(super) async fn report_slide_mismatch(
    inner: &Arc<Inner>,
    job_id: &str,
    staging_folder: &OwnedStagingFolder,
    mismatch: SlideMismatch,
    attempt: &Arc<Attempt>,
) -> Result<EngineError, JobError> {
    let error = slide_mismatch_error(staging_folder.path(), &mismatch);
    clear_slide_verifications_and_progress(inner, job_id, &[mismatch.index], attempt).await?;
    Ok(error)
}

/// **Slide Sequence**를 처음 읽는 작업: Article과 viewer를 요청하고,
/// 메타데이터·순서별 URL과 파일 이름·전체 개수·staging 경로를 한 트랜잭션으로
/// 기록한 뒤에만 staging 폴더를 만든다.
pub(super) async fn prepare_fresh_download(
    inner: &Arc<Inner>,
    job_id: &str,
    mut current: DownloadJob,
    article_id: u64,
    download_root: &Path,
    attempt: &Arc<Attempt>,
    first_request: Arc<FirstRequestTicket>,
) -> Result<PreparedDownload, JobError> {
    current.status = JobStatus::Resolving;
    current.error = None;
    current.output_folder = None;
    current.output_archive = None;

    let (metadata, viewer_first_request) =
        if let Some(metadata) = inner.article_cache.get(article_id) {
            (metadata, Some(Arc::clone(&first_request)))
        } else {
            let article_url = inner.article_url(article_id).map_err(configuration_error)?;
            let article_response = fetch_with_clearance(
                inner,
                SiteRequest::document(article_url),
                "Article page",
                None,
                attempt,
                RateLimitWaiter::Job(attempt.job_id.clone()),
                Some(Arc::clone(&first_request)),
            )
            .await?;
            let article_html = decode_html(&article_response.bytes, "Article page")?;
            let metadata =
                parse_article_metadata(&article_html, article_id, &article_response.final_url)
                    .map_err(site_layout_job_error)?;
            (metadata, None)
        };
    current.metadata = Some(metadata);
    inner
        .commit_job_for_attempt(current.clone(), attempt)
        .await?;

    let slide_urls =
        fetch_viewer_slide_sequence(inner, article_id, attempt, viewer_first_request).await?;
    let filenames = slide_filenames(&slide_urls)?;
    let total = u32::try_from(slide_urls.len()).map_err(|_| {
        EngineError::new(
            ErrorCode::SiteLayoutChanged,
            format!(
                "The Slide Sequence has too many Slides to number ({})",
                slide_urls.len()
            ),
        )
    })?;

    let staging_folder = staging::allocate_staging_folder(download_root, job_id);
    current.status = JobStatus::Downloading;
    current.progress = JobProgress {
        completed: 0,
        total: Some(total),
        bytes_per_second: None,
    };
    current.output_folder = None;
    current.output_archive = None;
    let plan = slide_urls
        .iter()
        .cloned()
        .zip(filenames.iter().cloned())
        .collect::<Vec<_>>();
    // Slide Sequence를 기록하기 전에 download root가 있는지 확인하고 없으면
    // 만든다. 그러면 복구할 때 root가 없는 것은 "접근할 수 없음"뿐이다.
    let root_for_create = download_root.to_path_buf();
    inner
        .run_file_op(move || staging::ensure_download_root_exists(&root_for_create))
        .await?;
    inner
        .save_sequence_for_attempt(
            current.clone(),
            staging_folder.path().to_path_buf(),
            plan.clone(),
            attempt,
        )
        .await?;
    // staging 경로는 폴더를 만들기 전에 이미 DB에 기록됐다.
    let staging_for_create = staging_folder.clone();
    inner
        .run_file_op(move || staging_for_create.create())
        .await?;
    let slides = plan
        .into_iter()
        .enumerate()
        .map(|(offset, (url, filename))| SlideRecord {
            index: u32::try_from(offset + 1).unwrap_or(u32::MAX),
            url,
            filename,
            byte_count: None,
            crc32: None,
        })
        .collect::<Vec<_>>();
    Ok(PreparedDownload::Ready {
        staging_folder,
        slides,
        verified: HashSet::new(),
        recorded_final: None,
    })
}

async fn fetch_viewer_slide_sequence(
    inner: &Arc<Inner>,
    article_id: u64,
    attempt: &Arc<Attempt>,
    first_request: Option<Arc<FirstRequestTicket>>,
) -> Result<Vec<Url>, JobError> {
    let viewer_url = inner.viewer_url(article_id).map_err(configuration_error)?;
    let viewer_response = fetch_with_clearance(
        inner,
        SiteRequest::document(viewer_url),
        "viewer document",
        None,
        attempt,
        RateLimitWaiter::Job(attempt.job_id.clone()),
        first_request,
    )
    .await?;
    let viewer_html = decode_html(&viewer_response.bytes, "viewer document")?;
    let slide_urls =
        parse_slide_sequence(&viewer_html, article_id).map_err(site_layout_job_error)?;
    Ok(slide_urls)
}

/// viewer를 다시 읽어 저장된 **Slide Sequence**와 비교하고 새 URL 목록을 돌려준다.
///
/// 개수와 순서, 각 **Slide** URL의 경로만 본다. 출처·쿼리·조각은 보지 않는다.
/// 다르면 어느 부분이 달라졌는지 계산해 `article_changed`로 끝난다.
async fn reread_saved_slide_sequence(
    inner: &Arc<Inner>,
    article_id: u64,
    saved: &[SlideRecord],
    attempt: &Arc<Attempt>,
) -> Result<Vec<Url>, JobError> {
    let fresh = fetch_viewer_slide_sequence(inner, article_id, attempt, None).await?;
    let mismatch = if saved.len() != fresh.len() {
        Some(format!(
            "{} Slides were saved but the viewer now lists {}",
            saved.len(),
            fresh.len()
        ))
    } else {
        saved
            .iter()
            .zip(&fresh)
            .position(|(saved, fresh)| saved.url.path() != fresh.path())
            .map(|position| format!("Slide {} is no longer at the saved position", position + 1))
    };
    let Some(detail) = mismatch else {
        return Ok(fresh);
    };
    Err(EngineError::new(
        ErrorCode::ArticleChanged,
        format!(
            "The Article's Slide Sequence changed since this download started: {detail}. Choose Start over to download the current revision."
        ),
    )
    .into())
}

/// 저장된 **Slide Sequence**가 있는 작업의 복구 표를 적용한다.
///
/// 받을 **Slide**가 남아 있으면 기록을 바꾸기 전에 viewer를 다시 읽어
/// **Slide Sequence**를 비교한다. 다르면 `article_changed`로 끝나며 받아 둔
/// 파일과 기록은 그대로 남는다. 같으면 새로 읽은 URL로 남은 **Slide**를 받는다.
pub(super) struct ResumedOutputContext<'a> {
    pub(super) captured: &'a JobSettings,
    pub(super) metadata: Option<&'a ArticleMetadata>,
    pub(super) source_url: &'a Url,
}

pub(super) async fn prepare_resumed_download(
    inner: &Arc<Inner>,
    job_id: &str,
    article_id: u64,
    download_root: &Path,
    stored: storage::ValidSequence,
    attempt: &Arc<Attempt>,
    output: ResumedOutputContext<'_>,
) -> Result<PreparedDownload, JobError> {
    let ResumedOutputContext {
        captured,
        metadata,
        source_url,
    } = output;
    let total = stored.total();
    let (old_staging, recorded_final, stored_slides) = stored.into_parts();
    // download root 자체에 접근할 수 없으면 staging이 없는 것으로 보지 않는다.
    // 검증 기록을 지우지 않고 io_error(path)로 실패한다.
    let root_for_check = download_root.to_path_buf();
    inner
        .run_file_op(move || staging::ensure_download_root_accessible(&root_for_check))
        .await?;

    let staging_present = {
        let staging_for_check = old_staging.clone();
        inner
            .run_file_op(move || staging_for_check.exists_for_resume())
            .await?
    };
    if !staging_present {
        // [최종 경로 있음 | staging 없음] 이 모드가 만들 결과물이 모두 기록과
        // 맞으면 네트워크 요청 없이 완료만 기록한다. `.cbz`는 기록된 최종 기본
        // 경로의 `.cbz`가 이 작업의 내용과 모두 맞을 때만 이 작업이 놓은 것으로
        // 본다.
        if let Some(final_folder) = recorded_final.clone() {
            let mode = captured.output_mode;
            let folder_matches = if mode.writes_folder() {
                let folder_for_check = final_folder.clone();
                let slides_for_check = stored_slides.clone();
                inner
                    .run_file_op(move || folder_for_check.matches(&slides_for_check))
                    .await?
            } else {
                true
            };
            let complete = if folder_matches && mode.writes_archive() {
                if stored_slides.iter().all(SlideRecord::is_verified) {
                    let metadata = metadata.ok_or_else(|| {
                        EngineError::new(
                            ErrorCode::InternalError,
                            format!(
                                "Download Job {job_id} has no stored Article metadata for its archive."
                            ),
                        )
                    })?;
                    let slide_count = u32::try_from(stored_slides.len()).unwrap_or(u32::MAX);
                    let sidecars = if captured.metadata_sidecars {
                        sidecar::metadata_sidecars(metadata, source_url, slide_count)
                    } else {
                        Vec::new()
                    };
                    let expected = archive_entries(&stored_slides, &sidecars);
                    let archive_path = naming::archive_path(final_folder.path());
                    archive_matches_for_attempt(inner, attempt, &archive_path, &expected).await?
                } else {
                    false
                }
            } else {
                folder_matches
            };
            if complete {
                return Ok(PreparedDownload::AlreadyPublished {
                    outputs: CompletedOutputs::for_mode(mode, final_folder.path()),
                    staging_folder: old_staging,
                    slide_filenames: stored_slides
                        .iter()
                        .map(|slide| slide.filename.clone())
                        .collect(),
                });
            }
        }

        // [그 밖에 staging이 없는 경우] 받을 Slide가 남아 있으므로 viewer를 다시
        // 읽어 저장된 Slide Sequence와 비교한다. 기록은 비교가 끝나기 전까지
        // 바꾸지 않는다.
        let fresh_urls =
            reread_saved_slide_sequence(inner, article_id, &stored_slides, attempt).await?;
        let new_staging = staging::allocate_staging_folder(download_root, job_id);
        reset_for_new_staging_and_progress(inner, job_id, new_staging.path(), attempt).await?;
        let staging_for_create = new_staging.clone();
        inner
            .run_file_op(move || staging_for_create.create())
            .await?;
        let slides = stored_slides
            .into_iter()
            .zip(fresh_urls)
            .map(|(mut slide, url)| {
                slide.url = url;
                slide.byte_count = None;
                slide.crc32 = None;
                slide
            })
            .collect::<Vec<_>>();
        inner.mark_downloading(job_id, 0, total);
        return Ok(PreparedDownload::Ready {
            staging_folder: new_staging,
            slides,
            verified: HashSet::new(),
            recorded_final: None,
        });
    }

    // [최종 경로 없음 | staging 있음]과 [최종 경로 있음 | staging 있음]:
    // 기록된 Slide의 크기와 CRC-32를 다시 확인하고, 맞는 것은 유지하고
    // 나머지만 내려받는다.
    let validation = {
        let staging_for_validation = old_staging.clone();
        let slides_for_validation = stored_slides.clone();
        inner
            .run_file_op(move || staging_for_validation.validate(&slides_for_validation))
            .await?
    };
    let verified = validation.verified.iter().copied().collect::<HashSet<_>>();
    let all_verified = verified.len() as u32 == total;
    let fresh_urls = if all_verified {
        None
    } else {
        // 받을 Slide가 남아 있으면 먼저 viewer를 다시 읽어 Slide Sequence를 비교한다.
        Some(reread_saved_slide_sequence(inner, article_id, &stored_slides, attempt).await?)
    };
    let verified_count = if validation.rejected.is_empty() {
        u32::try_from(verified.len()).unwrap_or(u32::MAX)
    } else {
        clear_slide_verifications_and_progress(inner, job_id, &validation.rejected, attempt).await?
    };
    // DB에서 지운 기록과 검증 기록이 없던 Slide의 파일, 그리고 모든 .part를
    // 지운다. 이 작업은 기록 정리 뒤에 한다.
    {
        let staging_for_cleanup = old_staging.clone();
        let slides_for_cleanup = stored_slides.clone();
        let verified_for_cleanup = verified.clone();
        inner
            .run_file_op(move || {
                staging_for_cleanup
                    .remove_unverified_files(&slides_for_cleanup, &verified_for_cleanup)
            })
            .await?;
    }
    // 복구한 작업의 진행률은 검증된 Slide 수에서 이어진다.
    inner.mark_downloading(job_id, verified_count, total);
    let mut slides = stored_slides;
    if let Some(urls) = fresh_urls {
        for (slide, url) in slides.iter_mut().zip(urls) {
            slide.url = url;
        }
    }
    for slide in slides.iter_mut() {
        if !verified.contains(&slide.index) {
            slide.byte_count = None;
            slide.crc32 = None;
        }
    }
    Ok(PreparedDownload::Ready {
        staging_folder: old_staging,
        slides,
        verified,
        recorded_final,
    })
}

/// 기록된 최종 `.cbz`가 이 작업의 내용과 모두 맞는지 검사한다.
///
/// `.cbz` 만들기·검증과 같은 앱 전체 차례 잠금을 지키고, 차례를 기다리는
/// 동안에도 취소를 즉시 받는다.
async fn archive_matches_for_attempt(
    inner: &Arc<Inner>,
    attempt: &Arc<Attempt>,
    path: &Path,
    expected: &[ArchiveEntry],
) -> Result<bool, JobError> {
    let _turn = wait_unless_cancelled(attempt, inner.archive_turn.lock()).await?;
    let path = path.to_path_buf();
    let expected = expected.to_vec();
    let attempt_for_cancel = Arc::clone(attempt);
    let outcome = inner
        .run_file_op(move || {
            archive::matches(&path, &expected, &|| attempt_for_cancel.is_cancelled())
        })
        .await?;
    match outcome {
        ArchiveMatch::Matches => Ok(true),
        ArchiveMatch::Differs => Ok(false),
        ArchiveMatch::Cancelled => Err(JobError::Stopped),
    }
}

pub(super) fn accept_slide_body(position: u32, url: &Url, bytes: &[u8]) -> Result<(), EngineError> {
    let detail = if bytes.is_empty() {
        "the body is empty".to_string()
    } else if !has_known_image_signature(bytes) {
        "the body does not start with a recognized WebP, JPEG, PNG, GIF, or AVIF image signature"
            .to_string()
    } else {
        return Ok(());
    };
    Err(EngineError::new(
        ErrorCode::UnexpectedContent,
        format!("Unexpected content for the Slide {position} ({url}): {detail}."),
    )
    .with_slide_index(position))
}

/// Walking-skeleton content check only: real format validation (CRC, lengths,
/// decoding) belongs to ticket #6.
fn has_known_image_signature(bytes: &[u8]) -> bool {
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n";
    const JPEG: &[u8] = &[0xff, 0xd8, 0xff];
    if bytes.starts_with(PNG)
        || bytes.starts_with(JPEG)
        || bytes.starts_with(b"GIF87a")
        || bytes.starts_with(b"GIF89a")
    {
        return true;
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return true;
    }
    bytes.len() >= 12
        && &bytes[4..8] == b"ftyp"
        && (&bytes[8..12] == b"avif" || &bytes[8..12] == b"avis")
}

fn slide_filenames(slide_urls: &[Url]) -> Result<Vec<String>, EngineError> {
    if slide_urls.is_empty() {
        return Err(site_layout_job_error(SiteLayoutError::new(
            "The Slide Sequence is empty",
        )));
    }
    let width = slide_urls.len().to_string().len().max(3);
    slide_urls
        .iter()
        .enumerate()
        .map(|(index, url)| {
            let position = u32::try_from(index + 1).unwrap_or(u32::MAX);
            let extension = slide_extension(url).ok_or_else(|| {
                EngineError::new(
                    ErrorCode::SiteLayoutChanged,
                    format!(
                        "The Slide Sequence entry {position} has no usable source file extension: {url}"
                    ),
                )
                .with_slide_index(position)
            })?;
            Ok(format!("{:0width$}.{extension}", position, width = width))
        })
        .collect()
}

fn slide_extension(url: &Url) -> Option<String> {
    let segment = url
        .path_segments()?
        .rev()
        .find(|segment| !segment.is_empty())?;
    let (_, extension) = segment.rsplit_once('.')?;
    if extension.is_empty()
        || extension.len() > 10
        || !extension
            .chars()
            .all(|character| character.is_ascii_alphanumeric())
    {
        return None;
    }
    Some(extension.to_string())
}
