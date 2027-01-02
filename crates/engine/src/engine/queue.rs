use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use rusqlite::Connection;
use url::Url;

use super::cleanup::cleanup_staging;
use super::rollback::{ended_replacement_error, rollback_replacement_for_job, RollbackOutcome};
use super::worker::run_job;
use super::{
    configuration_error, shutting_down_error, Attempt, DownloaderEngine, Inner, JobEnding,
    StartedAttempt, State,
};
use crate::error::{EngineError, ErrorCode};
use crate::intake::{extract_intake, Listing};
use crate::model::{
    AddedJob, AlreadyDownloadedArticle, DownloadJob, DuplicateArticle, DuplicateReason,
    EngineSnapshot, JobProgress, JobSettings, JobStatus, ListingSelection, SubmissionResult,
};
use crate::request_slots::FirstRequestGuard;
use crate::storage::{self, EndingOutcome, EndingPersistence};

/// 대기열 후보 하나. `running`은 이 작업의 이전 시도가 아직 완전히 멈추지 않았다는
/// 뜻이고, `reserved`는 모두 재개로 돌아온 그 시도가 자기 자리 하나를 맡아 두었다는
/// 뜻이다.
#[derive(Debug, Clone, Copy)]
pub(super) struct ClaimCandidate {
    status: JobStatus,
    article_id: u64,
    running: bool,
    reserved: bool,
}

/// 대기 중인 작업에 빈 활성 슬롯을 배정하는 유일한 판단 지점이다.
///
/// `jobs`는 대기 순서대로 후보를 담는다. 이미 받는 중인 작업은 먼저 세고,
/// 자리를 맡아 둔 작업은 대기 순서에서 만날 때 자기 자리 하나를 차지한다.
/// 활성 작업과 자리를 맡아 둔 작업은 `max_active_jobs`개를 넘을 수 없고, 같은
/// Article에 이미 활성(또는 이번에 배정하려는) 작업이 있으면 해당 대기 작업은
/// 건너뛴다. 자리를 맡아 둔 작업은 새로 클레임되지 않는다. 이전 시도가 아직
/// 멈추지 않은 작업도 건너뛴다. 일시정지된 작업은 활성 슬롯을 차지하지 않는다.
/// 반환된 인덱스는 대기 순서대로 클레임된다.
fn plan_claim_indices(jobs: &[ClaimCandidate], max_active_jobs: u32) -> Vec<usize> {
    let mut active_articles: HashSet<u64> = HashSet::new();
    let mut active = 0u32;
    for candidate in jobs {
        if matches!(
            candidate.status,
            JobStatus::Resolving | JobStatus::Downloading
        ) {
            active += 1;
            active_articles.insert(candidate.article_id);
        }
    }
    let mut claimed = Vec::new();
    for (index, candidate) in jobs.iter().enumerate() {
        if candidate.reserved {
            active += 1;
            active_articles.insert(candidate.article_id);
            continue;
        }
        if active >= max_active_jobs {
            break;
        }
        if candidate.status == JobStatus::Queued
            && !candidate.running
            && !active_articles.contains(&candidate.article_id)
        {
            active += 1;
            active_articles.insert(candidate.article_id);
            claimed.push(index);
        }
    }
    claimed
}

fn claim_candidates(state: &State) -> Vec<ClaimCandidate> {
    state
        .jobs
        .iter()
        .map(|job| {
            let running = state.running.get(&job.id);
            ClaimCandidate {
                status: job.status,
                article_id: job.article_id,
                running: running.is_some(),
                reserved: job.status == JobStatus::Queued
                    && running.is_some_and(|attempt| attempt.reserves_seat()),
            }
        })
        .collect()
}

/// 여러 작업의 상태를 바꾼 뒤의 후보 목록으로 빈 활성 슬롯을 배정한다.
/// `overrides`는 아직 상태에 반영하지 않은 전이 결과다.
pub(super) fn plan_claims(
    state: &State,
    overrides: &[(usize, ClaimCandidate)],
    max_active_jobs: u32,
) -> Vec<DownloadJob> {
    let mut candidates = claim_candidates(state);
    for &(index, candidate) in overrides {
        candidates[index] = candidate;
    }
    plan_claim_indices(&candidates, max_active_jobs)
        .into_iter()
        .map(|index| {
            let mut job = state.jobs[index].clone();
            job.status = JobStatus::Resolving;
            job.error = None;
            job
        })
        .collect()
}

/// 모두 일시정지·모두 재개 명령.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AllJobsCommand {
    Pause,
    Resume,
}

/// 모두 일시정지·모두 재개가 남긴 뒤처리. 개별 명령과 달리 임시 폴더 정리는
/// 없다.
struct AllJobsControlPlan {
    started: Vec<StartedAttempt>,
    /// 이전 시도가 끝나기를 기다릴 작업들. 일시정지는 멈추기로 한 시도와
    /// 결과물을 옮기던 시도를 모두 기다린다.
    wait_for: Vec<Arc<Attempt>>,
}

/// 한 **Download Job**에 내릴 수 있는 제어 명령.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JobCommand {
    Pause,
    Resume,
    Cancel,
    Retry,
    StartOver,
}

impl JobCommand {
    /// 명령이 통하는 현재 상태인지. 계약의 상태 표와 같다.
    fn applies_to(self, status: JobStatus) -> bool {
        match self {
            Self::Pause => status.is_in_progress(),
            Self::Resume => status == JobStatus::Paused,
            Self::Cancel => status.is_in_progress() || status == JobStatus::Paused,
            Self::Retry | Self::StartOver => status == JobStatus::Failed,
        }
    }

    fn target_status(self) -> JobStatus {
        match self {
            Self::Pause => JobStatus::Paused,
            Self::Resume | Self::Retry | Self::StartOver => JobStatus::Queued,
            Self::Cancel => JobStatus::Cancelled,
        }
    }

    fn stops_attempt(self) -> bool {
        matches!(self, Self::Pause | Self::Cancel)
    }

    fn cleans_staging(self) -> bool {
        matches!(self, Self::Cancel | Self::StartOver)
    }
}

/// 통하는 제어 명령이 남긴 뒤처리. 새 시도 시작 → 멈출 시도 기다림 →
/// 정리할 임시 폴더 정리 순서로 한 흐름에서 처리한다.
struct ControlPlan {
    started: Vec<StartedAttempt>,
    wait_for: Option<Arc<Attempt>>,
    cleanup: Option<storage::StagingCleanupPlan>,
}

impl ControlPlan {
    /// 공개가 시작된 작업에 온 일시정지·취소: 상태를 바꾸지 않고 기다리기만 한다.
    fn wait_for(attempt: Arc<Attempt>) -> Self {
        Self {
            started: Vec::new(),
            wait_for: Some(attempt),
            cleanup: None,
        }
    }
}

struct SubmissionPlan {
    listings: Vec<Listing>,
    duplicates: Vec<DuplicateArticle>,
    already_downloaded: Vec<AlreadyDownloadedArticle>,
    new_specs: Vec<storage::NewJobSpec>,
    claimed_existing: Vec<DownloadJob>,
    settings: JobSettings,
}

impl DownloaderEngine {
    /// Extract every Article and Listing URL from arbitrary text, add one
    /// Download Job per new Article in a single SQLite transaction, and publish
    /// one snapshot containing all added jobs and the jobs that claimed the
    /// available active slots.
    ///
    /// Text without a usable URL is a normal result with empty lists. A
    /// database failure rejects the whole submission with `storage_error`
    /// without changing state or publishing a snapshot.
    ///
    /// Tokio 런타임 안에서 호출해야 한다. 이 호출이 시작하는 worker(기존 대기
    /// 작업 포함)는 그 런타임에서 실행되므로 런타임 계약은
    /// [`DownloaderEngine`] 문서를 따르라.
    pub async fn submit_text(&self, input: &str) -> Result<SubmissionResult, EngineError> {
        let intake = extract_intake(input, self.inner.config.site_base_url());
        let mut occurrences = Vec::with_capacity(intake.articles.len());
        for &article_id in &intake.articles {
            let source_url = self
                .inner
                .article_url(article_id)
                .map_err(configuration_error)?;
            occurrences.push((article_id, source_url, false));
        }
        self.add_occurrences(intake.listings, occurrences).await
    }

    /// 완료 기록에 있는 **Article**들을 그때의 설정으로 교체 작업에 추가한다.
    ///
    /// 고르는 사이 진행 중이 된 **Article**은 `duplicates`에 `already_active`로
    /// 들어간다. 완료 기록에 없는 id는 아무 작업도 만들지 않고 건너뛴다.
    pub async fn force_redownload(
        &self,
        article_ids: impl AsRef<[u64]>,
    ) -> Result<SubmissionResult, EngineError> {
        let mut occurrences = Vec::with_capacity(article_ids.as_ref().len());
        for &article_id in article_ids.as_ref() {
            let source_url = self
                .inner
                .article_url(article_id)
                .map_err(configuration_error)?;
            occurrences.push((article_id, source_url, true));
        }
        self.add_occurrences(Vec::new(), occurrences).await
    }

    /// **Listing** 선택 창에서 고른 작품을 화면에 나온 순서대로 추가한다.
    ///
    /// `redownload`가 `true`인 항목은 완료 기록에 있어도 교체 작업으로
    /// 추가한다. `false`인 항목이 그사이 완료 기록에 들어갔으면
    /// `already_downloaded`에 넣고, 이미 대기열에 있으면 `redownload` 값과
    /// 무관하게 `duplicates`에 넣고 작업을 만들지 않는다. 모든 작업은 한
    /// 트랜잭션으로 저장한다.
    pub async fn add_listing_selection(
        &self,
        selections: impl AsRef<[ListingSelection]>,
    ) -> Result<SubmissionResult, EngineError> {
        let mut occurrences = Vec::with_capacity(selections.as_ref().len());
        for selection in selections.as_ref() {
            let source_url = self
                .inner
                .article_url(selection.article_id)
                .map_err(configuration_error)?;
            occurrences.push((selection.article_id, source_url, selection.redownload));
        }
        self.add_occurrences(Vec::new(), occurrences).await
    }

    async fn add_occurrences(
        &self,
        listings: Vec<Listing>,
        occurrences: Vec<(u64, Url, bool)>,
    ) -> Result<SubmissionResult, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let lifecycle = Arc::clone(&self.inner.lifecycle).read_owned().await;
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        inner
            .run_db_op(move |inner| {
                let _lifecycle = lifecycle;
                let (result, started) = inner.add_submission_blocking(listings, occurrences)?;
                // Drop은 lifecycle write를 기다리지 않고 shutdown 상태를 먼저
                // 세팅한다. 그래서 spawn_attempt가 false를 돌려줄 수 있으며, 이때
                // 커밋된 작업은 다음 open의 복구가 이어받는다.
                inner.spawn_attempts(started);
                Ok(result)
            })
            .await
    }

    /// Download Job 하나를 일시정지한다. `queued`, `resolving`, `downloading`에서만
    /// 통하며 그 밖의 상태이거나 없는 작업이면 아무것도 바꾸지 않는다.
    pub async fn pause_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        self.control_job(job_id, JobCommand::Pause).await
    }

    /// 일시정지한 Download Job을 원래 대기 순서로 대기열에 돌려보낸다.
    pub async fn resume_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        self.control_job(job_id, JobCommand::Resume).await
    }

    /// Download Job 하나를 취소하고, 그 작업이 받아 둔 임시 파일을 지운다.
    pub async fn cancel_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        self.control_job(job_id, JobCommand::Cancel).await
    }

    /// 실패한 Download Job을 저장된 진행에서 이어받도록 다시 시도한다.
    pub async fn retry_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        self.control_job(job_id, JobCommand::Retry).await
    }

    /// 실패한 Download Job의 저장된 진행과 임시 파일을 버리고 처음부터 다시 받는다.
    pub async fn start_over_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        self.control_job(job_id, JobCommand::StartOver).await
    }

    /// 진행 중인 **Download Job**을 모두 한 전이로 일시정지한다.
    ///
    /// `queued`, `resolving`, `downloading` 작업이 모두 `paused`가 되며,
    /// 대기하던 작업은 이 전이에서 새로 시작되지 않는다. 결과물을 옮기기
    /// 시작한 작업은 개별 일시정지처럼 끝까지 마치고 완료된다. 이미 일시정지
    /// 중이거나 끝난 작업은 건드리지 않는다. 저장하지 못하면 상태를 바꾸지
    /// 않고 오류를 돌려준다.
    pub async fn pause_all_jobs(&self) -> Result<EngineSnapshot, EngineError> {
        self.control_all_jobs(AllJobsCommand::Pause).await
    }

    /// 모두 일시정지로 멈춘 작업만 원래 대기 순서로 대기열에 돌려보낸다.
    ///
    /// 개별 일시정지한 작업은 그대로 두며 동시 작업 한도 안에서 시작한다.
    /// 저장하지 못하면 상태를 바꾸지 않고 오류를 돌려준다.
    pub async fn resume_all_jobs(&self) -> Result<EngineSnapshot, EngineError> {
        self.control_all_jobs(AllJobsCommand::Resume).await
    }

    /// 지금 모두 일시정지할 수 있는지. 진행 중인 작업이 하나라도 있으면 참이다.
    pub fn can_pause_all(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("engine state mutex poisoned")
            .jobs
            .iter()
            .any(|job| job.status.is_in_progress())
    }

    /// 지금 모두 재개할 수 있는지. 모두 일시정지로 멈춘 작업이 하나라도 있으면
    /// 참이며, 개별 일시정지한 작업만 있어도 거짓이다.
    pub fn can_resume_all(&self) -> bool {
        let state = self
            .inner
            .state
            .lock()
            .expect("engine state mutex poisoned");
        state
            .jobs
            .iter()
            .any(|job| job.status == JobStatus::Paused && state.paused_by_all.contains(&job.id))
    }

    async fn control_all_jobs(
        &self,
        command: AllJobsCommand,
    ) -> Result<EngineSnapshot, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let lifecycle = Arc::clone(&self.inner.lifecycle).read_owned().await;
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        let plan = inner
            .run_db_op(move |inner| match command {
                AllJobsCommand::Pause => inner.pause_all_blocking(),
                AllJobsCommand::Resume => inner.resume_all_blocking(),
            })
            .await?;
        let Some(AllJobsControlPlan { started, wait_for }) = plan else {
            return Ok(self.snapshot());
        };
        inner.spawn_attempts(started);
        // 이전 worker가 끝나기를 기다리는 동안 shutdown이 lifecycle write를
        // 기다리지 않도록 read gate를 먼저 놓는다.
        drop(lifecycle);
        for attempt in wait_for {
            attempt.wait_finished().await;
        }
        Ok(self.snapshot())
    }

    async fn control_job(
        &self,
        job_id: &str,
        command: JobCommand,
    ) -> Result<EngineSnapshot, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let lifecycle = Arc::clone(&self.inner.lifecycle).read_owned().await;
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        let job_id_owned = job_id.to_string();
        let plan = inner
            .run_db_op(move |inner| inner.control_job_blocking(&job_id_owned, command))
            .await?;
        let Some(ControlPlan {
            started,
            wait_for,
            cleanup,
        }) = plan
        else {
            return Ok(self.snapshot());
        };
        // 빈 자리는 다음 대기 작업에 먼저 준다.
        inner.spawn_attempts(started);
        // 이전 worker가 끝나기를 기다리는 동안 shutdown이 lifecycle write를
        // 기다리지 않도록 read gate를 먼저 놓는다.
        drop(lifecycle);
        if let Some(attempt) = wait_for {
            attempt.wait_finished().await;
        }
        if let Some(cleanup) = cleanup {
            cleanup_staging(&inner, cleanup).await;
        }
        Ok(self.snapshot())
    }
}

impl Inner {
    /// 내구성 변경은 **데이터베이스 연결 뮤텍스 -> 엔진 상태 뮤텍스** 순서를
    /// 따르지만, SQLite가 실행되는 동안 상태 뮤텍스를 잡고 있지는 않는다.
    /// 이 제출은 상태 뮤텍스로 계획만 세운 뒤 Immediate 트랜잭션을 위해
    /// 놓아 주고, 트랜잭션이 끝나면 작업 id별로 적용하고 스냅샷을 한 번
    /// 발행하기 위해서만 다시 잡는다. 데이터베이스 뮤텍스를 끝까지 유지하므로
    /// 다른 제출이나 작업 종료와 겹쳐 실행되지 않는다.
    fn add_submission_blocking(
        &self,
        listings: Vec<Listing>,
        occurrences: Vec<(u64, Url, bool)>,
    ) -> Result<(SubmissionResult, Vec<StartedAttempt>), EngineError> {
        let mut connection = self.db.lock();
        let requested_articles = occurrences
            .iter()
            .map(|(article_id, _, _)| *article_id)
            .collect::<Vec<_>>();
        let history = storage::read_completed_history_for_articles(
            &connection,
            self.db.path(),
            &requested_articles,
        )?;
        let plan = {
            let state = self.state.lock().expect("engine state mutex poisoned");

            let active_before: HashSet<u64> = state
                .jobs
                .iter()
                .filter(|job| !job.status.is_terminal())
                .map(|job| job.article_id)
                .collect();
            let mut handled: HashSet<u64> = HashSet::new();
            let mut duplicate_articles: HashSet<u64> = HashSet::new();
            let mut duplicates: Vec<DuplicateArticle> = Vec::new();
            let mut already_downloaded: Vec<AlreadyDownloadedArticle> = Vec::new();
            let mut new_articles: Vec<(u64, Url, bool)> = Vec::new();
            let push_duplicate = |duplicate_articles: &mut HashSet<u64>,
                                  duplicates: &mut Vec<DuplicateArticle>,
                                  article_id: u64,
                                  reason: DuplicateReason| {
                if duplicate_articles.insert(article_id) {
                    duplicates.push(DuplicateArticle { article_id, reason });
                }
            };
            for (article_id, source_url, is_replacement) in occurrences {
                if active_before.contains(&article_id) {
                    push_duplicate(
                        &mut duplicate_articles,
                        &mut duplicates,
                        article_id,
                        DuplicateReason::AlreadyActive,
                    );
                    continue;
                }
                let record = history
                    .iter()
                    .find(|record| record.article_id == article_id);
                if !is_replacement {
                    if let Some(record) = record {
                        if handled.insert(article_id) {
                            already_downloaded.push(AlreadyDownloadedArticle {
                                article_id,
                                title: record.title.clone(),
                                completed_at: record.completed_at,
                                output_folder: record.output_folder.clone(),
                                output_archive: record.output_archive.clone(),
                            });
                        }
                        continue;
                    }
                }
                if !handled.insert(article_id) {
                    push_duplicate(
                        &mut duplicate_articles,
                        &mut duplicates,
                        article_id,
                        DuplicateReason::RepeatedInSubmission,
                    );
                    continue;
                }
                new_articles.push((article_id, source_url, is_replacement));
            }

            let existing_count = state.jobs.len();
            let mut candidates = claim_candidates(&state);
            candidates.extend(
                new_articles
                    .iter()
                    .map(|(article_id, _, _)| ClaimCandidate {
                        status: JobStatus::Queued,
                        article_id: *article_id,
                        running: false,
                        reserved: false,
                    }),
            );
            let mut claimed_existing: Vec<DownloadJob> = Vec::new();
            let mut new_claim_flags = vec![false; new_articles.len()];
            let max_active_jobs = state.settings.max_concurrent_jobs;
            for claimed_index in plan_claim_indices(&candidates, max_active_jobs) {
                if claimed_index < existing_count {
                    let mut claimed = state.jobs[claimed_index].clone();
                    claimed.status = JobStatus::Resolving;
                    claimed.error = None;
                    claimed_existing.push(claimed);
                } else {
                    new_claim_flags[claimed_index - existing_count] = true;
                }
            }
            if new_articles.is_empty() && claimed_existing.is_empty() {
                // 중복 또는 Listing만 있는 경우다. 트랜잭션도, 스냅샷 발행도 하지 않는다.
                return Ok((
                    SubmissionResult {
                        snapshot: EngineSnapshot {
                            revision: state.revision,
                            jobs: state.jobs.clone(),
                            hold: state.hold.map(|hold| hold.kind),
                            rate_limit: state.rate_limit.clone(),
                        },
                        added: Vec::new(),
                        duplicates,
                        listings,
                        already_downloaded,
                    },
                    Vec::new(),
                ));
            }
            let new_specs = new_articles
                .iter()
                .enumerate()
                .map(
                    |(index, (article_id, source_url, is_replacement))| storage::NewJobSpec {
                        article_id: *article_id,
                        source_url: source_url.clone(),
                        is_replacement: *is_replacement,
                        status: if new_claim_flags[index] {
                            JobStatus::Resolving
                        } else {
                            JobStatus::Queued
                        },
                    },
                )
                .collect::<Vec<_>>();
            SubmissionPlan {
                listings,
                duplicates,
                already_downloaded,
                new_specs,
                claimed_existing,
                settings: JobSettings {
                    download_root: state.settings.download_root.clone(),
                    metadata_sidecars: state.settings.metadata_sidecars,
                    output_template: state.settings.output_template.clone(),
                    output_mode: state.settings.output_mode,
                },
            }
        };

        let created = storage::persist_submission_jobs(
            &mut connection,
            self.db.path(),
            &plan.settings,
            &plan.claimed_existing,
            &plan.new_specs,
        )?;

        // 트랜잭션이 커밋되었다. SQLite를 기다리는 동안 들어온 진행률 갱신을
        // 보존하도록 현재 항목에 작업 id별로 적용하고 스냅샷을 정확히 한 번
        // 발행한다.
        let (snapshot, started) = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            for claimed in &plan.claimed_existing {
                if let Some(existing) = state
                    .jobs
                    .iter_mut()
                    .find(|existing| existing.id == claimed.id)
                {
                    existing.status = claimed.status;
                    existing.error = claimed.error.clone();
                }
            }
            for job in &created {
                state
                    .job_settings
                    .insert(job.id.clone(), plan.settings.clone());
            }
            state.jobs.extend(created.iter().cloned());
            let mut started = Vec::new();
            for claimed in &plan.claimed_existing {
                started.push(Self::register_attempt_locked(&mut state, &claimed.id));
            }
            for job in created
                .iter()
                .filter(|job| job.status == JobStatus::Resolving)
            {
                started.push(Self::register_attempt_locked(&mut state, &job.id));
            }
            (self.publish_snapshot_locked(&mut state), started)
        };

        let added = created
            .iter()
            .map(|job| AddedJob {
                job_id: job.id.clone(),
                article_id: job.article_id,
            })
            .collect();
        Ok((
            SubmissionResult {
                snapshot,
                added,
                duplicates: plan.duplicates,
                listings: plan.listings,
                already_downloaded: plan.already_downloaded,
            },
            started,
        ))
    }

    /// `queued`로 복원된 작업에 빈 활성 슬롯을 최대한 클레임한다.
    ///
    /// `open`이 초기 스냅샷을 발행한 뒤 한 번 예약하는 복구 패스에서 호출한다.
    /// 이 패스는 호출자가 `snapshot()`을 처음 읽기 전에 실행을 마칠 수 있어,
    /// 호출자의 첫 조회가 모두 `queued`인 revision 0이거나 이 패스가 클레임을
    /// 발행한 더 뒤의 스냅샷일 수 있다. 어느 경우에도 활성 슬롯과 Article당
    /// 하나 제한을 지키며 제출 순서대로 현재 설정의 작업 수 한도까지 클레임한다.
    fn claim_recovered_blocking(&self) -> Vec<StartedAttempt> {
        let mut connection = self.db.lock();
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return Vec::new();
        }
        let claimed = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            plan_claims(&state, &[], state.settings.max_concurrent_jobs)
        };
        self.persist_and_apply_claims(&mut connection, &claimed)
    }

    /// 대기 작업을 상태에 `resolving`으로 반영하고 시도를 등록한다.
    /// 호출자는 상태 잠금을 쥐고 있어야 한다.
    fn apply_claims_locked(state: &mut State, claimed: &[DownloadJob]) -> Vec<StartedAttempt> {
        for claimed_job in claimed {
            if let Some(job) = state.jobs.iter_mut().find(|job| job.id == claimed_job.id) {
                job.status = JobStatus::Resolving;
                job.error = None;
            }
        }
        claimed
            .iter()
            .map(|job| Self::register_attempt_locked(state, &job.id))
            .collect()
    }

    /// DB 연결 잠금을 쥔 채 대기 작업 클레임을 저장하고 상태에 반영한다.
    /// 저장에 실패해도 메모리 클레임으로 계속해 대기열이 멈추지 않게 한다.
    pub(super) fn persist_and_apply_claims(
        &self,
        connection: &mut Connection,
        claimed: &[DownloadJob],
    ) -> Vec<StartedAttempt> {
        if claimed.is_empty() {
            return Vec::new();
        }
        if let Err(error) = storage::persist_claimed_jobs(connection, self.db.path(), claimed) {
            eprintln!(
                "HentaiPaw Downloader: could not persist Download Job claims; continuing from memory: {error}"
            );
        }
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let started = Self::apply_claims_locked(&mut state, claimed);
        self.publish_locked(&mut state);
        started
    }

    /// worker가 끝난 뒤 시도 등록을 지우고, 종료 결과와 비워진 슬롯을 쓸 수
    /// 있는 대기 작업을 한 트랜잭션으로 반영한다. `ending`이 `None`이면 종료
    /// 기록 없이 멈춘 시도다.
    ///
    /// lifecycle read gate가 shutdown과 이 시퀀스를 직렬화한다. DB 연결 잠금은
    /// 끝까지 유지하므로 제출·다른 종료·제어 명령과 직렬화되고, 상태 잠금은
    /// 계획할 때와 SQLite 뒤에 적용하고 스냅샷을 발행할 때만 잡는다.
    pub(super) async fn finish_job(
        self: &Arc<Self>,
        attempt: Arc<Attempt>,
        ending: Option<JobEnding>,
    ) {
        let lifecycle = Arc::clone(&self.lifecycle).read_owned().await;
        let job_id = attempt.job_id.clone();
        let task_inner = Arc::clone(self);
        match task_inner
            .run_db_op(move |inner| {
                let _lifecycle = lifecycle;
                let started = inner.finish_job_blocking(&attempt, ending);
                inner.spawn_attempts(started);
                Ok(())
            })
            .await
        {
            Ok(()) => {}
            Err(error) => {
                eprintln!(
                    "HentaiPaw Downloader: could not finish Download Job {job_id} after its worker stopped: {error}"
                );
            }
        }
    }

    /// 작업 하나를 끝내거나 멈춘 시도를 정리하고, 비워진 슬롯을 쓸 수 있는
    /// 대기 작업을 클레임한다.
    ///
    /// 영속화 폴백은 [`storage::persist_ending_with_fallback`]에 맡기며, 그
    /// 반환값은 실제로 무엇이 커밋되었는지 알려 준다. 반환된 종료 상태는
    /// SQLite가 바쁘거나 최종 쓰기를 거부해도 슬롯을 비우도록 항상 메모리에
    /// 적용된다. 반환된 시도와 완료 신호는 터미널 스냅샷을 한 번 발행한 뒤
    /// 시작한다.
    fn finish_job_blocking(
        &self,
        attempt: &Arc<Attempt>,
        ending: Option<JobEnding>,
    ) -> Vec<StartedAttempt> {
        let job_id = attempt.job_id.as_str();
        let mut connection = self.db.lock();
        let allow_claims = !self.shutdown_requested.load(Ordering::SeqCst)
            && !self.shutting_down.load(Ordering::SeqCst);

        let (requested, claimed) = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            // `finish_job`은 시도마다 한 번만 불리므로 등록은 항상 남아 있다.
            state
                .running
                .remove(job_id)
                .expect("finished attempt was registered");
            let Some(index) = state.jobs.iter().position(|job| job.id == job_id) else {
                return Vec::new();
            };
            let active = matches!(
                state.jobs[index].status,
                JobStatus::Resolving | JobStatus::Downloading
            );
            let requested = match (ending, active) {
                (Some(ending), true) => {
                    let mut requested = state.jobs[index].clone();
                    match ending {
                        JobEnding::Completed(outputs) => {
                            let total = requested
                                .progress
                                .total
                                .unwrap_or(requested.progress.completed);
                            requested.status = JobStatus::Completed;
                            requested.progress.completed = total;
                            requested.progress.total = Some(total);
                            requested.error = None;
                            requested.output_folder = outputs.output_folder;
                            requested.output_archive = outputs.output_archive;
                        }
                        JobEnding::Failed(error) => {
                            requested.status = JobStatus::Failed;
                            requested.error = Some(error);
                            requested.output_folder = None;
                            requested.output_archive = None;
                        }
                    }
                    Some(requested)
                }
                // 종료 기록 없이 멈췄거나, 일시정지·취소가 먼저 상태를 바꿨다.
                _ => None,
            };
            let claimed = if allow_claims {
                let overrides = requested
                    .as_ref()
                    .map(|requested| {
                        vec![(
                            index,
                            ClaimCandidate {
                                status: requested.status,
                                article_id: requested.article_id,
                                running: false,
                                reserved: false,
                            },
                        )]
                    })
                    .unwrap_or_default();
                plan_claims(&state, &overrides, state.settings.max_concurrent_jobs)
            } else {
                Vec::new()
            };
            (requested, claimed)
        };
        let Some(requested) = requested else {
            return self.persist_and_apply_claims(&mut connection, &claimed);
        };
        // Timestamp after taking the single writer lock.
        let completed_at = time::OffsetDateTime::now_utc();
        let persistence = storage::persist_ending_with_fallback(
            &mut connection,
            self.db.path(),
            &requested,
            &claimed,
            completed_at,
        );
        let EndingPersistence {
            ending: mut final_ending,
            outcome,
            fallback_error,
            superseded: superseded_jobs,
        } = persistence;
        if requested.status == JobStatus::Completed
            && requested.is_replacement
            && final_ending.status != JobStatus::Completed
        {
            // 완료 기록을 커밋하지 못했으므로, Failed 스냅샷을 내보내기 전에
            // 이전 결과물을 되돌린다. DB 연결 잠금을 쥔 채 실패 경로만
            // 동기적으로 복구한다.
            let original_error = final_ending.error.clone().unwrap_or_else(|| {
                EngineError::new(
                    ErrorCode::StorageError,
                    "The completion record could not be saved.",
                )
            });
            let rollback = match rollback_replacement_for_job(
                &connection,
                self.db.path(),
                Some(self),
                &final_ending.id,
            ) {
                Ok(outcome) => outcome,
                Err(error) => {
                    eprintln!(
                        "HentaiPaw Downloader: could not roll back Download Job {} after its completion record failed: {error}",
                        final_ending.id
                    );
                    RollbackOutcome::NotNeeded
                }
            };
            let error = ended_replacement_error(&final_ending.id, original_error, Ok(rollback));
            let _ = storage::replace_failed_job_error(
                &connection,
                self.db.path(),
                &final_ending.id,
                &error,
            );
            final_ending.error = Some(error);
        }
        if let Some(error) = &fallback_error {
            let job_id = &final_ending.id;
            let message = match outcome {
                EndingOutcome::EndingAndClaims => format!(
                    "saved Download Job {job_id} and its next job claims after a persistence retry: {error}"
                ),
                EndingOutcome::EndingOnly => format!(
                    "saved the terminal state of {job_id} but not its next job claims; continuing from memory: {error}"
                ),
                EndingOutcome::FailedInsteadOfCompletedAndClaims => format!(
                    "could not save the requested completion of {job_id}; saved it as failed(storage_error) with its next job claims: {error}"
                ),
                EndingOutcome::FailedInsteadOfCompletedOnly => format!(
                    "could not save the requested completion of {job_id} with its next job claims; saved failed(storage_error) without claims and continuing from memory: {error}"
                ),
                EndingOutcome::Nothing => format!(
                    "could not persist the terminal state of {job_id}; releasing its slot from memory so the queue continues: {error}"
                ),
            };
            eprintln!("HentaiPaw Downloader: {message}");
        }

        // 다른 writer를 기다리는 동안 보고된 진행률을 보존하도록 현재 항목에
        // 작업 id별로 적용한다. 종료와 클레임에 대한 스냅샷은 이 한 번뿐이다.
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        let mut completed_applied = false;
        if let Some(current) = state.jobs.iter_mut().find(|job| job.id == final_ending.id) {
            current.status = final_ending.status;
            current.error = final_ending.error.clone();
            if final_ending.status == JobStatus::Completed {
                current.progress = final_ending.progress;
                completed_applied = true;
            } else {
                current.progress.completed = current
                    .progress
                    .completed
                    .max(final_ending.progress.completed);
                if final_ending.progress.total.is_some() {
                    current.progress.total = final_ending.progress.total;
                }
            }
            if final_ending.metadata.is_some() {
                current.metadata = final_ending.metadata;
            }
            current.output_folder = final_ending.output_folder.clone();
            current.output_archive = final_ending.output_archive.clone();
        }
        if completed_applied {
            state.completed_count += 1;
        }
        for job_id in superseded_jobs {
            state.jobs.retain(|job| job.id != job_id);
            state.job_settings.remove(&job_id);
            state.paused_by_all.remove(&job_id);
        }
        let started = Self::apply_claims_locked(&mut state, &claimed);
        self.publish_locked(&mut state);
        started
    }

    /// 작업에 남은 교체 백업이 있으면 되돌린다. 되돌리지 못하면 오류를 돌려준다.
    fn rollback_unfinished_replacement_backup(
        &self,
        connection: &Connection,
        job_id: &str,
    ) -> Result<(), EngineError> {
        match rollback_replacement_for_job(connection, self.db.path(), Some(self), job_id)? {
            RollbackOutcome::Failed(error) => Err(error),
            RollbackOutcome::Restored { .. } | RollbackOutcome::NotNeeded => Ok(()),
        }
    }

    /// 제어 명령 하나의 전이를 계획하고, 한 Immediate 트랜잭션으로 저장한 뒤
    /// 상태와 스냅샷에 적용한다. 통하지 않는 상태이거나 없는 작업이면 아무것도
    /// 바꾸지 않는다. 공개가 시작된 작업에 온 일시정지·취소는 상태를 바꾸지 않고
    /// 그 시도가 끝나기를 기다리기만 한다. DB 연결 잠금을 함수 끝까지 쥐므로
    /// 정리 계획을 읽는 동안 공개가 시작될 수 없다.
    fn control_job_blocking(
        &self,
        job_id: &str,
        command: JobCommand,
    ) -> Result<Option<ControlPlan>, EngineError> {
        let mut connection = self.db.lock();

        // 정리 계획은 SQLite를 읽으므로 상태 잠금 밖에서 세운다.
        let cleanup_root = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let Some(job) = state.jobs.iter().find(|job| job.id == job_id) else {
                return Ok(None);
            };
            if !command.applies_to(job.status) {
                return Ok(None);
            }
            if command.stops_attempt() {
                if let Some(attempt) = state
                    .running
                    .get(job_id)
                    .filter(|attempt| attempt.is_publishing())
                {
                    return Ok(Some(ControlPlan::wait_for(Arc::clone(attempt))));
                }
            }
            if command.cleans_staging() {
                state
                    .job_settings
                    .get(job_id)
                    .map(|settings| settings.download_root.clone())
            } else {
                None
            }
        };
        let cleanup = match cleanup_root {
            Some(download_root) => {
                storage::staging_cleanup_plan(&connection, self.db.path(), job_id, &download_root)?
            }
            None => None,
        };
        // 공개 중인 작업은 위에서 시도가 끝나기를 기다리기로 정했으므로 여기서는
        // 진행 중이 아닌 작업에 남은 백업을 먼저 되돌린다. 되돌리지 못하면
        // 상태를 바꾸지 않고 오류를 돌려준다.
        self.rollback_unfinished_replacement_backup(&connection, job_id)?;

        let (target, claimed_jobs, old_running, start_over_article) = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let target_index = state
                .jobs
                .iter()
                .position(|job| job.id == job_id)
                .expect("target job was just found");
            let mut target = state.jobs[target_index].clone();
            target.status = command.target_status();
            target.error = None;
            target.output_folder = None;
            target.output_archive = None;
            if command == JobCommand::StartOver {
                target.progress = JobProgress::default();
                target.metadata = None;
            }
            let old_running = state.running.get(job_id).cloned();
            let mut claimed_jobs = plan_claims(
                &state,
                &[(
                    target_index,
                    ClaimCandidate {
                        status: target.status,
                        article_id: target.article_id,
                        running: state.running.contains_key(job_id),
                        reserved: false,
                    },
                )],
                state.settings.max_concurrent_jobs,
            );
            if let Some(position) = claimed_jobs.iter().position(|job| job.id == job_id) {
                target.status = JobStatus::Resolving;
                target.error = None;
                claimed_jobs[position] = target.clone();
            }
            let start_over_article =
                (command == JobCommand::StartOver).then_some(target.article_id);
            (target, claimed_jobs, old_running, start_over_article)
        };
        storage::persist_job_transition(
            &mut connection,
            self.db.path(),
            &target,
            &claimed_jobs,
            command == JobCommand::StartOver,
        )?;
        if let Some(article_id) = start_over_article {
            self.article_cache.remove(article_id);
        }

        let started = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            if let Some(current) = state.jobs.iter_mut().find(|job| job.id == job_id) {
                current.status = target.status;
                current.error = target.error.clone();
                current.output_folder = None;
                current.output_archive = None;
                if command == JobCommand::StartOver {
                    current.progress = JobProgress::default();
                    current.metadata = None;
                }
            }
            // 개별 제어 명령 뒤의 일시정지는 언제나 개별 일시정지(또는 없음)다.
            state.paused_by_all.remove(&target.id);
            if let Some(running) = &old_running {
                running.release_seat();
                if command.stops_attempt() {
                    running.cancel();
                }
            }
            let started = Self::apply_claims_locked(&mut state, &claimed_jobs);
            self.publish_locked(&mut state);
            started
        };
        let wait_for = if command.stops_attempt() {
            old_running
        } else {
            None
        };
        Ok(Some(ControlPlan {
            started,
            wait_for,
            cleanup,
        }))
    }

    /// 모두 일시정지 전이를 계획하고 한 트랜잭션으로 저장한 뒤 상태에 적용한다.
    /// 저장하지 못하면 시도를 취소하지 않고 오류를 돌려준다.
    fn pause_all_blocking(&self) -> Result<Option<AllJobsControlPlan>, EngineError> {
        let mut connection = self.db.lock();

        let (targets, old_attempts, publishing_attempts) = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let mut targets = Vec::new();
            let mut old_attempts = Vec::new();
            let mut publishing_attempts = Vec::new();
            for job in &state.jobs {
                if !job.status.is_in_progress() {
                    continue;
                }
                if let Some(attempt) = state
                    .running
                    .get(&job.id)
                    .filter(|attempt| attempt.is_publishing())
                {
                    publishing_attempts.push(Arc::clone(attempt));
                    continue;
                }
                let mut target = job.clone();
                target.status = JobStatus::Paused;
                target.error = None;
                target.output_folder = None;
                target.output_archive = None;
                targets.push(target);
                if let Some(attempt) = state.running.get(&job.id) {
                    old_attempts.push(Arc::clone(attempt));
                }
            }
            (targets, old_attempts, publishing_attempts)
        };
        if targets.is_empty() {
            if publishing_attempts.is_empty() {
                return Ok(None);
            }
            return Ok(Some(AllJobsControlPlan {
                started: Vec::new(),
                wait_for: publishing_attempts,
            }));
        }

        for target in &targets {
            self.rollback_unfinished_replacement_backup(&connection, &target.id)?;
        }

        storage::persist_pause_all(&mut connection, self.db.path(), &targets)?;
        let mut wait_for = publishing_attempts;
        {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            for target in &targets {
                if let Some(current) = state.jobs.iter_mut().find(|job| job.id == target.id) {
                    current.status = JobStatus::Paused;
                    current.error = None;
                    current.output_folder = None;
                    current.output_archive = None;
                }
                state.paused_by_all.insert(target.id.clone());
            }
            for attempt in &old_attempts {
                attempt.release_seat();
                attempt.cancel();
            }
            wait_for.extend(old_attempts);
            self.publish_locked(&mut state);
        }
        Ok(Some(AllJobsControlPlan {
            started: Vec::new(),
            wait_for,
        }))
    }

    /// 모두 재개 전이를 계획하고 한 트랜잭션으로 저장한 뒤 상태에 적용한다.
    /// 개별 일시정지로 남은 작업은 건드리지 않는다.
    fn resume_all_blocking(&self) -> Result<Option<AllJobsControlPlan>, EngineError> {
        let mut connection = self.db.lock();
        let (targets, claimed_jobs) = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            let mut targets = Vec::new();
            let mut overrides = Vec::new();
            for (index, job) in state.jobs.iter().enumerate() {
                if job.status == JobStatus::Paused && state.paused_by_all.contains(&job.id) {
                    let running = state.running.contains_key(&job.id);
                    let mut target = job.clone();
                    target.status = JobStatus::Queued;
                    target.error = None;
                    target.output_folder = None;
                    target.output_archive = None;
                    overrides.push((
                        index,
                        ClaimCandidate {
                            status: JobStatus::Queued,
                            article_id: job.article_id,
                            running,
                            reserved: running,
                        },
                    ));
                    targets.push(target);
                }
            }
            if targets.is_empty() {
                return Ok(None);
            }
            let mut claimed_jobs =
                plan_claims(&state, &overrides, state.settings.max_concurrent_jobs);
            for target in &mut targets {
                if let Some(position) = claimed_jobs.iter().position(|job| job.id == target.id) {
                    target.status = JobStatus::Resolving;
                    target.error = None;
                    claimed_jobs[position] = target.clone();
                }
            }
            (targets, claimed_jobs)
        };

        for target in &targets {
            self.rollback_unfinished_replacement_backup(&connection, &target.id)?;
        }

        storage::persist_resume_all(&mut connection, self.db.path(), &targets, &claimed_jobs)?;
        let started = {
            let mut state = self.state.lock().expect("engine state mutex poisoned");
            for target in &targets {
                if let Some(current) = state.jobs.iter_mut().find(|job| job.id == target.id) {
                    current.status = target.status;
                    current.error = target.error.clone();
                    current.output_folder = None;
                    current.output_archive = None;
                }
                state.paused_by_all.remove(&target.id);
                if target.status == JobStatus::Queued {
                    if let Some(attempt) = state.running.get(&target.id) {
                        attempt.reserve_seat();
                    }
                }
            }
            let started = Self::apply_claims_locked(&mut state, &claimed_jobs);
            self.publish_locked(&mut state);
            started
        };
        Ok(Some(AllJobsControlPlan {
            started,
            wait_for: Vec::new(),
        }))
    }

    /// 상태 잠금을 쥔 채 새 시도와 완료 신호 수신자를 등록한다. 반환된 값은
    /// worker로 넘긴다.
    fn register_attempt_locked(state: &mut State, job_id: &str) -> StartedAttempt {
        let (attempt, worker_done) = Attempt::new(job_id, false);
        let first_request = FirstRequestGuard::new(state.first_requests.register());
        state
            .running
            .insert(job_id.to_string(), Arc::clone(&attempt));
        StartedAttempt {
            attempt,
            worker_done,
            first_request,
        }
    }

    fn spawn_attempt(self: &Arc<Self>, started: StartedAttempt) -> bool {
        let StartedAttempt {
            attempt,
            worker_done,
            first_request,
        } = started;
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return false;
        }
        let handle = tokio::runtime::Handle::current().spawn(run_job(
            Arc::clone(self),
            attempt,
            worker_done,
            first_request,
        ));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
        true
    }

    /// `spawn_attempt`가 이미 종료 중이면 `false`를 돌려주므로, 시작을 한
    /// 곳에서 끊고 반복문마다 종료 깃발을 다시 확인하지 않는다. 시작하지 못한
    /// 시도의 완료 신호 수신자는 시도 목록을 버릴 때 함께 닫힌다.
    pub(super) fn spawn_attempts(
        self: &Arc<Self>,
        attempts: impl IntoIterator<Item = StartedAttempt>,
    ) {
        for started in attempts {
            if !self.spawn_attempt(started) {
                break;
            }
        }
    }

    /// Start the one recovery scheduling pass that claims the free active
    /// slots for restored unfinished jobs. The task is registered like a job
    /// worker so shutdown aborts it if it has not started yet; once it holds
    /// the lifecycle read gate, shutdown waits for its claim/publication/spawn
    /// sequence to finish and then aborts the workers it started.
    pub(super) fn spawn_recovery_scheduler(self: &Arc<Self>) -> bool {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutting_down.load(Ordering::SeqCst) {
            return false;
        }
        let handle =
            tokio::runtime::Handle::current().spawn(start_recovered_jobs(Arc::clone(self)));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
        true
    }
}

async fn start_recovered_jobs(inner: Arc<Inner>) {
    let lifecycle = Arc::clone(&inner.lifecycle).read_owned().await;
    if inner.shutdown_requested.load(Ordering::SeqCst) || inner.shutting_down.load(Ordering::SeqCst)
    {
        return;
    }
    let task_inner = Arc::clone(&inner);
    match task_inner
        .run_db_op(move |inner| {
            let _lifecycle = lifecycle;
            let claimed = inner.claim_recovered_blocking();
            inner.spawn_attempts(claimed);
            Ok(())
        })
        .await
    {
        Ok(()) => {}
        Err(error) => {
            eprintln!("HentaiPaw Downloader: could not start recovered Download Jobs: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(
        status: JobStatus,
        article_id: u64,
        running: bool,
        reserved: bool,
    ) -> ClaimCandidate {
        ClaimCandidate {
            status,
            article_id,
            running,
            reserved,
        }
    }

    #[test]
    fn reserved_resumed_job_holds_only_its_own_seat_in_queue_order() {
        let claimed = plan_claim_indices(
            &[
                candidate(JobStatus::Queued, 1, true, true),
                candidate(JobStatus::Queued, 2, false, false),
                candidate(JobStatus::Queued, 3, false, false),
            ],
            2,
        );
        assert_eq!(claimed, vec![1], "B는 빈 자리에서 시작하고 C는 기다린다");

        let claimed = plan_claim_indices(
            &[
                candidate(JobStatus::Queued, 2, false, false),
                candidate(JobStatus::Queued, 1, true, true),
                candidate(JobStatus::Queued, 3, false, false),
            ],
            1,
        );
        assert_eq!(
            claimed,
            vec![0],
            "자리를 맡아 둔 작업보다 앞서 기다리던 작업이 한도 1에서도 자리를 먼저 받는다"
        );

        let claimed = plan_claim_indices(
            &[
                candidate(JobStatus::Queued, 1, true, true),
                candidate(JobStatus::Queued, 1, false, false),
                candidate(JobStatus::Queued, 3, false, false),
            ],
            2,
        );
        assert_eq!(
            claimed,
            vec![2],
            "자리를 맡아 둔 작업과 같은 Article의 작업은 그 Article이 풀릴 때까지 기다린다"
        );
    }
}
