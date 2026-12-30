import type {
  ArticleMetadata,
  DownloadJob,
  EngineSnapshot,
  JobCommand,
  JobStatus,
  QueueHold,
  TagRef,
} from './backend'
import { earliestResume, isWorthShowing } from './rateLimit'
import { text } from './text'

/** 차례를 기다리거나 받는 중이다. 멈춰 둔 작업은 들어가지 않는다. */
export function isActive(status: JobStatus): boolean {
  return status === 'queued' || status === 'resolving' || status === 'downloading'
}

/** 요청들이 기다리는 이유. `rateLimit`의 `resumeAt`은 Unix 밀리초다. */
export type Notice = QueueHold | { kind: 'rateLimit'; resumeAt: number }

/** 작업들이 기다리는 이유. `jobIds`는 요청 제한을 기다리는 작업들이다. */
export type JobNotice = QueueHold | (Extract<Notice, { kind: 'rateLimit' }> & { jobIds: string[] })

/**
 * 작업들이 왜 기다리는지 메인 창에 보여 줄 것. `before`는 지금 보이는 것이고, `now`는
 * Unix 밀리초다. 기다리는 작업이 없으면 알릴 것도 없다. 사용자가 할 일이 있는 보류가
 * 요청 제한보다 먼저다.
 */
export function visibleNotice(
  { jobs, hold, rateLimit }: EngineSnapshot,
  before: JobNotice | null,
  now: number,
): JobNotice | null {
  const active = new Set(jobs.filter(({ status }) => isActive(status)).map(({ id }) => id))
  if (active.size === 0) return null
  if (hold) return hold
  const waits = rateLimit?.jobs.filter(({ jobId }) => active.has(jobId)) ?? []
  const resumeAt = earliestResume(waits)
  if (resumeAt === null) return null
  const shown = before?.kind === 'rateLimit'
  if (!isWorthShowing(resumeAt, shown, now)) return null
  return { kind: 'rateLimit', resumeAt, jobIds: waits.map(({ jobId }) => jobId) }
}

/** 완료·실패·취소 가운데 하나로 끝나지 않았다. */
export function isUnfinished({ status }: DownloadJob): boolean {
  return isActive(status) || status === 'paused'
}

/** 작업의 상태에 맞는 동작 하나. 없으면 `null`이다. */
export function mainCommand(job: DownloadJob): JobCommand | null {
  if (isActive(job.status)) return 'pause_job'
  if (job.status === 'paused') return 'resume_job'
  if (job.status === 'completed') return outputKind(job) ? 'delete_job_files' : null
  if (job.status !== 'failed') return null
  return job.error?.code === 'article_changed' ? 'start_over_job' : 'retry_job'
}

/** 행의 맨 오른쪽에 놓이는 동작. */
export function lastCommand(job: DownloadJob): 'cancel_job' | 'remove_job' {
  return isUnfinished(job) ? 'cancel_job' : 'remove_job'
}

/** 완료된 작업에서 열 수 있는 것. 둘 다 만들었으면 폴더를 연다. */
export function outputKind(job: DownloadJob): 'folder' | 'file' | null {
  if (job.status !== 'completed') return null
  return job.outputFolder ? 'folder' : job.outputArchive ? 'file' : null
}

/** 되돌릴 수 없이 잃거나 파일을 옮기는 명령은 먼저 묻는다. */
export function asksFirst(command: JobCommand, { status, progress }: DownloadJob): boolean {
  switch (command) {
    case 'cancel_job':
      return progress.completed > 0
    case 'remove_job':
      return status === 'failed' && progress.completed > 0
    case 'delete_job_files':
      return true
    default:
      return false
  }
}

/** The Article title, or its number while no usable title is known. */
export function jobTitle(job: DownloadJob): string {
  return job.metadata?.title.trim() || text['row.articleIdFallback'](job.articleId)
}

/** 행에 보이는 작가들. 작가가 없으면 그룹이다. */
export function creditedNames({ artists, groups }: ArticleMetadata): string[] {
  const names = namesOf(artists)
  return names.length > 0 ? names : namesOf(groups)
}

export function namesOf(tags: TagRef[]): string[] {
  return tags.map((tag) => tag.name).filter((name) => name.trim())
}

/**
 * Saved Slides out of the Slide Sequence, or `null` while its length is
 * unknown. The percentage is rounded down: only a full sequence is 100%.
 */
export function knownProgress({
  progress,
}: DownloadJob): { completed: number; total: number; percent: number } | null {
  const { total } = progress
  if (total === null || total <= 0) return null
  const completed = Math.min(Math.max(progress.completed, 0), total)
  return { completed, total, percent: Math.floor((completed / total) * 100) }
}
