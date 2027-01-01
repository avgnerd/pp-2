import {
  type ArticleMetadata,
  type BackendAdapter,
  type ClearanceState,
  type ClearanceStatus,
  type DownloadedArticle,
  type DownloadJob,
  type EngineError,
  type EngineSnapshot,
  type JobCommand,
  type JobProgress,
  type JobStatus,
  type Language,
  type Listing,
  type ListingCandidate,
  type OutputMode,
  type ProgressUpdate,
  type QueueHold,
  type RateLimitState,
  type Settings,
  type SubmissionResult,
  defaultOutputTemplate,
} from '../backend'

type FoundListing = SubmissionResult['listings'][number]
type Command =
  | 'listJobs'
  | 'submitText'
  | 'forceRedownload'
  | 'loadListing'
  | 'addListingSelection'
  | 'clearCompletedJobs'
  | 'resetCompletedHistory'
  | 'controlJob'
  | 'openJobOutput'
  | 'copyText'
  | 'getStoredCover'
  | 'getCover'
  | 'getSettings'
  | 'updateSettings'
  | 'previewOutputPath'
  | 'pickDownloadRoot'
  | 'getClearanceStatus'
  | 'openClearanceWindow'
  | 'onClearanceChanged'

interface RateLimitWaits {
  jobs: RateLimitState['jobs']
  listings: string | null
  resolves: string | null
}

type HeldRequests = Map<string, { resume(): void; refuse(reason: EngineError): void }>

/** 작업에서 정할 값들. 속도를 빼면 재지 않은 것이다. */
export type JobFields = Partial<Omit<DownloadJob, 'progress'>> & {
  progress?: Omit<JobProgress, 'bytesPerSecond'> & Partial<JobProgress>
}

/**
 * A stateful stand-in for the engine and its Tauri shell, shared by the tests
 * and the development preview. It keeps the real contract: jobs are appended
 * oldest first, every change raises the revision once and publishes a complete
 * snapshot, or only the progress if nothing else has changed, a waiting job
 * starts as soon as fewer than two are running, and what is published while
 * nobody listens is lost.
 */
export class MemoryBackend implements BackendAdapter {
  /** The one site this engine downloads from. */
  readonly #origin: string
  /** What this engine recognises as Listings. */
  readonly #listings: FoundListing[]
  /** Inputs that reached the engine, including refused ones. */
  readonly submissions: string[] = []
  /** 다시 받으라고 한 **Article**들. 거부된 호출도 센다. */
  readonly forced: number[][] = []
  /** 이미 받은 **Article**. 작업이 완료되면 저절로 쌓이고, 직접 넣을 수도 있다. */
  readonly history = new Map<number, DownloadedArticle>()
  /** **Listing**의 URL마다 거기에 나오는 작품들. 없으면 결과가 없는 목록이다. */
  readonly pages = new Map<string, Omit<ListingCandidate, 'completed' | 'active'>[]>()
  /** **Listing**의 URL마다 2쪽부터 차례로 나오는 작품들. 마지막 것이 아니면 다음 쪽이 있다. */
  readonly laterPages = new Map<string, Omit<ListingCandidate, 'completed' | 'active'>[][]>()
  /** 읽으라고 한 **Listing**들. 거부된 호출도 센다. */
  readonly listingRequests: { url: string; requestId: string; page?: number }[] = []
  /** 그만두라고 한 요청들의 `requestId`. */
  readonly cancelledListings: string[] = []
  /** 문서에서 읽을 언어나 읽지 못하는 이유. 없는 작품은 `answerLanguage`를 부를 때까지 기다린다. */
  readonly languages = new Map<number, Language | EngineError>()
  /** 언어를 알아보라고 한 작품들. 거부된 호출도 센다. */
  readonly languageRequests: { articleId: number; requestId: string }[] = []
  /** 그만두라고 한 언어 알아보기의 `requestId`. */
  readonly cancelledLanguages: string[] = []
  /** 추가하라고 한 선택들. 거부된 호출도 센다. */
  readonly selections: Parameters<BackendAdapter['addListingSelection']>[0][] = []
  /** What is saved. Assign it to start from other settings. */
  settings: Settings = {
    downloadRoot: 'C:\\Downloads\\HentaiPaw',
    outputTemplate: defaultOutputTemplate,
    outputMode: 'folder',
    metadataSidecars: true,
    maxConcurrentJobs: 2,
    maxConcurrentSlidesPerJob: 4,
    maxConcurrentRequests: 8,
    listingBatchPages: 10,
    proxy: { mode: 'system', address: '' },
  }
  /** What the user chooses in the folder picker, or `null` to cancel it. */
  folderToPick: string | null = null
  /** 결과물을 연 작업들. 거부된 호출은 세지 않는다. */
  readonly opened: string[] = []
  /** 클립보드에 든 글. */
  clipboard = ''
  /** 저장된 표지가 있는지 물어본 **Article**들. 거부된 호출도 센다. */
  readonly storedCoverRequests: number[] = []
  /** 표지가 저장된 **Article**. 표지를 받으면 저절로 쌓이고, 직접 넣을 수도 있다. */
  readonly storedCovers = new Set<number>()
  /** 표지를 요청한 **Article**들. 거부된 호출도 센다. */
  readonly coverRequests: number[] = []
  /** 표지 그림을 만든다. 던지면 그 표지는 받지 못한 것이다. */
  drawCover: (articleId: number) => string = exampleCover
  /** 전체 상태를 물어본 횟수. 거부된 호출도 센다. */
  listRequests = 0
  /** 인증 창을 열거나 앞으로 가져온 횟수. 거부된 호출은 세지 않는다. */
  clearanceWindowRequests = 0

  #revision = 0
  #jobs: DownloadJob[] = []
  #jobCount = 0
  /** 작업을 추가할 때의 저장 형식. 나중에 설정을 바꿔도 그대로다. */
  #outputModes = new Map<string, OutputMode>()
  #queueHold: QueueHold | null = null
  /** 작업들과, 모든 **Listing** 요청과 언어 알아보기가 요청 제한을 기다리는 때. */
  #rateLimit: RateLimitWaits = { jobs: [], listings: null, resolves: null }
  /** 보류나 요청 제한이 풀리기를 기다리는 **Listing** 요청들. */
  #heldListings: HeldRequests = new Map()
  /** 보류나 요청 제한이 풀리기를 기다리는 언어 알아보기들. */
  #heldLanguages: HeldRequests = new Map()
  /** `answerLanguage`를 기다리는 작품들. */
  #awaitedLanguages = new Map<number, (answer: Language | EngineError) => void>()
  #listeners = new Set<(snapshot: EngineSnapshot) => void>()
  #failures = new Map<Command, unknown[]>()
  #holds = new Map<Command, Promise<void>>()
  #progressListeners = new Set<(update: ProgressUpdate) => void>()
  #heldEvents: (() => void)[] | null = null
  #clearance: ClearanceStatus = { revision: 0, state: 'idle' }
  #clearanceListeners = new Set<(status: ClearanceStatus) => void>()

  constructor({
    origin = 'https://hentaipaw.com',
    listings = [],
  }: { origin?: string; listings?: FoundListing[] } = {}) {
    this.#listings = listings
    this.#origin = new URL(origin).origin
  }

  snapshot(): EngineSnapshot {
    return structuredClone({
      revision: this.#revision,
      jobs: this.#jobs,
      hold: this.#queueHold,
      rateLimit: this.#rateLimitState(),
    })
  }

  #rateLimitState(): RateLimitState | null {
    const { jobs } = this.#rateLimit
    const waits = (held: HeldRequests, resumeAt: string | null) =>
      resumeAt === null ? [] : [...held.keys()].map((requestId) => ({ requestId, resumeAt }))
    const listings = waits(this.#heldListings, this.#rateLimit.listings)
    const resolves = waits(this.#heldLanguages, this.#rateLimit.resolves)
    return jobs.length + listings.length + resolves.length > 0 ? { jobs, listings, resolves } : null
  }

  async listJobs(): Promise<EngineSnapshot> {
    this.listRequests += 1
    return this.#answer('listJobs', () => this.snapshot())
  }

  async submitText(input: string): Promise<SubmissionResult> {
    this.submissions.push(input)
    return this.#answer('submitText', () => {
      const { articleIds, listings } = this.#extract(input)
      const active = new Set(this.#jobs.filter(isUnfinished).map((job) => job.articleId))
      const mentions = new Map<number, number>()
      for (const id of articleIds) mentions.set(id, (mentions.get(id) ?? 0) + 1)
      const jobs: DownloadJob[] = []
      const duplicates: SubmissionResult['duplicates'] = []
      const alreadyDownloaded: DownloadedArticle[] = []

      for (const [articleId, count] of mentions) {
        if (active.has(articleId)) {
          duplicates.push({ articleId, reason: 'already_active' })
          continue
        }
        const downloaded = this.history.get(articleId)
        if (downloaded) alreadyDownloaded.push({ ...downloaded })
        else jobs.push(this.#newJob({ articleId }))
        if (count > 1) duplicates.push({ articleId, reason: 'repeated_in_submission' })
      }
      return { ...this.#add(jobs), duplicates, alreadyDownloaded, listings }
    })
  }

  async forceRedownload(articleIds: number[]): Promise<SubmissionResult> {
    this.forced.push(articleIds)
    return this.#answer('forceRedownload', () => {
      const active = new Set(this.#jobs.filter(isUnfinished).map((job) => job.articleId))
      const jobs = articleIds
        .filter((articleId) => !active.has(articleId))
        .map((articleId) => this.#newJob({ articleId, isReplacement: true }))
      const duplicates = articleIds
        .filter((articleId) => active.has(articleId))
        .map((articleId) => ({ articleId, reason: 'already_active' as const }))
      return { ...this.#add(jobs), duplicates, alreadyDownloaded: [], listings: [] }
    })
  }

  /** 보류나 요청 제한을 기다리는 동안에만 취소된다. `hold`로 붙잡은 답은 취소해도 늦게 도착한다. */
  async loadListing(url: string, requestId: string, page?: number): Promise<Listing> {
    this.listingRequests.push({ url, requestId, page })
    if (this.#queueHold || this.#rateLimit.listings) {
      await new Promise<void>((resume, refuse) => {
        this.#heldListings.set(requestId, { resume, refuse })
        if (this.#rateLimit.listings) this.#publish()
      })
    }
    return this.#answer('loadListing', () => {
      const active = new Set(this.#jobs.filter(isUnfinished).map((job) => job.articleId))
      const later = this.laterPages.get(url) ?? []
      const read = page ?? pageOf(url)
      // `laterPages`가 없는 주소는 쪽 번호가 있어도 `pages`가 그 쪽이다.
      const isLater = read !== null && read > 1 && (page !== undefined || later.length > 0)
      const articles = isLater ? later[read - 2] : this.pages.get(url)
      const candidates = (articles ?? []).map((article) => ({
        ...article,
        completed: this.history.has(article.articleId),
        active: active.has(article.articleId),
      }))
      const { kind } = this.#listings.find((listing) => listing.url === url)!
      const hasNext = candidates.length > 0 && read !== null && later.length >= read
      return { kind, url, candidates, page: read, hasNext, snapshot: this.snapshot() }
    })
  }

  async cancelListing(requestId: string): Promise<void> {
    this.cancelledListings.push(requestId)
    this.#heldListings
      .get(requestId)
      ?.refuse({ code: 'internal_error', message: 'the request was cancelled' })
    if (this.#heldListings.delete(requestId) && this.#rateLimit.listings) this.#publish()
  }

  /** 기다리는 동안에만 취소된다. 이미 보낸 요청의 답은 취소해도 늦게 도착한다. */
  async resolveLanguage(articleId: number, requestId: string): Promise<Language> {
    this.languageRequests.push({ articleId, requestId })
    if (this.#queueHold || this.#rateLimit.resolves) {
      await new Promise<void>((resume, refuse) => {
        this.#heldLanguages.set(requestId, { resume, refuse })
        if (this.#rateLimit.resolves) this.#publish()
      })
    }
    const answer =
      this.languages.get(articleId) ??
      (await new Promise<Language | EngineError>((resolve) => {
        this.#awaitedLanguages.set(articleId, resolve)
      }))
    if ('kind' in answer) return { ...answer }
    throw answer
  }

  async cancelResolveLanguage(requestId: string): Promise<void> {
    this.cancelledLanguages.push(requestId)
    this.#heldLanguages
      .get(requestId)
      ?.refuse({ code: 'internal_error', message: 'the request was cancelled' })
    if (this.#heldLanguages.delete(requestId) && this.#rateLimit.resolves) this.#publish()
  }

  /** 이 작품의 문서를 이제 다 읽었다. */
  answerLanguage(articleId: number, answer: Language | EngineError): void {
    const resolve = this.#awaitedLanguages.get(articleId)
    if (!resolve) throw new Error(`작품 ${articleId}의 언어를 알아보고 있지 않다`)
    this.#awaitedLanguages.delete(articleId)
    resolve(answer)
  }

  async addListingSelection(
    articles: { articleId: number; redownload: boolean }[],
  ): Promise<SubmissionResult> {
    this.selections.push(articles)
    return this.#answer('addListingSelection', () => {
      const active = new Set(this.#jobs.filter(isUnfinished).map((job) => job.articleId))
      const jobs: DownloadJob[] = []
      const duplicates: SubmissionResult['duplicates'] = []
      const alreadyDownloaded: DownloadedArticle[] = []
      for (const { articleId, redownload } of articles) {
        const downloaded = this.history.get(articleId)
        if (active.has(articleId)) duplicates.push({ articleId, reason: 'already_active' })
        else if (downloaded && !redownload) alreadyDownloaded.push({ ...downloaded })
        else jobs.push(this.#newJob({ articleId, isReplacement: redownload }))
      }
      return { ...this.#add(jobs), duplicates, alreadyDownloaded, listings: [] }
    })
  }

  #add(jobs: DownloadJob[]): Pick<SubmissionResult, 'snapshot' | 'added'> {
    if (jobs.length > 0) this.#append(jobs)
    const added = jobs.map(({ id, articleId }) => ({ jobId: id, articleId }))
    return { snapshot: this.snapshot(), added }
  }

  async clearCompletedJobs(): Promise<EngineSnapshot> {
    return this.#answer('clearCompletedJobs', () => {
      this.#remove(({ status }) => status === 'completed')
      return this.snapshot()
    })
  }

  async resetCompletedHistory(): Promise<void> {
    return this.#answer('resetCompletedHistory', () => this.history.clear())
  }

  #remove(unwanted: (job: DownloadJob) => boolean): void {
    const left = this.#jobs.filter((job) => !unwanted(job))
    if (left.length === this.#jobs.length) return
    this.#jobs = left
    this.#publish()
  }

  /** 받아들인 명령은 바로 끝난다. 통하지 않는 상태이면 아무것도 바꾸지 않는다. */
  async controlJob(command: JobCommand, jobId: string): Promise<EngineSnapshot> {
    return this.#answer('controlJob', () => {
      const job = this.#jobs.find(({ id }) => id === jobId)
      if (command === 'remove_job') {
        this.#remove((other) => other === job && !isUnfinished(job))
        return this.snapshot()
      }
      const { from, to } = transitions[command]
      if (job && from.includes(job.status)) this.updateJob(jobId, to)
      return this.snapshot()
    })
  }

  async onJobsChanged(listener: (snapshot: EngineSnapshot) => void): Promise<() => void> {
    this.#listeners.add(listener)
    return () => this.#listeners.delete(listener)
  }

  async onJobsProgress(listener: (update: ProgressUpdate) => void): Promise<() => void> {
    this.#progressListeners.add(listener)
    return () => this.#progressListeners.delete(listener)
  }

  async openJobOutput(jobId: string): Promise<void> {
    return this.#answer('openJobOutput', () => void this.opened.push(jobId))
  }

  async copyText(text: string): Promise<void> {
    return this.#answer('copyText', () => {
      this.clipboard = text
    })
  }

  async getStoredCover(articleId: number): Promise<string | null> {
    this.storedCoverRequests.push(articleId)
    return this.#answer('getStoredCover', () =>
      this.storedCovers.has(articleId) ? this.drawCover(articleId) : null,
    )
  }

  /** 동시 요청 수와 실패 뒤의 1분은 흉내 내지 않는다. */
  async getCover(articleId: number): Promise<string> {
    this.coverRequests.push(articleId)
    return this.#answer('getCover', () => {
      const cover = this.drawCover(articleId)
      this.storedCovers.add(articleId)
      return cover
    })
  }

  async getSettings(): Promise<Settings> {
    return this.#answer('getSettings', () => ({ ...this.settings }))
  }

  /**
   * 디스크나 길이에 달린 거부는 흉내 내지 않는다. `failNext`로 정한다.
   */
  async updateSettings(settings: Settings): Promise<Settings> {
    return this.#answer('updateSettings', () => {
      examplePath(settings)
      this.settings = { ...settings }
      return { ...this.settings }
    })
  }

  async previewOutputPath(settings: Settings): Promise<string> {
    return this.#answer('previewOutputPath', () => examplePath(settings))
  }

  async pickDownloadRoot(): Promise<string | null> {
    return this.#answer('pickDownloadRoot', () => this.folderToPick)
  }

  async getClearanceStatus(): Promise<ClearanceStatus> {
    return this.#answer('getClearanceStatus', () => structuredClone(this.#clearance))
  }

  /** 창에서 일어나는 일은 흉내 내지 않는다. 그 결과는 `setClearance`로 알린다. */
  async openClearanceWindow(): Promise<void> {
    return this.#answer('openClearanceWindow', () => {
      this.clearanceWindowRequests += 1
      const { state } = this.#clearance
      if (state !== 'verifying' && state !== 'checking') this.setClearance('verifying')
    })
  }

  async onClearanceChanged(listener: (status: ClearanceStatus) => void): Promise<() => void> {
    return this.#answer('onClearanceChanged', () => {
      this.#clearanceListeners.add(listener)
      return () => this.#clearanceListeners.delete(listener)
    })
  }

  /** 보안 인증 상태를 듣고 있는 구독의 수. */
  get clearanceSubscriptions(): number {
    return this.#clearanceListeners.size
  }

  /** 상태를 바꾸고 새 `revision`으로 알린다. */
  setClearance(state: ClearanceState, error?: EngineError): void {
    const revision = this.#clearance.revision + 1
    this.#clearance = { revision, state, ...(error && { error }) }
    this.deliverClearance(this.#clearance)
  }

  /** 늦게 도착한 것처럼, 아무 상태나 그대로 보낸다. */
  deliverClearance(status: ClearanceStatus): void {
    for (const listener of [...this.#clearanceListeners]) listener(structuredClone(status))
  }

  /**
   * Appends a job and returns its id. It waits, or starts if there is room, unless
   * `fields` put it in a later state. What they leave out fits that state.
   */
  addJob(fields: JobFields = {}): string {
    const job = this.#newJob(fields)
    this.#append([job])
    return job.id
  }

  #newJob(fields: JobFields): DownloadJob {
    const number = ++this.#jobCount
    const articleId = fields.articleId ?? 1000 + number
    const job: DownloadJob = {
      id: `job-${number}`,
      articleId,
      sourceUrl: `${this.#origin}/articles/${articleId}`,
      isReplacement: false,
      status: 'queued',
      progress: { completed: 0, total: null, bytesPerSecond: null },
      metadata: null,
      outputFolder: null,
      outputArchive: null,
      error: null,
    }
    this.#outputModes.set(job.id, this.settings.outputMode)
    return this.#change(job, fields)
  }

  #append(jobs: DownloadJob[]): void {
    this.#jobs = [...this.#jobs, ...jobs]
    this.#startWaitingJobs()
    this.#publish()
  }

  /**
   * Changes a job. What `fields` leave out fits its new status. A job that ends
   * makes room for the next in the same revision.
   */
  updateJob(id: string, fields: JobFields): void {
    const jobsBefore = this.#jobs
    const before = this.#jobs.find((job) => job.id === id)
    if (!before) throw new Error(`There is no ${id}`)
    const after = this.#change(before, fields)
    // 교체를 마치면, 교체된 결과물을 가리키던 완료 작업은 함께 없어진다.
    const replaced = (job: DownloadJob) =>
      after.isReplacement &&
      after.status === 'completed' &&
      before.status !== 'completed' &&
      job.status === 'completed' &&
      job.articleId === after.articleId &&
      (job.outputFolder ?? job.outputArchive) === (after.outputFolder ?? after.outputArchive)
    this.#jobs = this.#jobs
      .filter((job) => !replaced(job))
      .map((job) => (job === before ? after : job))
    this.#startWaitingJobs()
    const onlyProgress =
      Object.keys(fields).every((key) => key === 'progress') &&
      this.#jobs.every((job, index) => job === after || job === jobsBefore[index])
    this.#publish(onlyProgress ? after : undefined)
  }

  /**
   * Applies `fields`, and whatever else the engine has set once a job is that far.
   * The metadata always describes the job's own Article.
   */
  #change(job: DownloadJob, fields: JobFields): DownloadJob {
    const outputMode = this.#outputModes.get(job.id)!
    const merged = { ...job, ...(fields.status && setBy(fields.status, job, outputMode)), ...fields }
    const next: DownloadJob = {
      ...merged,
      progress: { ...merged.progress, bytesPerSecond: fields.progress?.bytesPerSecond ?? null },
    }
    if (next.metadata) next.metadata = { ...next.metadata, articleId: next.articleId }
    if (next.status === 'completed' && job.status !== 'completed') {
      const { articleId, outputFolder, outputArchive } = next
      const completedAt = new Date().toISOString()
      const title = next.metadata?.title ?? ''
      this.history.set(articleId, { articleId, title, completedAt, outputFolder, outputArchive })
    }
    return next
  }

  /** 대기열 보류를 걸거나 `null`로 푼다. 엔진처럼 작업의 상태는 그대로 둔다. */
  setQueueHold(hold: QueueHold | null): void {
    this.#queueHold = hold
    this.#publish()
    this.#resumeRequests()
  }

  /**
   * 요청 제한을 기다리게 한다. `jobs`는 기다리는 작업들이고, `listings`는 읽는 중이거나
   * 새로 읽을 모든 **Listing**이, `resolves`는 언어 알아보기가 이어질 때다. 이미 보낸 언어
   * 알아보기는 기다리지 않는다. 빠진 것은 기다리지 않는다. 엔진처럼 작업이
   * 멈춰도 `jobs`에서 저절로 빠지지는 않으며, 때가 되어도 저절로 풀리지 않는다.
   */
  setRateLimit({
    jobs = [],
    listings = null,
    resolves = null,
  }: Partial<RateLimitWaits> = {}): void {
    this.#rateLimit = { jobs, listings, resolves }
    this.#publish()
    this.#resumeRequests()
  }

  #resumeRequests(): void {
    if (this.#queueHold) return
    for (const [held, resumeAt] of [
      [this.#heldListings, this.#rateLimit.listings],
      [this.#heldLanguages, this.#rateLimit.resolves],
    ] as const) {
      if (resumeAt) continue
      held.forEach(({ resume }) => resume())
      held.clear()
    }
  }

  /** Oldest first, up to two running jobs. */
  #startWaitingJobs(): void {
    const running = this.#jobs.filter(isRunning).length
    const starting = this.#jobs
      .filter((job) => job.status === 'queued')
      .slice(0, Math.max(0, 2 - running))
    this.#jobs = this.#jobs.map((job) =>
      starting.includes(job) ? { ...job, status: 'resolving' } : job,
    )
  }

  /** Sends any snapshot to the listeners, for example one that arrives late. */
  deliver(snapshot: EngineSnapshot): void {
    for (const listener of [...this.#listeners]) listener(structuredClone(snapshot))
  }

  /** 아무 진행률 갱신이나 그대로 보낸다. */
  deliverProgress(update: ProgressUpdate): void {
    for (const listener of [...this.#progressListeners]) listener(structuredClone(update))
  }

  /** The next call of `command` rejects with `reason`. */
  failNext(command: Command, reason: unknown): void {
    this.#failures.set(command, [...(this.#failures.get(command) ?? []), reason])
  }

  /**
   * Calls of `command` still do their work at once, but their answers stay in
   * transit until the returned function is called.
   */
  hold(command: Command): () => void {
    const { promise, resolve } = Promise.withResolvers<void>()
    this.#holds.set(command, promise)
    return () => {
      // 그 뒤의 호출은 이미 다시 붙잡아 두었을 수 있다.
      if (this.#holds.get(command) === promise) this.#holds.delete(command)
      resolve()
    }
  }

  /**
   * Updates published from now on stay in transit until the returned function
   * is called, which delivers them in order.
   */
  holdEvents(): () => void {
    this.#heldEvents ??= []
    return () => {
      const held = this.#heldEvents ?? []
      this.#heldEvents = null
      held.forEach((send) => send())
    }
  }

  /**
   * Understands the plainest way to write an Article URL and nothing else. What
   * counts as a URL, an Article or a Listing is the engine's knowledge, and is
   * tested there.
   */
  #extract(input: string) {
    const words = input.split(/\s+/)
    const articlePrefix = `${this.#origin}/articles/`
    return {
      articleIds: words
        .filter((word) => word.startsWith(articlePrefix))
        .map((word) => word.slice(articlePrefix.length))
        .filter((id) => /^\d+$/.test(id))
        .map(Number)
        .filter((id) => id > 0 && Number.isSafeInteger(id)),
      listings: [...new Set(words)].flatMap((word) =>
        this.#listings.filter(({ url }) => url === word),
      ),
    }
  }

  async #answer<T>(command: Command, work: () => T): Promise<T> {
    const inTransit = this.#holds.get(command)
    const failures = this.#failures.get(command)
    try {
      if (failures?.length) throw failures.shift()
      return work()
    } finally {
      await inTransit
    }
  }

  /** `progressed`가 있으면 그 작업의 진행률만 바뀌었다. */
  #publish(progressed?: DownloadJob): void {
    const baseRevision = this.#revision
    const revision = ++this.#revision
    let send: () => void
    if (progressed) {
      const { id, progress } = progressed
      send = () => this.deliverProgress({ baseRevision, revision, jobs: [{ id, progress }] })
    } else {
      const snapshot = this.snapshot()
      send = () => this.deliver(snapshot)
    }
    if (this.#heldEvents) this.#heldEvents.push(send)
    else send()
  }
}

/** 주소의 쪽 번호. 없으면 1이고, 숫자가 아니면 `null`이다. */
function pageOf(url: string): number | null {
  const page = new URL(url).searchParams.get('page') ?? '1'
  return /^\d+$/.test(page) ? Number(page) : null
}

const isRunning = ({ status }: DownloadJob) => status === 'resolving' || status === 'downloading'
const isUnfinished = (job: DownloadJob) =>
  isRunning(job) || job.status === 'queued' || job.status === 'paused'

/** 명령이 통하는 상태와 그 결과. */
const transitions: Record<
  Exclude<JobCommand, 'remove_job'>,
  { from: JobStatus[]; to: JobFields }
> = {
  pause_job: { from: ['queued', 'resolving', 'downloading'], to: { status: 'paused' } },
  resume_job: { from: ['paused'], to: { status: 'queued' } },
  cancel_job: {
    from: ['queued', 'resolving', 'downloading', 'paused'],
    to: { status: 'cancelled' },
  },
  retry_job: { from: ['failed'], to: { status: 'queued', error: null } },
  delete_job_files: { from: ['completed'], to: { outputFolder: null, outputArchive: null } },
  start_over_job: {
    from: ['failed'],
    to: {
      status: 'queued',
      error: null,
      metadata: null,
      progress: { completed: 0, total: null },
    },
  },
}

/** 엔진의 예시 작품. 값은 `preview_example_article`과 같다. */
const exampleValues: Record<string, string> = {
  '{artist}': '아오이, 사쿠라 외 1명',
  '{title}': '별빛 아래의 약속',
  '{id}': '984195',
  '{group}': '별빛 동인지',
  '{parody}': '원작 패러디',
  '{character}': '주인공, 친구 외 1명',
  '{language}': '한국어',
  '{category}': 'Hentai CG',
}

/** 저장과 미리보기가 함께 쓰는 검사와 이름 계산. 자세한 규칙은 엔진에서 시험한다. */
function examplePath({ downloadRoot, outputTemplate, outputMode }: Settings): string {
  if (!/^([a-z]:[\\/]|\\\\[^\\])/i.test(downloadRoot)) {
    throw {
      code: 'download_root_not_absolute',
      message: 'the download root is not an absolute path',
      path: downloadRoot,
    } satisfies EngineError
  }
  if (/[{}]/.test(outputTemplate.replace(/{[a-z]+}/g, (token) => exampleValues[token] ?? token))) {
    throw {
      code: 'output_template_unknown_token',
      message: 'the output template contains an unknown token',
    } satisfies EngineError
  }
  if (outputTemplate.split('/').includes('')) {
    throw {
      code: 'output_template_invalid_path',
      message: 'the output template has an empty segment',
    } satisfies EngineError
  }
  const names = outputTemplate.replace(/{[a-z]+}/g, (token) => exampleValues[token]!)
  const path = [downloadRoot, ...names.split('/')].join('\\')
  return outputMode === 'cbz' ? `${path}.cbz` : path
}

function setBy(
  status: JobStatus,
  job: DownloadJob,
  outputMode: OutputMode,
): JobFields {
  if (status === 'failed') {
    return { error: { code: 'network_error', message: 'the connection was closed' } }
  }
  if (status !== 'downloading' && status !== 'completed') return {}

  // 작품 정보가 이미 있으면 진행률도 정해져 있다.
  const known = job.metadata ?? metadata()
  const progress = job.metadata ? job.progress : { completed: 0, total: 3 }
  if (status === 'downloading') return { metadata: known, progress }

  // 엔진처럼 결과물의 경로는 완료된 작업에만 있다.
  const output = `C:\\Downloads\\${job.articleId}`
  const count = progress.total ?? progress.completed
  return {
    metadata: known,
    outputFolder: outputMode === 'cbz' ? null : output,
    outputArchive: outputMode === 'folder' ? null : `${output}.cbz`,
    progress: { completed: count, total: count },
  }
}

/** 작품마다 색이 다른 도형 그림. */
export function exampleCover(articleId: number, width = 240, height = 340): string {
  const hue = (articleId * 47) % 360
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="${width}" height="${height}">
    <rect width="100%" height="100%" fill="hsl(${hue} 55% 60%)"/>
    <circle cx="50%" cy="40%" r="${width / 4}" fill="hsl(${(hue + 150) % 360} 60% 80%)"/>
    <rect y="75%" width="100%" height="25%" fill="hsl(${hue} 50% 30%)"/>
  </svg>`
  return `data:image/svg+xml;base64,${btoa(svg)}`
}

/** Article metadata with placeholder values. */
export function metadata(fields: Partial<ArticleMetadata> = {}): ArticleMetadata {
  return {
    articleId: 1001,
    title: 'Placeholder Title',
    artists: [{ id: 1, name: 'Artist A' }],
    groups: [],
    parodies: [],
    characters: [],
    tags: [],
    language: { kind: 'mapped', name: 'English', code: 'en' },
    category: null,
    coverUrl: 'https://example.invalid/cover.webp',
    ...fields,
  }
}
