/**
 * The one seam between the interface and the downloader engine.
 *
 * These types mirror the JSON locked by
 * `crates/engine/tests/engine/serialization_contract.rs`.
 */

export type JobStatus = 'queued' | 'resolving' | 'downloading' | 'completed' | 'failed'

export type ErrorCode =
  | 'not_found'
  | 'access_denied'
  | 'rate_limited'
  | 'http_error'
  | 'network_error'
  | 'challenge_required'
  | 'clearance_rejected'
  | 'clearance_unavailable'
  | 'connection_reset_exhausted'
  | 'unexpected_content'
  | 'site_layout_changed'
  | 'io_error'
  | 'configuration_error'
  | 'storage_error'
  | 'internal_error'
  | 'download_root_not_absolute'
  | 'download_root_not_a_folder'
  | 'download_root_unavailable'
  | 'download_root_not_writable'

export interface EngineError {
  /** An `ErrorCode`, or a code added by an engine newer than this interface. */
  code: ErrorCode | (string & {})
  /** English diagnostic text. Never parsed, never shown as the primary message. */
  message: string
  status?: number
  path?: string
  retryAfterSeconds?: number
  /** 1-based position in the Slide Sequence. */
  slideIndex?: number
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
  progress: { completed: number; total: number | null }
  metadata: ArticleMetadata | null
  outputFolder: string | null
  error: EngineError | null
}

export interface EngineSnapshot {
  /** Grows with every change; numbers may be skipped. */
  revision: number
  /** Submission order, oldest first, append-only. */
  jobs: DownloadJob[]
}

export type ListingKind =
  | 'artist'
  | 'tag'
  | 'parody'
  | 'group'
  | 'character'
  | 'category'
  | 'search'
  | 'rank'
  | 'home'

/** What the engine found in a submitted text. Finding nothing is no error. */
export interface SubmissionResult {
  snapshot: EngineSnapshot
  added: { jobId: string; articleId: number }[]
  /**
   * One entry per Article at most. An Article that was added and also repeated
   * in the text is in both lists.
   */
  duplicates: { articleId: number; reason: 'repeated_in_submission' | 'already_active' }[]
  /** Recognised, but not supported yet. */
  listings: { kind: ListingKind; url: string }[]
}

export interface Settings {
  /** The folder that new Download Jobs are saved under. */
  downloadRoot: string
}

export interface BackendAdapter {
  /** Rejects only when the backend cannot be reached. */
  listJobs(): Promise<EngineSnapshot>
  /**
   * Adds one job for each Article mentioned anywhere in `input`, skipping those
   * that already have an unfinished job. Rejects with an `EngineError` when the
   * engine fails, and with anything else when the backend cannot be reached.
   */
  submitText(input: string): Promise<SubmissionResult>
  /**
   * Resolves once listening. Snapshots published earlier are lost, so listen
   * before calling `listJobs`.
   */
  onJobsChanged(listener: (snapshot: EngineSnapshot) => void): Promise<() => void>
  /** Like every settings command, rejects in the same two ways as `submitText`. */
  getSettings(): Promise<Settings>
  /** Resolves with what was saved, or rejects and changes nothing. */
  updateSettings(settings: Settings): Promise<Settings>
  /** Lets the user choose a folder. `null` if they cancel. Saves nothing. */
  pickDownloadRoot(): Promise<string | null>
}

export function isEngineError(reason: unknown): reason is EngineError {
  return (
    typeof reason === 'object' &&
    reason !== null &&
    !(reason instanceof Error) &&
    'code' in reason &&
    typeof reason.code === 'string' &&
    'message' in reason &&
    typeof reason.message === 'string'
  )
}
