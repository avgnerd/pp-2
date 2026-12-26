import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { BackendAdapter, EngineSnapshot, SubmissionResult } from './backend'

/** The production adapter, and the only module that knows about Tauri. */
export const tauriBackend: BackendAdapter = {
  listJobs: () => invoke<EngineSnapshot>('list_jobs'),
  submitText: (input) => invoke<SubmissionResult>('submit_text', { input }),
  onJobsChanged: (listener) =>
    listen<EngineSnapshot>('jobs-changed', (event) => listener(event.payload)),
}
