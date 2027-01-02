use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use tokio::sync::watch;

use super::rollback::{rollback_replacement_for_job, RollbackOutcome};
use super::{io_error, shutting_down_error, DownloaderEngine, Inner};
use crate::error::{EngineError, ErrorCode};
use crate::model::{DownloadJob, EngineSnapshot, JobStatus, OutputMode};
use crate::naming;
use crate::replacement;
use crate::staging;
use crate::storage::{self, Database, LoadedJob};

/// 잠깐 남은 항목이 사라진 뒤 폴더 정리를 다시 시도하는 전체 한도.
const CLEANUP_RETRY_BUDGET: Duration = Duration::from_secs(3);
const CLEANUP_RETRY_INITIAL: Duration = Duration::from_millis(10);
const CLEANUP_RETRY_MAX: Duration = Duration::from_millis(100);

/// 지우기 명령 하나가 staging 부모 삭제 경합을 다시 시도하는 전체 한도.
struct RemovalRetry {
    schedule: Option<staging::RetrySchedule>,
}

impl RemovalRetry {
    fn new() -> Self {
        Self { schedule: None }
    }

    /// 잠금을 쥐지 않은 비동기 대기로 다음 시도까지 쉰다. 한도가 끝났으면 `false`다.
    async fn wait(&mut self) -> bool {
        let schedule = self
            .schedule
            .get_or_insert_with(staging::RetrySchedule::new);
        let Some(sleep) = schedule.next_sleep() else {
            return false;
        };
        tokio::time::sleep(sleep).await;
        true
    }
}

/// 첫 정리 시도에서 빈 폴더를 지우지 못했을 때 뒤에서 이어서 할 일.
///
/// 재시도는 파일을 다시 지우지 않고 빈 폴더만 지운다.
#[derive(Clone)]
pub(super) enum CleanupRetry {
    Staging {
        staging: staging::OwnedStagingFolder,
    },
    PendingCleanup {
        row: storage::PendingCleanup,
    },
    Parent {
        parent: PathBuf,
    },
}

/// 완료 worker의 파일 뒤처리 동안 살아 있는 표시. drop되면 기다리던 쪽이
/// 깨어난다.
pub(super) struct PostProcessingGuard {
    inner: Arc<Inner>,
    job_id: String,
}

impl Inner {
    pub(super) fn begin_post_processing(self: &Arc<Self>, job_id: &str) -> PostProcessingGuard {
        let (done, _) = watch::channel(());
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .post_processing
            .insert(job_id.to_string(), done);
        PostProcessingGuard {
            inner: Arc::clone(self),
            job_id: job_id.to_string(),
        }
    }
}

impl Drop for PostProcessingGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.inner.state.lock() {
            state.post_processing.remove(&self.job_id);
        }
    }
}

/// 완료 worker의 뒤처리가 끝나 표시가 지워질 때까지 기다린다.
async fn wait_for_post_processing(mut receiver: watch::Receiver<()>) {
    while receiver.changed().await.is_ok() {}
}

fn shutdown_requested(inner: &Inner) -> bool {
    inner.shutdown_requested.load(Ordering::SeqCst) || inner.shutting_down.load(Ordering::SeqCst)
}

impl DownloaderEngine {
    /// 끝난 Download Job 하나를 목록에서 없앤다.
    ///
    /// `completed` 작업의 결과물은 그대로 두고, 교체를 마친 작업에 남은 백업
    /// 기록과 작업의 staging만 먼저 정리한다. `failed`·`cancelled` 작업은
    /// 되돌리지 못한 백업을 먼저 되돌리고 staging을 지운 뒤 행을 없앤다. 파일
    /// 삭제나 백업 되돌리기가 실패하면 작업을 목록에 남기고 오류를 돌려준다.
    /// 지울 파일은 정리했고 폴더만 남으면 작업은 목록에서 지우고 빈 폴더
    /// 삭제를 뒤에서 다시 시도한다. 상태가 맞지 않거나 없는 작업은 아무것도
    /// 바꾸지 않고 최신 스냅샷을 돌려준다.
    pub async fn remove_job(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        if shutdown_requested(&self.inner) {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        let job_id_owned = job_id.to_string();
        let mut retry = RemovalRetry::new();
        loop {
            let _cleanup_turn = inner.cleanup_turn.lock().await;
            let lifecycle = Arc::clone(&inner.lifecycle).read_owned().await;
            if shutdown_requested(&inner) {
                return Err(shutting_down_error());
            }
            let _deletion_gate = inner.deletion_gate.lock().await;
            let (eligible, memory_status, running, post_processing) = {
                let state = inner.state.lock().expect("engine state mutex poisoned");
                match state.jobs.iter().find(|job| job.id == job_id) {
                    Some(job)
                        if matches!(
                            job.status,
                            JobStatus::Completed | JobStatus::Failed | JobStatus::Cancelled
                        ) =>
                    {
                        (
                            true,
                            Some(job.status),
                            state.running.get(job_id).cloned(),
                            state
                                .post_processing
                                .get(job_id)
                                .map(watch::Sender::subscribe),
                        )
                    }
                    _ => (false, None, None, None),
                }
            };
            if !eligible {
                return Ok(self.snapshot());
            }
            if let Some(attempt) = running {
                drop(_deletion_gate);
                drop(lifecycle);
                drop(_cleanup_turn);
                attempt.wait_finished().await;
                continue;
            }
            if let Some(receiver) = post_processing {
                drop(_deletion_gate);
                drop(lifecycle);
                drop(_cleanup_turn);
                wait_for_post_processing(receiver).await;
                continue;
            }
            let job_id_for_op = job_id_owned.clone();
            let outcome = inner
                .run_db_op(move |inner| {
                    let _lifecycle = lifecycle;
                    let connection = inner.db.lock();
                    inner.remove_job_with_connection(
                        &connection,
                        inner.db.path(),
                        &job_id_for_op,
                        memory_status,
                    )
                })
                .await?;
            match outcome {
                RemoveJobAttempt::Done { snapshot, retries } => {
                    for retry in retries {
                        self.inner.spawn_cleanup_retry(retry);
                    }
                    return Ok(snapshot);
                }
                RemoveJobAttempt::Race(error) => {
                    drop(_deletion_gate);
                    drop(_cleanup_turn);
                    if shutdown_requested(&inner) {
                        return Err(shutting_down_error());
                    }
                    if !retry.wait().await {
                        return Err(error);
                    }
                    if shutdown_requested(&inner) {
                        return Err(shutting_down_error());
                    }
                }
            }
        }
    }

    /// 완료된 Download Job을 모두 목록에서 없앤다.
    ///
    /// 결과물과 **Completed History**는 그대로 둔다. 파일 삭제가 실패한 완료
    /// 작업은 목록에 남기고 오류를 돌려준다. 지울 파일은 정리했고 폴더만 남은
    /// 완료 작업은 목록에서 지우고 빈 폴더 삭제를 뒤에서 다시 시도한다. 같은
    /// 부모 폴더만 남은 재시도는 이번 호출에서 부모마다 하나만 만든다. 목록이
    /// 바뀌었으면 오류를 돌려주기 전에 새 스냅샷을 발행한다.
    pub async fn clear_completed_jobs(&self) -> Result<EngineSnapshot, EngineError> {
        if shutdown_requested(&self.inner) {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        let _cleanup_turn = inner.cleanup_turn.lock().await;
        let mut retry = RemovalRetry::new();
        let mut hard_error: Option<EngineError> = None;
        let mut only_jobs: Option<HashSet<String>> = None;
        loop {
            let lifecycle = Arc::clone(&inner.lifecycle).read_owned().await;
            if shutdown_requested(&inner) {
                return Err(shutting_down_error());
            }
            let _deletion_gate = inner.deletion_gate.lock().await;
            let filter = only_jobs.clone();
            let attempt = inner
                .run_db_op(move |inner| {
                    let _lifecycle = lifecycle;
                    let connection = inner.db.lock();
                    inner.clear_completed_jobs_attempt(&connection, filter.as_ref())
                })
                .await?;
            match attempt {
                ClearCompletedAttempt::Done { result, retries } => {
                    for retry in retries {
                        self.inner.spawn_cleanup_retry(retry);
                    }
                    if let Some(error) = hard_error {
                        return Err(error);
                    }
                    return result;
                }
                ClearCompletedAttempt::Wait(waiting) => {
                    drop(_deletion_gate);
                    for receiver in waiting {
                        wait_for_post_processing(receiver).await;
                    }
                }
                ClearCompletedAttempt::Retry {
                    race_error,
                    attempt_error,
                    retries,
                    raced,
                } => {
                    for retry in retries {
                        self.inner.spawn_cleanup_retry(retry);
                    }
                    if hard_error.is_none() {
                        hard_error = attempt_error;
                    }
                    drop(_deletion_gate);
                    if shutdown_requested(&inner) {
                        return Err(shutting_down_error());
                    }
                    if !retry.wait().await {
                        return Err(hard_error.unwrap_or(race_error));
                    }
                    if shutdown_requested(&inner) {
                        return Err(shutting_down_error());
                    }
                    only_jobs = Some(raced.into_iter().collect());
                }
            }
        }
    }

    /// 완료된 Download Job 하나의 결과물을 Windows 휴지통으로 보낸다.
    ///
    /// 작업과 **Completed History**는 남고, 보낸 쪽의 저장 위치만 비운다.
    /// 다른 Article의 **Completed History**가 가리키는 경로, 연결 경로, 교체
    /// 작업이 다루는 경로는 옮기지 않고 오류로 거부한다. 두 경로가 있으면 둘 다
    /// 확인한 뒤에만 옮기기 시작하며, 한쪽만 성공하면 성공한 쪽만 기록에서
    /// 비우고 오류를 돌려준다. 이미 없는 경로는 삭제된 것으로 본다.
    pub async fn delete_job_files(&self, job_id: &str) -> Result<EngineSnapshot, EngineError> {
        if self.inner.shutdown_requested.load(Ordering::SeqCst)
            || self.inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        let inner = Arc::clone(&self.inner);
        let _cleanup_turn = inner.cleanup_turn.lock().await;
        let _lifecycle = Arc::clone(&inner.lifecycle).read_owned().await;
        if inner.shutdown_requested.load(Ordering::SeqCst)
            || inner.shutting_down.load(Ordering::SeqCst)
        {
            return Err(shutting_down_error());
        }
        // 확인부터 마지막 휴지통 이동과 저장까지 이 잠금을 쥔다. 일반 작업의
        // 이름 경합은 막지 않고, 교체 작업만 이 경로를 다루지 못하게 기다린다.
        // 상태 잠금은 쥐지 않으므로 이동이 오래 걸려도 관찰을 막지 않는다.
        let _deletion_gate = inner.deletion_gate.lock().await;
        let job_id_owned = job_id.to_string();
        let prepared = inner
            .run_db_op(move |inner| {
                let connection = inner.db.lock();
                let Some(loaded) =
                    storage::load_job_for_recovery(&connection, inner.db.path(), &job_id_owned)?
                else {
                    return Ok(None);
                };
                if loaded.job.status != JobStatus::Completed
                    || (loaded.job.output_folder.is_none() && loaded.job.output_archive.is_none())
                {
                    return Ok(None);
                }
                let keys = deletion_reserved_keys(&loaded.job);
                // DB 잠금 안에서 예약을 세우므로 이름 후보를 기록하는 다른
                // 작업의 트랜잭션과 겹치지 않는다.
                inner.register_deleting_outputs(&keys);
                match plan_job_file_deletion(&connection, inner.db.path(), &loaded) {
                    Ok(plan) => Ok(Some((plan, keys))),
                    Err(error) => {
                        inner.release_deleting_outputs(&keys);
                        Err(error)
                    }
                }
            })
            .await?;
        let Some((plan, keys)) = prepared else {
            return Ok(self.snapshot());
        };
        let _deleting_guard = DeletingOutputsGuard {
            inner: Arc::clone(&inner),
            keys,
        };
        async {
            let mut last_snapshot = self.snapshot();
            for (part, path_plan) in [
                (DeletePathPart::Folder, plan.folder),
                (DeletePathPart::Archive, plan.archive),
            ] {
                let Some(DeletePathPlan { path, action }) = path_plan else {
                    continue;
                };
                match action {
                    DeletePathAction::Missing | DeletePathAction::Taken => {
                        last_snapshot = inner
                            .clear_output_path_and_publish(&plan.job_id, part)
                            .await?;
                    }
                    DeletePathAction::Move => {
                        let trash = Arc::clone(&inner.trash);
                        let trash_path = path.clone();
                        match inner.run_file_op(move || trash.recycle(&trash_path)).await {
                            Ok(()) => {
                                last_snapshot = inner
                                    .clear_output_path_and_publish(&plan.job_id, part)
                                    .await?;
                            }
                            Err(mut error) => {
                                if error.path.is_none() {
                                    error.path = Some(path.to_string_lossy().into_owned());
                                }
                                return Err(error);
                            }
                        }
                    }
                }
            }
            Ok(last_snapshot)
        }
        .await
    }
}

impl Inner {
    pub(super) fn deleting_output_keys(&self) -> HashSet<String> {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .deleting_outputs
            .clone()
    }

    pub(super) fn is_output_path_deleting(&self, path: &Path) -> bool {
        let key = naming::path_key(path);
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .deleting_outputs
            .contains(&key)
    }

    fn register_deleting_outputs(&self, keys: &HashSet<String>) {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .deleting_outputs
            .extend(keys.iter().cloned());
    }

    fn release_deleting_outputs(&self, keys: &HashSet<String>) {
        self.state
            .lock()
            .expect("engine state mutex poisoned")
            .deleting_outputs
            .retain(|key| !keys.contains(key));
    }
}

impl Inner {
    /// 호출자가 DB 연결 잠금을 쥔 채 작업 하나를 목록에서 없앤다.
    /// 상태가 맞지 않거나 없는 작업은 아무것도 바꾸지 않는다.
    fn remove_job_with_connection(
        &self,
        conn: &Connection,
        db_path: &Path,
        job_id: &str,
        memory_status: Option<JobStatus>,
    ) -> Result<RemoveJobAttempt, EngineError> {
        let Some(loaded) = storage::load_job_for_recovery(conn, db_path, job_id)? else {
            return Ok(RemoveJobAttempt::Done {
                snapshot: self.snapshot(),
                retries: Vec::new(),
            });
        };
        let effective_status = memory_status
            .filter(|status| status.is_terminal())
            .unwrap_or(loaded.job.status);
        match effective_status {
            JobStatus::Completed => self.remove_staged_job_with_connection(conn, db_path, &loaded),
            JobStatus::Failed | JobStatus::Cancelled => {
                match rollback_replacement_for_job(conn, db_path, Some(self), job_id)? {
                    RollbackOutcome::Failed(error) => {
                        return Err(match error.code {
                            ErrorCode::ReplacementBackupRemaining | ErrorCode::IoError => error,
                            _ => {
                                let mut mapped =
                                    EngineError::new(ErrorCode::IoError, error.message);
                                mapped.path = error.path;
                                mapped
                            }
                        });
                    }
                    RollbackOutcome::Restored { .. } | RollbackOutcome::NotNeeded => {}
                }
                self.remove_staged_job_with_connection(conn, db_path, &loaded)
            }
            _ => Ok(RemoveJobAttempt::Done {
                snapshot: self.snapshot(),
                retries: Vec::new(),
            }),
        }
    }

    fn remove_staged_job_with_connection(
        &self,
        conn: &Connection,
        db_path: &Path,
        loaded: &LoadedJob,
    ) -> Result<RemoveJobAttempt, EngineError> {
        match cleanup_and_delete_job(
            conn,
            db_path,
            &loaded.job.id,
            &loaded.settings.download_root,
        )? {
            RemoveStagingRow::Done(retry) => Ok(RemoveJobAttempt::Done {
                snapshot: self.forget_jobs_and_publish(std::slice::from_ref(&loaded.job.id)),
                retries: retry.into_iter().collect(),
            }),
            RemoveStagingRow::Race(error) => Ok(RemoveJobAttempt::Race(error)),
        }
    }

    /// 호출자가 DB 연결 잠금을 쥔 채 완료된 작업을 모두 정리할 수 있는지 본다.
    /// 뒤처리 중인 worker가 있으면 아무것도 바꾸지 않고 그 신호를 돌려준다.
    fn clear_completed_jobs_attempt(
        &self,
        connection: &Connection,
        only_jobs: Option<&HashSet<String>>,
    ) -> Result<ClearCompletedAttempt, EngineError> {
        let completed = storage::load_jobs(connection, self.db.path())?
            .into_iter()
            .filter(|loaded| {
                loaded.job.status == JobStatus::Completed
                    && only_jobs.is_none_or(|ids| ids.contains(&loaded.job.id))
            })
            .collect::<Vec<_>>();
        if completed.is_empty() {
            return Ok(ClearCompletedAttempt::Done {
                result: Ok(self.snapshot()),
                retries: Vec::new(),
            });
        }
        let waiting = {
            let state = self.state.lock().expect("engine state mutex poisoned");
            completed
                .iter()
                .filter_map(|loaded| {
                    state
                        .post_processing
                        .get(&loaded.job.id)
                        .map(watch::Sender::subscribe)
                })
                .collect::<Vec<_>>()
        };
        if !waiting.is_empty() {
            return Ok(ClearCompletedAttempt::Wait(waiting));
        }
        let ClearCompletedOutcome {
            result,
            retries,
            race_error,
            raced,
        } = self.clear_completed_jobs_with_connection(connection, completed);
        if let Some(race_error) = race_error {
            return Ok(ClearCompletedAttempt::Retry {
                race_error,
                attempt_error: result.err(),
                retries,
                raced,
            });
        }
        Ok(ClearCompletedAttempt::Done { result, retries })
    }

    /// 호출자가 DB 연결 잠금을 쥔 채 완료된 작업을 모두 정리한다.
    fn clear_completed_jobs_with_connection(
        &self,
        connection: &Connection,
        completed: Vec<LoadedJob>,
    ) -> ClearCompletedOutcome {
        let mut removed = Vec::new();
        let mut first_error = None;
        let mut race_error = None;
        let mut raced = Vec::new();
        let mut retries = Vec::new();
        let mut parent_retries = HashSet::new();
        for loaded in completed {
            let result = cleanup_and_delete_job(
                connection,
                self.db.path(),
                &loaded.job.id,
                &loaded.settings.download_root,
            );
            match result {
                Ok(RemoveStagingRow::Done(retry)) => {
                    removed.push(loaded.job.id);
                    if let Some(retry) = retry {
                        match retry {
                            CleanupRetry::Parent { parent } => {
                                if parent_retries.insert(parent.clone()) {
                                    retries.push(CleanupRetry::Parent { parent });
                                }
                            }
                            other => retries.push(other),
                        }
                    }
                }
                Ok(RemoveStagingRow::Race(error)) => {
                    raced.push(loaded.job.id);
                    if race_error.is_none() {
                        race_error = Some(error);
                    }
                }
                Err(error) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                }
            }
        }
        let snapshot = (!removed.is_empty()).then(|| self.forget_jobs_and_publish(&removed));
        let result = match (first_error, snapshot) {
            (Some(error), _) => Err(error),
            (None, Some(snapshot)) => Ok(snapshot),
            (None, None) => Ok(self.snapshot()),
        };
        ClearCompletedOutcome {
            result,
            retries,
            race_error,
            raced,
        }
    }

    /// 목록에서 사라진 작업을 메모리 상태에서 지우고 스냅샷을 한 번 발행한다.
    fn forget_jobs_and_publish(&self, removed: &[String]) -> EngineSnapshot {
        let mut state = self.state.lock().expect("engine state mutex poisoned");
        state
            .jobs
            .retain(|job| !removed.iter().any(|id| id == &job.id));
        for job_id in removed {
            state.job_settings.remove(job_id);
            state.running.remove(job_id);
            state.post_processing.remove(job_id);
            state.paused_by_all.remove(job_id);
        }
        self.publish_snapshot_locked(&mut state)
    }

    /// 휴지통으로 보낸(또는 이미 없던) 결과물 종류의 저장 위치를 DB와 메모리에서
    /// 비우고 새 스냅샷을 발행한다.
    async fn clear_output_path_and_publish(
        self: &Arc<Self>,
        job_id: &str,
        part: DeletePathPart,
    ) -> Result<EngineSnapshot, EngineError> {
        let job_id_owned = job_id.to_string();
        self.run_db_op(move |inner| {
            let connection = inner.db.lock();
            storage::clear_job_output_field(
                &connection,
                inner.db.path(),
                &job_id_owned,
                matches!(part, DeletePathPart::Folder),
            )?;
            let mut state = inner.state.lock().expect("engine state mutex poisoned");
            if let Some(job) = state.jobs.iter_mut().find(|job| job.id == job_id_owned) {
                match part {
                    DeletePathPart::Folder => job.output_folder = None,
                    DeletePathPart::Archive => job.output_archive = None,
                }
            }
            Ok(inner.publish_snapshot_locked(&mut state))
        })
        .await
    }
}

impl Inner {
    /// 완료·취소된 작업이 남긴 staging 정리를 백그라운드에서 시작한다.
    ///
    /// `open`은 이 작업을 기다리지 않는다. 작업 목록에 등록하므로 shutdown이
    /// 중단하고, 파일 작업은 [`Self::run_file_op`]으로 추적되어 종료가 끝까지
    /// 기다린다.
    pub(super) fn spawn_staging_cleanup(self: &Arc<Self>) -> bool {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return false;
        }
        let handle =
            tokio::runtime::Handle::current().spawn(cleanup_terminal_staging(Arc::clone(self)));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
        true
    }

    /// 첫 시도에서 폴더를 지우지 못한 정리를 잠금 없이 뒤에서 이어서 한다.
    pub(super) fn spawn_cleanup_retry(self: &Arc<Self>, retry: CleanupRetry) {
        let mut tasks = self.tasks.lock().expect("engine tasks mutex poisoned");
        if self.shutdown_requested.load(Ordering::SeqCst)
            || self.shutting_down.load(Ordering::SeqCst)
        {
            return;
        }
        let handle =
            tokio::runtime::Handle::current().spawn(run_cleanup_retry(Arc::clone(self), retry));
        tasks.retain(|task| !task.is_finished());
        tasks.push(handle);
    }
}

/// 첫 시도가 폴더를 지우지 못했을 때만, 잠금과 `post_processing` 표시를 쥐지
/// 않은 채 정해진 한도까지 빈 폴더 삭제만 다시 시도한다.
///
/// 작업별 staging 폴더나 교체 백업 폴더가 지워지면 그때부터 부모 폴더 정리에
/// 별도의 한도를 준다.
async fn run_cleanup_retry(inner: Arc<Inner>, mut retry: CleanupRetry) {
    let mut deadline = Instant::now() + CLEANUP_RETRY_BUDGET;
    let mut delay = CLEANUP_RETRY_INITIAL;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::time::sleep(delay.min(remaining)).await;
        if inner.shutdown_requested.load(Ordering::SeqCst)
            || inner.shutting_down.load(Ordering::SeqCst)
        {
            break;
        }
        match retry.clone() {
            CleanupRetry::Staging { staging } => {
                let staging_for_cleanup = staging.clone();
                let result = inner
                    .run_file_op(move || staging_for_cleanup.remove_empty_folder())
                    .await;
                match result {
                    Ok(staging::CleanupOutcome::Done) => {
                        let staging_for_parent = staging.clone();
                        let parent_result = inner
                            .run_file_op(move || staging_for_parent.remove_parent_if_empty())
                            .await;
                        match parent_result {
                            Ok(staging::CleanupOutcome::Done) => break,
                            Ok(staging::CleanupOutcome::Retry) | Err(_) => {
                                retry = CleanupRetry::Parent {
                                    parent: staging.parent().to_path_buf(),
                                };
                                deadline = Instant::now() + CLEANUP_RETRY_BUDGET;
                                delay = CLEANUP_RETRY_INITIAL;
                                continue;
                            }
                        }
                    }
                    Ok(staging::CleanupOutcome::Retry) | Err(_) => {}
                }
            }
            CleanupRetry::Parent { parent } => {
                let parent_for_cleanup = parent.clone();
                let result = inner
                    .run_file_op(move || {
                        staging::remove_staging_parent_dir_if_empty(&parent_for_cleanup)
                    })
                    .await;
                match result {
                    Ok(staging::CleanupOutcome::Done) => break,
                    Ok(staging::CleanupOutcome::Retry) | Err(_) => {}
                }
            }
            CleanupRetry::PendingCleanup { row } => {
                let row_for_cleanup = row.clone();
                let result = inner
                    .run_file_op(move || cleanup_pending_row_empty_folder_attempt(&row_for_cleanup))
                    .await;
                match result {
                    Ok(attempt) if attempt.target_removed => {
                        let path = row.path.clone();
                        let removed = inner
                            .run_db_op(move |inner| {
                                let conn = inner.db.lock();
                                storage::remove_pending_cleanup_path(&conn, inner.db.path(), &path)
                            })
                            .await;
                        if let Err(error) = removed {
                            eprintln!(
                                "HentaiPaw Downloader: could not remove cleaned path {} from pending cleanup: {error}",
                                row.path.display()
                            );
                        }
                        if attempt.parent == staging::CleanupOutcome::Done {
                            break;
                        }
                        retry = CleanupRetry::Parent {
                            parent: staging::staging_parent(&row.download_root),
                        };
                        deadline = Instant::now() + CLEANUP_RETRY_BUDGET;
                        delay = CLEANUP_RETRY_INITIAL;
                        continue;
                    }
                    Ok(_) | Err(_) => {}
                }
            }
        }
        delay = (delay * 2).min(CLEANUP_RETRY_MAX);
    }
}

/// `pending_cleanup`에 기록된 경로 하나를 실제로 지우고, 대상 경로 자체를
/// 지웠는지와 빈 부모 폴더 정리 결과를 돌려준다.
fn cleanup_pending_row_attempt(
    row: &storage::PendingCleanup,
) -> Result<staging::FolderCleanup, EngineError> {
    staging::ensure_download_root_accessible(&row.download_root)?;
    match row.kind {
        storage::PendingCleanupKind::BackupFolder => {
            replacement::cleanup_recorded_backup(&row.download_root, &row.job_id, &row.path, true)
        }
        storage::PendingCleanupKind::BackupArchive => {
            replacement::cleanup_recorded_backup(&row.download_root, &row.job_id, &row.path, false)
        }
        storage::PendingCleanupKind::StagingFolder => {
            let staging =
                staging::recover_staging_folder(&row.download_root, &row.job_id, &row.path)
                    .map_err(|detail| io_error(detail).with_path(row.path.to_string_lossy()))?;
            staging.remove_app_created_files()
        }
    }
}

/// 첫 정리 뒤의 재시도에서 기록된 파일은 건드리지 않고 빈 폴더만 지우고,
/// 지워지면 빈 부모 폴더 정리까지 시도한다.
fn cleanup_pending_row_empty_folder_attempt(
    row: &storage::PendingCleanup,
) -> Result<staging::FolderCleanup, EngineError> {
    staging::ensure_download_root_accessible(&row.download_root)?;
    let target_removed = match row.kind {
        storage::PendingCleanupKind::BackupFolder => {
            replacement::remove_empty_recorded_backup_folder(
                &row.download_root,
                &row.job_id,
                &row.path,
            )? == staging::CleanupOutcome::Done
        }
        storage::PendingCleanupKind::StagingFolder => {
            let staging =
                staging::recover_staging_folder(&row.download_root, &row.job_id, &row.path)
                    .map_err(|detail| io_error(detail).with_path(row.path.to_string_lossy()))?;
            staging.remove_empty_folder()? == staging::CleanupOutcome::Done
        }
        storage::PendingCleanupKind::BackupArchive => {
            return Err(io_error(format!(
                "The recorded replacement archive backup {} is not a folder; refusing to retry deleting a file.",
                row.path.display()
            ))
            .with_path(row.path.to_string_lossy()));
        }
    };
    if !target_removed {
        return Ok(staging::FolderCleanup {
            target_removed: false,
            parent: staging::CleanupOutcome::Retry,
        });
    }
    Ok(staging::FolderCleanup {
        target_removed: true,
        parent: staging::remove_staging_parent_if_empty(&row.download_root)?,
    })
}

/// 시작 때 `pending_cleanup`을 지운다. 읽기·기록은 DB 잠금 안에서, 파일 삭제는
/// DB 연결 잠금 밖에서 하나씩 한다. 지우지 못한 경로는 표에 남겨 다음 시작에
/// 다시 시도한다.
pub(super) fn cleanup_pending_at_startup(
    database: &Database,
    db_path: &Path,
) -> Result<(), EngineError> {
    let pending = {
        let conn = database.lock();
        storage::read_pending_cleanup(&conn, db_path)?
    };
    for row in pending {
        match cleanup_pending_row_attempt(&row) {
            Ok(attempt) if attempt.target_removed => {
                let conn = database.lock();
                storage::remove_pending_cleanup_path(&conn, db_path, &row.path)?;
            }
            Ok(_) => {
                eprintln!(
                    "HentaiPaw Downloader: could not clean pending path {} (will retry next start): files not created by the app may remain",
                    row.path.display()
                );
            }
            Err(error) => {
                eprintln!(
                    "HentaiPaw Downloader: could not clean pending path {} (will retry next start): {}",
                    row.path.display(),
                    error.message
                );
            }
        }
    }
    Ok(())
}

/// 완료 worker가 DB 연결 잠금 밖에서 `pending_cleanup`을 지운다.
pub(super) async fn cleanup_pending_leftovers(inner: &Arc<Inner>) -> Vec<CleanupRetry> {
    let pending = match inner
        .run_db_op(|inner| {
            let conn = inner.db.lock();
            storage::read_pending_cleanup(&conn, inner.db.path())
        })
        .await
    {
        Ok(pending) => pending,
        Err(error) => {
            eprintln!("HentaiPaw Downloader: could not read pending cleanup paths: {error}");
            return Vec::new();
        }
    };
    let mut retries = Vec::new();
    for row in pending {
        let path = row.path.clone();
        let row_for_cleanup = row.clone();
        let result = inner
            .run_file_op(move || cleanup_pending_row_attempt(&row_for_cleanup))
            .await;
        match result {
            Ok(attempt) if attempt.target_removed => {
                let path_for_db = path.clone();
                let removed = inner
                    .run_db_op(move |inner| {
                        let conn = inner.db.lock();
                        storage::remove_pending_cleanup_path(&conn, inner.db.path(), &path_for_db)
                    })
                    .await;
                if let Err(error) = removed {
                    eprintln!(
                        "HentaiPaw Downloader: could not remove cleaned path {} from pending cleanup: {error}",
                        path.display()
                    );
                }
                if attempt.parent == staging::CleanupOutcome::Retry {
                    retries.push(CleanupRetry::Parent {
                        parent: staging::staging_parent(&row.download_root),
                    });
                }
            }
            Ok(_) => {
                retries.push(CleanupRetry::PendingCleanup { row: row.clone() });
            }
            Err(error) => {
                eprintln!(
                    "HentaiPaw Downloader: could not clean pending path {} (will retry next start): {}",
                    path.display(),
                    error.message
                );
            }
        }
    }
    retries
}

/// 결과물 경로 중 어느 쪽을 옮길지 정하는 파일 삭제 계획.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeletePathPart {
    Folder,
    Archive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DeletePathAction {
    /// 휴지통 경계로 보낸다.
    Move,
    /// 이미 없는 파일이다. 저장 위치만 비운다.
    Missing,
    /// 다른 작업이 그 경로를 차지했다. 새 결과물을 휴지통으로 보내지 않도록
    /// 저장 위치만 비운다.
    Taken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeletePathPlan {
    path: PathBuf,
    action: DeletePathAction,
}

struct DeleteReady {
    job_id: String,
    folder: Option<DeletePathPlan>,
    archive: Option<DeletePathPlan>,
}

/// `clear_completed_jobs` 한 번의 시도. 정리할 완료 작업의 worker 뒤처리가
/// 아직 끝나지 않았으면 기다릴 신호를 돌려주고, 호출자가 기다린 뒤 다시 시도한다.
enum ClearCompletedAttempt {
    Done {
        result: Result<EngineSnapshot, EngineError>,
        retries: Vec<CleanupRetry>,
    },
    Wait(Vec<watch::Receiver<()>>),
    Retry {
        race_error: EngineError,
        attempt_error: Option<EngineError>,
        retries: Vec<CleanupRetry>,
        raced: Vec<String>,
    },
}

/// `remove_job` 한 번의 시도 결과.
enum RemoveJobAttempt {
    Done {
        snapshot: EngineSnapshot,
        retries: Vec<CleanupRetry>,
    },
    Race(EngineError),
}

/// staging 정리 뒤 작업 행 삭제까지의 결과.
enum RemoveStagingRow {
    Done(Option<CleanupRetry>),
    Race(EngineError),
}

/// 완료된 작업 모두 지우기 한 번의 처리 결과.
struct ClearCompletedOutcome {
    result: Result<EngineSnapshot, EngineError>,
    retries: Vec<CleanupRetry>,
    race_error: Option<EngineError>,
    raced: Vec<String>,
}

/// 삭제 예약을 들고 있다가 성공·오류·취소 어느 경로로 끝나도 푼다.
struct DeletingOutputsGuard {
    inner: Arc<Inner>,
    keys: HashSet<String>,
}

impl Drop for DeletingOutputsGuard {
    fn drop(&mut self) {
        self.inner.release_deleting_outputs(&self.keys);
    }
}

/// 이 작업이 지금 최종 결과물로 차지하고 있는 경로. 완료 전이면 기록된 최종
/// 이름과 모드로 나올 결과물까지 포함한다.
fn job_claimed_output_paths(loaded: &LoadedJob) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(folder) = &loaded.job.output_folder {
        paths.push(folder.clone());
    }
    if let Some(archive) = &loaded.job.output_archive {
        paths.push(archive.clone());
    }
    if loaded.job.status != JobStatus::Completed {
        if let Some(final_folder) = &loaded.final_folder {
            match loaded.settings.output_mode {
                OutputMode::Folder => paths.push(final_folder.clone()),
                OutputMode::Cbz => paths.push(naming::archive_path(final_folder)),
                OutputMode::FolderAndCbz => {
                    paths.push(final_folder.clone());
                    paths.push(naming::archive_path(final_folder));
                }
            }
        }
    }
    paths
}

/// 이 교체 작업이 아직 그 경로(또는 같은 Article의 이전 결과물)를 다루는 중인지.
fn replacement_is_using(other: &LoadedJob, target_job: &DownloadJob, path_key: &str) -> bool {
    if !other.job.is_replacement || other.job.id == target_job.id {
        return false;
    }
    let active = !other.job.status.is_terminal();
    let pending_target = other.job.status != JobStatus::Completed
        && (!other.backups.is_empty() || other.final_folder.is_some());
    if active && other.job.article_id == target_job.article_id {
        return true;
    }
    if active || pending_target {
        if job_claimed_output_paths(other)
            .iter()
            .any(|candidate| naming::path_key(candidate) == path_key)
        {
            return true;
        }
        if pending_target
            && !other.backups.is_empty()
            && other.job.article_id == target_job.article_id
        {
            return true;
        }
    }
    false
}

fn other_job_owns_path(other: &LoadedJob, target_job_id: &str, path_key: &str) -> bool {
    other.job.id != target_job_id
        && job_claimed_output_paths(other)
            .iter()
            .any(|candidate| naming::path_key(candidate) == path_key)
}

fn deletion_refusal(code: ErrorCode, path: &Path, message: String) -> EngineError {
    EngineError::new(code, message).with_path(path.to_string_lossy())
}

/// 파일 삭제 중 다른 작업이 같은 이름을 차지하지 못하게 예약할 기준 경로 키.
///
/// 결과물 폴더가 있으면 그 경로를, `.cbz`가 있으면 `.cbz` 경로와 그 이름의
/// 기준 경로를 함께 예약한다. 이름 후보는 항상 기준 경로로 비교하므로
/// `.cbz`만 지우는 동안에도 같은 이름의 새 작업이 결과물을 놓지 않는다.
fn deletion_reserved_keys(job: &DownloadJob) -> HashSet<String> {
    let mut keys = HashSet::new();
    if let Some(folder) = &job.output_folder {
        keys.insert(naming::path_key(folder));
    }
    if let Some(archive) = &job.output_archive {
        keys.insert(naming::path_key(archive));
        let text = archive.to_string_lossy();
        if let Some(base) = text.strip_suffix(".cbz") {
            keys.insert(naming::path_key(Path::new(base)));
        }
    }
    keys
}

/// 호출자가 DB 연결 잠금을 쥔 채 이미 읽은 완료 작업의 파일 삭제를 확인한다.
///
/// 두 경로를 모두 확인하고 거부 사유가 하나라도 있으면 아무것도 바꾸지 않고
/// 오류를 돌려준다. 호출자는 작업이 완료 상태이고 저장 위치가 하나 이상 있는지
/// 먼저 확인한다.
fn plan_job_file_deletion(
    conn: &Connection,
    db_path: &Path,
    loaded: &LoadedJob,
) -> Result<DeleteReady, EngineError> {
    let history = storage::read_completed_history(conn, db_path)?;
    let all_jobs = storage::load_jobs(conn, db_path)?;
    let targets = [
        (DeletePathPart::Folder, loaded.job.output_folder.clone()),
        (DeletePathPart::Archive, loaded.job.output_archive.clone()),
    ]
    .into_iter()
    .filter_map(|(part, path)| path.map(|path| (part, path)))
    .collect::<Vec<_>>();

    for (_, path) in &targets {
        let key = naming::path_key(path);
        if all_jobs
            .iter()
            .any(|other| replacement_is_using(other, &loaded.job, &key))
        {
            return Err(deletion_refusal(
                ErrorCode::OutputInUseByReplacement,
                path,
                format!(
                    "A replacement Download Job is handling {}, so its files cannot be deleted now.",
                    path.display()
                ),
            ));
        }
    }

    for (_, path) in &targets {
        let key = naming::path_key(path);
        let shared = history.iter().any(|record| {
            record.article_id != loaded.job.article_id
                && [
                    record.output_folder.as_deref(),
                    record.output_archive.as_deref(),
                ]
                .into_iter()
                .flatten()
                .any(|recorded| naming::path_key(recorded) == key)
        });
        if shared {
            return Err(deletion_refusal(
                ErrorCode::SharedOutputPath,
                path,
                format!(
                    "Another Article's Completed History also points to {}, so it was not deleted.",
                    path.display()
                ),
            ));
        }
    }

    let mut folder = None;
    let mut archive = None;
    for (part, path) in targets {
        let key = naming::path_key(&path);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(deletion_refusal(
                    ErrorCode::IoError,
                    &path,
                    format!(
                        "Could not inspect {} before deleting it: {error}",
                        path.display()
                    ),
                ));
            }
        };
        let action = if let Some(metadata) = metadata {
            if metadata.file_type().is_symlink() {
                return Err(deletion_refusal(
                    ErrorCode::OutputPathIsLink,
                    &path,
                    format!(
                        "{} is a symbolic link or junction, so it was not deleted.",
                        path.display()
                    ),
                ));
            }
            if all_jobs
                .iter()
                .any(|other| other_job_owns_path(other, &loaded.job.id, &key))
            {
                DeletePathAction::Taken
            } else {
                DeletePathAction::Move
            }
        } else {
            DeletePathAction::Missing
        };
        let path_plan = DeletePathPlan { path, action };
        match part {
            DeletePathPart::Folder => folder = Some(path_plan),
            DeletePathPart::Archive => archive = Some(path_plan),
        }
    }
    Ok(DeleteReady {
        job_id: loaded.job.id.clone(),
        folder,
        archive,
    })
}

/// 소유가 확인된 staging 폴더의 첫 정리를 시도한다.
pub(super) fn cleanup_staging_folder(
    staging: &staging::OwnedStagingFolder,
    slide_filenames: &[String],
) -> Result<staging::FolderCleanup, EngineError> {
    cleanup_staging_folder_attempt(staging, slide_filenames)
        .map_err(staging::InspectionError::into_error)
}

fn cleanup_staging_folder_attempt(
    staging: &staging::OwnedStagingFolder,
    slide_filenames: &[String],
) -> Result<staging::FolderCleanup, staging::InspectionError> {
    match staging.remove_owned_files_attempt(slide_filenames)? {
        staging::CleanupOutcome::Done => Ok(staging::FolderCleanup {
            target_removed: true,
            parent: staging.remove_parent_if_empty_attempt()?,
        }),
        staging::CleanupOutcome::Retry => Ok(staging::FolderCleanup {
            target_removed: false,
            parent: staging::CleanupOutcome::Retry,
        }),
    }
}

/// staging 폴더 첫 정리 결과에서 뒤에서 이어서 할 재시도를 만든다.
///
/// staging 폴더가 남았으면 그 폴더만 다시 시도하고, 폴더를 지운 뒤 부모가
/// 남았으면 부모에 별도의 재시도를 만든다.
pub(super) fn cleanup_retry_for_staging(
    staging: &staging::OwnedStagingFolder,
    cleanup: staging::FolderCleanup,
) -> Option<CleanupRetry> {
    if !cleanup.target_removed {
        return Some(CleanupRetry::Staging {
            staging: staging.clone(),
        });
    }
    if cleanup.parent == staging::CleanupOutcome::Retry {
        Some(CleanupRetry::Parent {
            parent: staging.parent().to_path_buf(),
        })
    } else {
        None
    }
}

/// 소유가 확인된 staging 계획 하나를 파일로 정리한다.
fn remove_staging_files(
    plan: &storage::StagingCleanupPlan,
) -> Result<staging::FolderCleanup, EngineError> {
    cleanup_staging_folder(&plan.staging, &plan.slide_filenames)
}

/// 호출자가 DB 연결 잠금을 쥔 채 작업 하나의 staging 파일을 정리한다.
fn cleanup_staging_for_job(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    download_root: &Path,
) -> Result<Option<CleanupRetry>, staging::InspectionError> {
    let Some(plan) = storage::staging_cleanup_plan(conn, db_path, job_id, download_root)
        .map_err(staging::InspectionError::new)?
    else {
        return Ok(None);
    };
    let cleanup = cleanup_staging_folder_attempt(&plan.staging, &plan.slide_filenames)?;
    Ok(cleanup_retry_for_staging(&plan.staging, cleanup))
}

/// 호출자가 DB 연결 잠금을 쥔 채 staging을 정리하고 성공하면 작업 행을 삭제한다.
fn cleanup_and_delete_job(
    conn: &Connection,
    db_path: &Path,
    job_id: &str,
    download_root: &Path,
) -> Result<RemoveStagingRow, EngineError> {
    match cleanup_staging_for_job(conn, db_path, job_id, download_root) {
        Ok(retry) => {
            storage::delete_job_row(conn, db_path, job_id)?;
            Ok(RemoveStagingRow::Done(retry))
        }
        Err(failure) if failure.is_race() => Ok(RemoveStagingRow::Race(failure.into_error())),
        Err(failure) => Err(failure.into_error()),
    }
}

/// 취소·처음부터 다시 받기로 버리기로 한 staging 파일만 정리한다.
///
/// 정리는 이미 커밋된 제어 명령의 뒤처리이므로 실패해도 기록만 남기고 명령은
/// 성공으로 끝난다.
pub(super) async fn cleanup_staging(inner: &Arc<Inner>, cleanup: storage::StagingCleanupPlan) {
    let retry_staging = cleanup.staging.clone();
    let result = inner
        .run_file_op(move || remove_staging_files(&cleanup))
        .await;
    match result {
        Ok(cleanup) => {
            if let Some(retry) = cleanup_retry_for_staging(&retry_staging, cleanup) {
                inner.spawn_cleanup_retry(retry);
            }
        }
        Err(error) => {
            eprintln!("HentaiPaw Downloader: could not remove temporary staging files: {error}");
        }
    }
}

/// 완료·취소된 작업이 남긴 staging을 저장 폴더별로 정리한다.
///
/// `open`은 이 작업을 기다리지 않는다. 저장 폴더마다 `.hentaipaw-staging`의
/// 존재를 한 번만 확인하고, 없으면 그 저장 폴더의 작업은 건너뛴다. 각 파일
/// 작업은 [`Inner::run_file_op`]으로 추적되므로 shutdown이 끝을 기다린다.
async fn cleanup_terminal_staging(inner: Arc<Inner>) {
    let cleanups = match inner
        .run_db_op(|inner| {
            let connection = inner.db.lock();
            storage::terminal_staging_cleanups(&connection, inner.db.path())
        })
        .await
    {
        Ok(cleanups) => cleanups,
        Err(error) => {
            eprintln!(
                "HentaiPaw Downloader: could not read staging left by finished Download Jobs: {error}"
            );
            return;
        }
    };
    for cleanup in cleanups {
        let root = cleanup.download_root;
        let plans = cleanup.plans;
        let result = inner
            .run_file_op(move || {
                if !staging::staging_parent(&root).exists() {
                    return Ok(());
                }
                for plan in plans {
                    let stage = plan.staging.path().to_path_buf();
                    match plan.staging.remove_owned_files(&plan.slide_filenames) {
                        Ok(_) => {}
                        Err(error) => {
                            eprintln!(
                                "HentaiPaw Downloader: could not remove staging left by a finished Download Job at {}: {error}",
                                stage.display()
                            );
                        }
                    }
                }
                staging::remove_staging_parent_if_empty(&root).map(|_| ())
            })
            .await;
        if let Err(error) = result {
            eprintln!(
                "HentaiPaw Downloader: the staging cleanup of finished Download Jobs did not finish: {error}"
            );
        }
    }
}
