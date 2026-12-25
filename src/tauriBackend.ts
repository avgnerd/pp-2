import { invoke } from '@tauri-apps/api/core'
import { listen } from '@tauri-apps/api/event'
import type { BackendAdapter, EngineSnapshot } from './backend'

/** The production adapter, and the only module that knows about Tauri. */
export const tauriBackend: BackendAdapter = {
  listJobs: () => invoke<EngineSnapshot>('list_jobs'),
  submitArticleUrl: (input) => invoke<EngineSnapshot>('submit_article_url', { input }),
  onJobsChanged: (listener) =>
    listen<EngineSnapshot>('jobs-changed', (event) => listener(event.payload)),
}
