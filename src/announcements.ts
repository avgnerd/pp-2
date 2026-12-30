import type { DownloadJob, JobCommand } from './backend'
import { isActive, jobTitle, type JobNotice, knownProgress } from './job'
import { remainingText } from './rateLimit'
import { errorText, text } from './text'

/** The last progress announcement of each running job, by job id. */
export type ProgressLog = ReadonlyMap<string, { at: number; completed: number }>

const KNOWN_TOTAL_INTERVAL = 10_000
const UNKNOWN_TOTAL_INTERVAL = 15_000

/**
 * What a screen reader should hear when the job list changes from `before` to
 * `after` at `now` (milliseconds). Snapshots arrive several times a second, so
 * endings are always reported, progress only now and then, and other status
 * changes never. While `quiet`, progress is dropped altogether.
 */
export function announceChanges(
  before: DownloadJob[],
  after: DownloadJob[],
  log: ProgressLog,
  now: number,
  quiet: boolean,
): { messages: string[]; log: ProgressLog } {
  const previous = new Map(before.map((job) => [job.id, job]))
  const messages: string[] = []
  const nextLog = new Map(log)

  for (const job of after) {
    const earlier = previous.get(job.id)
    // 다시 받기 시작하면 간격을 새로 센다.
    if (job.status !== 'downloading') nextLog.delete(job.id)
    if (job.status === 'completed' || job.status === 'failed') {
      if (earlier?.status !== job.status) messages.push(ending(job))
    } else if (job.status === 'downloading' && !quiet) {
      const message = progress(job, earlier, log.get(job.id), now)
      if (message) {
        messages.push(message)
        nextLog.set(job.id, { at: now, completed: job.progress.completed })
      }
    }
  }
  return { messages, log: nextLog }
}

/**
 * 배너에 보이던 `before`가 `after`로 바뀌어 작업이 `jobs`일 때 읽을 글. `now`는 Unix
 * 밀리초다.
 */
export function noticeNews(
  before: JobNotice | null,
  after: JobNotice | null,
  jobs: DownloadJob[],
  now: number,
): string | null {
  switch (after?.kind) {
    case 'networkBlocked':
      return before?.kind === 'networkBlocked' ? null : text['sr.holdNetworkBlocked']
    case 'clearanceRequired': {
      const known = before?.kind === 'clearanceRequired' ? before : null
      if (after.rejected) return known?.rejected ? null : text['sr.holdClearanceRejected']
      return known ? null : text['sr.holdClearance']
    }
    case 'rateLimit': {
      // 줄거나 늘어난 시간은 다시 읽지 않는다. 미룬 사이에 다 지났으면 곧 풀린 것을 알린다.
      const remaining = before?.kind === 'rateLimit' ? null : remainingText(after.resumeAt, now)
      return remaining && text['sr.holdRateLimit'](remaining)
    }
  }
  // 이어 갈 작업이 없어 배너만 사라졌으면 알리지 않는다.
  if (!before || !jobs.some((job) => isActive(job.status))) return null
  return text[clearedNews[before.kind]]
}

/**
 * 배너가 사라져 작업이 `jobs`가 되었을 때, `before`가 풀린 것이 아니라 요청 제한을
 * 기다리던 작업이 모두 멈춘 것인지.
 */
export function stoppedWaiting(before: JobNotice | null, jobs: DownloadJob[]): boolean {
  if (before?.kind !== 'rateLimit') return false
  return !jobs.some(({ id, status }) => before.jobIds.includes(id) && isActive(status))
}

const clearedNews = {
  clearanceRequired: 'sr.holdClearanceCleared',
  networkBlocked: 'sr.holdNetworkCleared',
  rateLimit: 'sr.holdRateLimitCleared',
} as const

const outcomes: Record<
  JobCommand,
  {
    /** `job`은 목록에서 없어졌으면 `undefined`다. */
    reached(job: DownloadJob | undefined): boolean
    say(title: string): string
  }
> = {
  pause_job: { reached: (job) => job?.status === 'paused', say: text['sr.jobPaused'] },
  resume_job: { reached: runs, say: text['sr.jobResumed'] },
  cancel_job: { reached: (job) => job?.status === 'cancelled', say: text['sr.jobCancelled'] },
  retry_job: { reached: runs, say: text['sr.jobRetried'] },
  start_over_job: { reached: runs, say: text['sr.jobStartedOver'] },
  remove_job: { reached: (job) => job === undefined, say: text['sr.jobRemoved'] },
  delete_job_files: {
    reached: (job) => job?.outputFolder === null && job.outputArchive === null,
    say: text['sr.filesDeleted'],
  },
}

function runs(job: DownloadJob | undefined): boolean {
  return job !== undefined && isActive(job.status)
}

/**
 * `job`에 보낸 명령에 답이 와 `after` 목록이 되었을 때 읽을 글. 그사이 작업이
 * 완료되거나 실패했으면 그 소식으로 충분하므로 `null`이다. 다만 `failedUnseen`이면
 * 다시 시작한 것을 보지 못해 새 실패도 알리지 못했으므로, 그 실패를 읽는다.
 */
export function commandOutcome(
  command: JobCommand,
  job: DownloadJob,
  after: DownloadJob[],
  failedUnseen: boolean,
): string | null {
  const { reached, say } = outcomes[command]
  const current = after.find(({ id }) => id === job.id)
  if (reached(current)) return say(jobTitle(job))
  return current?.status === 'failed' && failedUnseen ? ending(current) : null
}

function ending(job: DownloadJob): string {
  const title = jobTitle(job)
  if (job.status === 'failed') {
    return text['sr.failed'](title, errorText(job.error, text['error.job.unknown']))
  }
  const count = job.progress.completed
  return count > 0 ? text['sr.completedCount'](title, count) : text['sr.completedNoCount'](title)
}

function progress(
  job: DownloadJob,
  earlier: DownloadJob | undefined,
  last: { at: number; completed: number } | undefined,
  now: number,
): string | null {
  const elapsed = last ? now - last.at : Infinity
  const known = knownProgress(job)

  if (known) {
    const crossed = quarter(known.percent) > quarter((earlier && knownProgress(earlier)?.percent) ?? 0)
    if (!crossed || elapsed < KNOWN_TOTAL_INTERVAL) return null
    return text['sr.progressKnown'](jobTitle(job), known.completed, known.total, known.percent)
  }

  const saved = job.progress.completed
  const reported = last?.completed ?? earlier?.progress.completed ?? 0
  if (saved <= reported || elapsed < UNKNOWN_TOTAL_INTERVAL) return null
  return text['sr.progressUnknown'](jobTitle(job), saved)
}

/** 0 to 3: how many of the 25%, 50% and 75% marks have been reached. */
function quarter(percent: number): number {
  return Math.min(Math.floor(percent / 25), 3)
}
