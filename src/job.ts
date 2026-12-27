import type { DownloadJob, JobStatus } from './backend'
import { text } from './text'

/** 차례를 기다리거나 받는 중이다. 멈춰 둔 작업은 들어가지 않는다. */
export function isActive(status: JobStatus): boolean {
  return status === 'queued' || status === 'resolving' || status === 'downloading'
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
