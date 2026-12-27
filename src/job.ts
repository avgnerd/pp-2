import type { DownloadJob, EngineSnapshot, JobStatus, QueueHold } from './backend'
import { text } from './text'

/** 차례를 기다리거나 받는 중이다. 멈춰 둔 작업은 들어가지 않는다. */
export function isActive(status: JobStatus): boolean {
  return status === 'queued' || status === 'resolving' || status === 'downloading'
}

/** 사용자에게 보여 줄 보류. 기다리는 작업이 없으면 알릴 것도 없다. */
export function visibleHold({ jobs, hold }: Omit<EngineSnapshot, 'revision'>): QueueHold | null {
  return jobs.some((job) => isActive(job.status)) ? hold : null
}

export function isCancellable({ status }: DownloadJob): boolean {
  return isActive(status) || status === 'paused'
}

/** The Article title, or its number while no usable title is known. */
export function jobTitle(job: DownloadJob): string {
  return job.metadata?.title.trim() || text['row.articleIdFallback'](job.articleId)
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
