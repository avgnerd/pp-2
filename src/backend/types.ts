/**
 * JSON shapes shared by the Tauri backend and the React frontend.
 *
 * These mirror the camelCase serde representation of the Rust engine types.
 */

export type JobStatus = 'queued' | 'resolving' | 'downloading' | 'completed' | 'failed'

export interface JobProgress {
  completed: number
  total: number | null
}

export interface JobError {
  code: string
  message: string
}

export interface TagRef {
  id: number
  name: string
}

export type Language =
  | { kind: 'mapped'; name: string; code: string }
  | { kind: 'unrecognized'; name: string }
  | { kind: 'missing' }

export interface ArticleMetadata {
  articleId: number
  title: string
  artists: TagRef[]
  groups: TagRef[]
  parodies: TagRef[]
  characters: TagRef[]
  tags: TagRef[]
  language: Language
  category: TagRef | null
  coverUrl: string
}

export interface DownloadJob {
  id: string
  articleId: number
  sourceUrl: string
  status: JobStatus
  progress: JobProgress
  metadata: ArticleMetadata | null
  outputFolder: string | null
  error: JobError | null
}

export interface JobsSnapshot {
  revision: number
  jobs: DownloadJob[]
}
