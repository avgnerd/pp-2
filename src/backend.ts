/**
 * The one seam between the interface and the downloader engine.
 *
 * These types mirror the JSON locked by
 * `crates/engine/tests/engine/serialization_contract.rs`.
 */

export type JobStatus =
  | 'queued'
  | 'resolving'
  | 'downloading'
  | 'paused'
  | 'completed'
  | 'failed'
  | 'cancelled'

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
  | 'article_changed'
  | 'io_error'
  | 'configuration_error'
  | 'storage_error'
  | 'internal_error'
  | 'download_root_not_absolute'
  | 'download_root_not_a_folder'
  | 'download_root_unavailable'
  | 'download_root_not_writable'
  | 'output_template_unknown_token'
  | 'output_template_invalid_path'
  | 'output_path_too_long'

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
  /** 만든 작품 폴더. 폴더를 만들지 않았으면 `null`. */
  outputFolder: string | null
  /** 만든 `.cbz` 파일. 폴더도 만들었으면 같은 위치에 같은 이름으로 있다. */
  outputArchive: string | null
  error: EngineError | null
}

/** 모든 작업의 새 요청을 멈춘 이유. 풀리면 기다리던 작업이 저절로 이어진다. */
export type QueueHold =
  /** `rejected`이면 인증을 마쳤는데도 사이트가 다시 인증을 요청했다. */
  | { kind: 'clearanceRequired'; rejected: boolean }
  | { kind: 'networkBlocked' }

export interface EngineSnapshot {
  /** Grows with every change; numbers may be skipped. */
  revision: number
  /** Submission order, oldest first, append-only. */
  jobs: DownloadJob[]
  /** 앱 전체에 하나뿐이다. 이어 갈 작업이 없어도 남아 있을 수 있다. */
  hold: QueueHold | null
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

/** 새 Download Job이 만드는 결과물. */
export type OutputMode = 'folder' | 'cbz' | 'folderAndCbz'

export interface Settings {
  /** The folder that new Download Jobs are saved under. */
  downloadRoot: string
  /** 새 Download Job의 폴더나 파일 이름을 짓는 규칙. `/`로 하위 폴더를 나눈다. */
  outputTemplate: string
  outputMode: OutputMode
  /** 새 Download Job이 **Metadata Sidecar**를 저장하는지. */
  metadataSidecars: boolean
}

/** 엔진의 기본 이름 규칙. */
export const defaultOutputTemplate = '[{artist}] {title} ({id})'

export type ClearanceState =
  | 'idle'
  | 'required'
  | 'verifying'
  | 'checking'
  | 'ready'
  | 'failed'

/** **Clearance Session**이 지금 어디까지 왔는지. */
export interface ClearanceStatus {
  /** 커질 때만 반영한다. */
  revision: number
  state: ClearanceState
  /** `state`가 `'failed'`일 때만 있다. */
  error?: EngineError
}

/** Download Job 하나를 제어하는 명령. */
export type JobCommand =
  | 'pause_job'
  | 'resume_job'
  | 'cancel_job'
  | 'retry_job'
  | 'start_over_job'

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
   * 최신 스냅샷으로 이행한다. 그사이 상태가 바뀌어 통하지 않는 명령은 아무것도
   * 바꾸지 않는다. 거부되는 두 가지 경우는 `submitText`와 같고, 거부되면 작업은
   * 원래 상태로 남는다.
   */
  controlJob(command: JobCommand, jobId: string): Promise<EngineSnapshot>
  /**
   * Resolves once listening. Snapshots published earlier are lost, so listen
   * before calling `listJobs`.
   */
  onJobsChanged(listener: (snapshot: EngineSnapshot) => void): Promise<() => void>
  /** Like every settings command, rejects in the same two ways as `submitText`. */
  getSettings(): Promise<Settings>
  /** Resolves with what was saved, or rejects and changes nothing. */
  updateSettings(settings: Settings): Promise<Settings>
  /**
   * `settings`로 저장하면 예시 작품이 들어갈 폴더의 절대 경로. `cbz`이면 `.cbz`
   * 파일의 경로다. 아무것도 저장하지 않고, 저장할 수 없는 값은 `updateSettings`와 같은 오류로 거부한다.
   */
  previewOutputPath(settings: Settings): Promise<string>
  /** Lets the user choose a folder. `null` if they cancel. Saves nothing. */
  pickDownloadRoot(): Promise<string | null>
  getClearanceStatus(): Promise<ClearanceStatus>
  /**
   * 인증 창을 열거나, 이미 열려 있으면 앞으로 가져온다. 인증이 끝날 때까지
   * 기다리지 않는다. 거부되는 두 가지 경우는 `submitText`와 같다.
   */
  openClearanceWindow(): Promise<void>
  /**
   * 듣기 시작하면 이행한다. 그 전에 보낸 상태는 받을 수 없으므로
   * `getClearanceStatus`보다 먼저 부른다.
   */
  onClearanceChanged(listener: (status: ClearanceStatus) => void): Promise<() => void>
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
