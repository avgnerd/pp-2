import type { DownloadJob } from './backend'
import { jobTitle, knownProgress } from './job'
import { errorText, text } from './text'

/** The last progress announcement of each running job, by job id. */
export type ProgressLog = ReadonlyMap<string, { at: number; completed: number }>

const KNOWN_TOTAL_INTERVAL = 10_000
const UNKNOWN_TOTAL_INTERVAL = 15_000

/** How long progress stays silent after an answer to something the user did. */
const QUIET_WINDOW = 3_000

/**
 * What a screen reader should hear when the job list changes from `before` to
 * `after` at `now` (milliseconds). Snapshots arrive several times a second, so
 * endings are always reported, progress only now and then, and other status
 * changes never. Progress is dropped right after `userAnnouncementAt`, when the
 * user was last told what came of their own action.
 */
export function announceChanges(
  before: DownloadJob[],
  after: DownloadJob[],
  log: ProgressLog,
  now: number,
  userAnnouncementAt: number,
): { messages: string[]; log: ProgressLog } {
  const previous = new Map(before.map((job) => [job.id, job]))
  const messages: string[] = []
  const nextLog = new Map(log)
  const quiet = now - userAnnouncementAt < QUIET_WINDOW

  for (const job of after) {
    const earlier = previous.get(job.id)
    if (job.status === 'completed' || job.status === 'failed') {
      nextLog.delete(job.id)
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
