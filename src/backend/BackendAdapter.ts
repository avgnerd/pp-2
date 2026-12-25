import type { JobsSnapshot } from './types'

export type Unsubscribe = () => void

/**
 * The only seam between `<App />` and the backend.
 *
 * Production wires `TauriBackendAdapter`; Seam 2 tests render `<App />` with an
 * in-memory stateful implementation. `<App />` imports nothing from Tauri.
 */
export interface BackendAdapter {
  /** Complete ordered snapshot of all Download Jobs. */
  listJobs(): Promise<JobsSnapshot>
  /**
   * Submit one Article URL. Resolves with the snapshot containing the new
   * Download Job, or rejects with a user-facing error when the input is
   * rejected before a job exists.
   */
  submitArticleUrl(input: string): Promise<JobsSnapshot>
  /**
   * Subscribe to complete snapshots pushed by the backend. Resolves with an
   * unsubscribe function.
   */
  subscribe(listener: (snapshot: JobsSnapshot) => void): Promise<Unsubscribe>
}
