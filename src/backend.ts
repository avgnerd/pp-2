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
  | 'max_concurrent_jobs_out_of_range'
  | 'max_concurrent_slides_per_job_out_of_range'
  | 'max_concurrent_requests_out_of_range'
  | 'listing_batch_pages_out_of_range'
  | 'proxy_address_invalid'
  | 'proxy_port_invalid'
  | 'proxy_credentials_unsupported'
  /** 교체하지 못해 이전 결과물을 원래 자리로 되돌렸다. */
  | 'replacement_failed'
  /** 이전 결과물을 되돌리지도 못했다. `path`가 그 백업의 위치다. */
  | 'replacement_backup_remaining'
  | 'trash_unavailable'
  | 'shared_output_path'
  | 'output_path_is_link'
  | 'output_in_use_by_replacement'
  /** 작업에 기록된 결과물이 그 자리에 없거나, 저장 위치에 닿을 수 없다. */
  | 'output_missing'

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

export interface JobProgress {
  completed: number
  total: number | null
  /** 최근 몇 초의 평균 속도. 재지 않았거나 받는 중이 아니면 `null`. */
  bytesPerSecond: number | null
}

export interface DownloadJob {
  id: string
  articleId: number
  sourceUrl: string
  /** 이미 받은 **Article**을 다시 받아 이전 결과물을 교체한다. */
  isReplacement: boolean
  status: JobStatus
  progress: JobProgress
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

/**
 * 서버의 요청 제한이 풀리기를 기다리는 요청들. `resumeAt`은 다시 시작할 때이며
 * RFC 3339 형식이다. 줄어드는 시간은 알려 오지 않으므로 화면이 계산한다.
 */
export interface RateLimitState {
  /** 방금 멈춘 작업이 잠시 남아 있을 수 있다. */
  jobs: { jobId: string; resumeAt: string }[]
  /** `requestId`는 `loadListing`에 준 것이다. */
  listings: { requestId: string; resumeAt: string }[]
  /** `requestId`는 `resolveLanguage`에 준 것이다. */
  resolves: { requestId: string; resumeAt: string }[]
}

export interface EngineSnapshot {
  /** Grows with every change; numbers may be skipped. */
  revision: number
  /** 제출한 순서이며 오래된 것이 먼저다. 새 작업은 끝에 붙는다. */
  jobs: DownloadJob[]
  /** 앱 전체에 하나뿐이다. 이어 갈 작업이 없어도 남아 있을 수 있다. */
  hold: QueueHold | null
  /** 표지만 기다리면 `null`이다. */
  rateLimit: RateLimitState | null
}

/** 진행률만 바뀌었을 때의 갱신. */
export interface ProgressUpdate {
  /** 바로 앞에 보낸 갱신의 `revision`. 화면의 것보다 크면 그 사이를 놓쳤다. */
  baseRevision: number
  revision: number
  /** 바뀐 작업만 있고, 값은 그 `revision`의 현재 값이다. */
  jobs: { id: string; progress: JobProgress }[]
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

/** **Completed History**에 남은 **Article** 하나. 파일이 아직 그 자리에 있는지는 모른다. */
export interface DownloadedArticle {
  articleId: number
  title: string
  /** RFC 3339 형식. */
  completedAt: string
  outputFolder: string | null
  outputArchive: string | null
}

/** What the engine found in a submitted text. Finding nothing is no error. */
export interface SubmissionResult {
  snapshot: EngineSnapshot
  added: { jobId: string; articleId: number }[]
  /**
   * One entry per Article at most. An Article that was added and also repeated
   * in the text is in both lists.
   */
  duplicates: { articleId: number; reason: 'repeated_in_submission' | 'already_active' }[]
  /** 이미 받은 적이 있어 작업을 만들지 않았다. `forceRedownload`로만 다시 받는다. */
  alreadyDownloaded: DownloadedArticle[]
  /** 알아본 **Listing**. 작업은 만들지 않았고, `loadListing`으로 읽어 고르게 한다. */
  listings: { kind: ListingKind; url: string }[]
}

/** **Listing**에 나온 **Article** 하나. */
export interface ListingCandidate {
  articleId: number
  title: string
  language: Language
  /** **Completed History**에 있다. */
  completed: boolean
  /** 끝나지 않은 작업이 있다. */
  active: boolean
}

export interface Listing {
  kind: ListingKind
  url: string
  /** 사이트에 나온 순서이며 작품마다 하나다. 결과가 없으면 비어 있다. */
  candidates: ListingCandidate[]
  /** 이 쪽의 번호. 주소에 없으면 1이고, 주소의 번호를 읽을 수 없었으면 `null`이다. */
  page: number | null
  /** 다음 쪽이 있다. */
  hasNext: boolean
  /** `completed`와 `active`를 정한 때의 상태. */
  snapshot: EngineSnapshot
}

/** 새 Download Job이 만드는 결과물. */
export type OutputMode = 'folder' | 'cbz' | 'folderAndCbz'

/** 사이트에 연결하는 방식. `system`은 Windows에 수동으로 설정한 프록시를 따른다. */
export type ProxyMode = 'system' | 'direct' | 'http' | 'socks5'

export interface ProxySettings {
  mode: ProxyMode
  /** `호스트:포트`. `system`과 `direct`에서는 빈 문자열이다. */
  address: string
}

export interface Settings {
  /** The folder that new Download Jobs are saved under. */
  downloadRoot: string
  /** 새 Download Job의 폴더나 파일 이름을 짓는 규칙. `/`로 하위 폴더를 나눈다. */
  outputTemplate: string
  outputMode: OutputMode
  /** 새 Download Job이 **Metadata Sidecar**를 저장하는지. */
  metadataSidecars: boolean
  /** 동시에 받는 Download Job 수. 1~5. */
  maxConcurrentJobs: number
  /** 작업마다 동시에 받는 **Slide** 수. 1~10. */
  maxConcurrentSlidesPerJob: number
  /** 앱 전체의 동시 요청 수. 8~12. */
  maxConcurrentRequests: number
  /** **Listing**에서 한 번에 불러오는 최대 쪽 수. 1~50. */
  listingBatchPages: number
  proxy: ProxySettings
}

/** 이미 추가한 작업에도 바로 적용되는 설정. */
export type ConcurrencyLimit =
  | 'maxConcurrentJobs'
  | 'maxConcurrentSlidesPerJob'
  | 'maxConcurrentRequests'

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
  /** 끝난 작업을 목록에서 없앤다. 결과물과 **Completed History**는 그대로다. */
  | 'remove_job'
  /** 완료된 작업의 결과물을 휴지통으로 보낸다. 작업은 저장 위치 없이 남는다. */
  | 'delete_job_files'

export interface BackendAdapter {
  /** Rejects only when the backend cannot be reached. */
  listJobs(): Promise<EngineSnapshot>
  /**
   * `input` 어디에든 나온 **Article**마다 작업을 하나씩 추가한다. 끝나지 않은 작업이
   * 있거나 **Completed History**에 있는 것은 건너뛴다. 엔진이 실패하면 `EngineError`로,
   * 백엔드에 닿을 수 없으면 그 밖의 값으로 거부된다.
   */
  submitText(input: string): Promise<SubmissionResult>
  /**
   * 이미 받은 **Article**을 지금 설정으로 다시 받는 작업을 추가한다. 그사이 진행
   * 중이 된 것은 `duplicates`에 들어간다. `submitText`와 같이 거부된다.
   */
  forceRedownload(articleIds: number[]): Promise<SubmissionResult>
  /**
   * **Listing**의 한 쪽을 읽는다. `page`를 주면 `url`에서 쪽 번호만 바꿔 읽고, 빼면 `url`
   * 그대로 읽는다. 여러 쪽을 이어 읽는 것은 부르는 쪽이 한다. 대기열이 보류되면 풀릴 때까지 답하지 않고, 풀리면
   * 이어서 읽는다. `submitText`와 같이 거부되고, `cancelListing`을 부르면 거부되며 끝난다.
   */
  loadListing(url: string, requestId: string, page?: number): Promise<Listing>
  /** `loadListing`에 준 `requestId`의 요청을 그만둔다. 이미 끝났으면 아무 일도 없다. */
  cancelListing(requestId: string): Promise<void>
  /**
   * 작품 하나의 문서에서 언어를 알아본다. `missing`은 문서에도 언어가 없다는 뜻이다. 엔진은
   * 앱 전체에서 두 개씩만 요청한다. 보류되면 `loadListing`처럼 기다리고,
   * `cancelResolveLanguage`를 부르면 거부되며 끝난다.
   */
  resolveLanguage(articleId: number, requestId: string): Promise<Language>
  /** `resolveLanguage`에 준 `requestId`의 요청을 그만둔다. 이미 끝났으면 아무 일도 없다. */
  cancelResolveLanguage(requestId: string): Promise<void>
  /**
   * 고른 작품마다 작업을 하나씩, 준 순서대로 추가한다. 그사이 작업이 생긴 것은
   * `duplicates`에, `redownload`가 아닌데 이미 받은 것은 `alreadyDownloaded`에 들어간다.
   * `submitText`와 같이 거부되고, 거부되면 하나도 추가하지 않는다.
   */
  addListingSelection(
    articles: { articleId: number; redownload: boolean }[],
  ): Promise<SubmissionResult>
  /**
   * 최신 스냅샷으로 이행한다. 그사이 상태가 바뀌어 통하지 않는 명령은 아무것도
   * 바꾸지 않는다. 거부되는 두 가지 경우는 `submitText`와 같고, 거부되면 작업은
   * 원래 상태로 남는다.
   */
  controlJob(command: JobCommand, jobId: string): Promise<EngineSnapshot>
  /**
   * 완료된 작업을 모두 목록에서 없앤다. `controlJob`과 같이 거부되지만, 남은 임시
   * 파일이나 백업 때문이면 나머지 작업은 이미 없애고 `onJobsChanged`로 알린 뒤다.
   */
  clearCompletedJobs(): Promise<EngineSnapshot>
  /** **Completed History**를 모두 지운다. `submitText`와 같이 거부된다. */
  resetCompletedHistory(): Promise<void>
  /**
   * 작업에 기록된 폴더를, 폴더가 없으면 `.cbz` 파일을 연다. 엔진에서는
   * `output_missing`이나 `io_error`로 거부된다. `path`는 연 경로이며, 작업이 이미
   * 없어졌거나 기록된 경로가 없어 `output_missing`으로 거부될 때는 없다. 백엔드에 닿을
   * 수 없으면 그 밖의 값으로 거부된다.
   */
  openJobOutput(jobId: string): Promise<void>
  /** 클립보드에 넣는다. 거부되는 값은 `EngineError`가 아니다. */
  copyText(text: string): Promise<void>
  /**
   * 저장된 표지가 있으면 `getCover`와 같은 것을, 없으면 `null`을 준다. 네트워크를 쓰지
   * 않고 바로 답한다.
   */
  getStoredCover(articleId: number): Promise<string | null>
  /**
   * 작품의 표지. `<img src>`에 그대로 쓰는 `data:` URL이다. 엔진이 저장해 두었으면
   * 네트워크 없이 준다. 작품 정보를 아직 모르거나, 받지 못했거나, 받지 못한 지 1분이
   * 지나지 않았으면 거부된다.
   *
   * 그 서버의 요청 제한이 풀리기를 기다려야 하면 요청을 보내지 않고 바로 `rate_limited`로
   * 거부된다. 이때 `retryAfterSeconds`는 남은 시간(1 이상)이고 `status`는 없다. 요청을
   * 보내서 받은 `429`에는 `status`가 있으며, 받지 못한 것이다.
   */
  getCover(articleId: number): Promise<string>
  /**
   * Resolves once listening. Snapshots published earlier are lost, so listen
   * before calling `listJobs`.
   */
  onJobsChanged(listener: (snapshot: EngineSnapshot) => void): Promise<() => void>
  /** `onJobsChanged`와 같다. 진행률 말고 다른 것이 바뀌면 이쪽으로는 오지 않는다. */
  onJobsProgress(listener: (update: ProgressUpdate) => void): Promise<() => void>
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
