import type { BackendAdapter, Unsubscribe } from '../backend/BackendAdapter'
import type { DownloadJob, JobsSnapshot } from '../backend/types'

/**
 * Stateful in-memory `BackendAdapter` for Seam 2 tests.
 *
 * `submitArticleUrl` models the backend's input gate and creates a queued
 * Download Job. Tests then drive the job through backend states with
 * `patchJob`, exactly as engine snapshots would arrive over Tauri events.
 */
export class InMemoryBackendAdapter implements BackendAdapter {
  private revision = 0
  private jobs: DownloadJob[] = []
  private readonly listeners = new Set<(snapshot: JobsSnapshot) => void>()
  private nextJobNumber = 0

  async listJobs(): Promise<JobsSnapshot> {
    return this.currentSnapshot()
  }

  async submitArticleUrl(input: string): Promise<JobsSnapshot> {
    const match = /^https?:\/\/[^/\s]+\/articles\/(\d+)\/?$/.exec(input.trim())
    if (!match) {
      throw new Error(
        'Only one Article URL in the form https://hentaipaw.com/articles/123 is supported right now.',
      )
    }
    const articleId = Number(match[1])
    this.nextJobNumber += 1
    const job: DownloadJob = {
      id: `job-${this.nextJobNumber}`,
      articleId,
      sourceUrl: `https://hentaipaw.com/articles/${articleId}`,
      status: 'queued',
      progress: { completed: 0, total: null },
      metadata: null,
      outputFolder: null,
      error: null,
    }
    this.jobs = [...this.jobs, job]
    this.publish()
    return this.currentSnapshot()
  }

  async subscribe(listener: (snapshot: JobsSnapshot) => void): Promise<Unsubscribe> {
    this.listeners.add(listener)
    return () => {
      this.listeners.delete(listener)
    }
  }

  /** Test driver: merge a backend state change into a Download Job and publish a snapshot. */
  patchJob(jobId: string, patch: Partial<DownloadJob>): void {
    this.jobs = this.jobs.map((job) => (job.id === jobId ? { ...job, ...patch } : job))
    this.publish()
  }

  currentJobs(): DownloadJob[] {
    return this.jobs.map((job) => ({ ...job }))
  }

  private currentSnapshot(): JobsSnapshot {
    return { revision: this.revision, jobs: this.jobs.map((job) => ({ ...job })) }
  }

  private publish(): void {
    this.revision += 1
    const snapshot = this.currentSnapshot()
    for (const listener of this.listeners) {
      listener(snapshot)
    }
  }
}
