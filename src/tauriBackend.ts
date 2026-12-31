import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type {
  BackendAdapter,
  ClearanceStatus,
  EngineSnapshot,
  Language,
  Listing,
  ProgressUpdate,
  Settings,
  SubmissionResult,
} from './backend'

/** The production adapter, and the only module that knows about Tauri. */
export const tauriBackend: BackendAdapter = {
  listJobs: () => invoke<EngineSnapshot>('list_jobs'),
  submitText: (input) => invoke<SubmissionResult>('submit_text', { input }),
  controlJob: (command, jobId) => invoke<EngineSnapshot>(command, { jobId }),
  forceRedownload: (articleIds) => invoke<SubmissionResult>('force_redownload', { articleIds }),
  loadListing: (url, requestId, page) => invoke<Listing>('load_listing', { url, requestId, page }),
  cancelListing: async (requestId) => {
    await invoke('cancel_listing', { requestId })
  },
  resolveLanguage: (articleId, requestId) =>
    invoke<Language>('resolve_language', { articleId, requestId }),
  cancelResolveLanguage: async (requestId) => {
    await invoke('cancel_resolve_language', { requestId })
  },
  addListingSelection: (articles) =>
    invoke<SubmissionResult>('add_listing_selection', { articles }),
  clearCompletedJobs: () => invoke<EngineSnapshot>('clear_completed_jobs'),
  resetCompletedHistory: async () => {
    await invoke('reset_completed_history')
  },
  openJobOutput: async (jobId) => {
    await invoke('open_job_output', { jobId })
  },
  copyText: (text) => navigator.clipboard.writeText(text),
  getStoredCover: (articleId) => invoke<string | null>('get_stored_cover', { articleId }),
  getCover: (articleId) => invoke<string>('get_cover', { articleId }),
  onJobsChanged: (listener) =>
    listen<EngineSnapshot>('jobs-changed', (event) => listener(event.payload)),
  onJobsProgress: (listener) =>
    listen<ProgressUpdate>('jobs-progress', (event) => listener(event.payload)),
  getSettings: () => invoke<Settings>('get_settings'),
  updateSettings: (settings) => invoke<Settings>('update_settings', { settings }),
  previewOutputPath: (settings) => invoke<string>('preview_output_path', { settings }),
  pickDownloadRoot: () => invoke<string | null>('pick_download_root'),
  getClearanceStatus: () => invoke<ClearanceStatus>('get_clearance_status'),
  openClearanceWindow: () => invoke<void>('open_clearance_window'),
  onClearanceChanged: (listener) =>
    listen<ClearanceStatus>('clearance-changed', (event) => listener(event.payload)),
}
