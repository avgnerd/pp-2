import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { BackendAdapter, EngineSnapshot, Settings, SubmissionResult } from './backend'

/** The production adapter, and the only module that knows about Tauri. */
export const tauriBackend: BackendAdapter = {
  listJobs: () => invoke<EngineSnapshot>('list_jobs'),
  submitText: (input) => invoke<SubmissionResult>('submit_text', { input }),
  onJobsChanged: (listener) =>
    listen<EngineSnapshot>('jobs-changed', (event) => listener(event.payload)),
  getSettings: () => invoke<Settings>('get_settings'),
  updateSettings: (settings) => invoke<Settings>('update_settings', { settings }),
  pickDownloadRoot: () => invoke<string | null>('pick_download_root'),
}
