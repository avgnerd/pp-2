import type {
  ArticleMetadata,
  BackendAdapter,
  DownloadJob,
  EngineError,
  EngineSnapshot,
  Settings,
  SubmissionResult,
} from '../backend'

type Listing = SubmissionResult['listings'][number]
type Command =
  | 'listJobs'
  | 'submitText'
  | 'getSettings'
  | 'updateSettings'
  | 'pickDownloadRoot'

/**
 * A stateful stand-in for the engine and its Tauri shell, shared by the tests
 * and the development preview. It keeps the real contract: jobs are appended
 * oldest first, every change raises the revision once and publishes a complete
 * snapshot, waiting jobs start as soon as fewer than two are running, and snapshots published while nobody listens are lost.
 */
export class MemoryBackend implements BackendAdapter {
  /** The one site this engine downloads from. */
  readonly #origin: string
  /** What this engine recognises as Listings. */
  readonly #listings: Listing[]
  /** Inputs that reached the engine, including refused ones. */
  readonly submissions: string[] = []
  /** What is saved. Assign it to start from other settings. */
  settings: Settings = { downloadRoot: 'C:\\Downloads\\HentaiPaw' }
  /** What the user chooses in the folder picker, or `null` to cancel it. */
  folderToPick: string | null = null

  #revision = 0
  #jobs: DownloadJob[] = []
  #listeners = new Set<(snapshot: EngineSnapshot) => void>()
  #failures = new Map<Command, unknown[]>()
  #holds = new Map<Command, Promise<void>>()
  #heldEvents: EngineSnapshot[] | null = null

  constructor({
    origin = 'https://hentaipaw.com',
    listings = [],
  }: { origin?: string; listings?: Listing[] } = {}) {
    this.#listings = listings
    this.#origin = new URL(origin).origin
  }

  snapshot(): EngineSnapshot {
    return structuredClone({ revision: this.#revision, jobs: this.#jobs })
  }

  async listJobs(): Promise<EngineSnapshot> {
    return this.#answer('listJobs', () => this.snapshot())
  }

  async submitText(input: string): Promise<SubmissionResult> {
    this.submissions.push(input)
    return this.#answer('submitText', () => {
      const { articleIds, listings } = this.#extract(input)
      const active = new Set(this.#jobs.filter(isActive).map((job) => job.articleId))
      const added: SubmissionResult['added'] = []
      const duplicates: SubmissionResult['duplicates'] = []

      for (const articleId of new Set(articleIds)) {
        if (active.has(articleId)) {
          duplicates.push({ articleId, reason: 'already_active' })
          continue
        }
        added.push({ jobId: this.#append({ articleId }), articleId })
        if (articleIds.filter((id) => id === articleId).length > 1) {
          duplicates.push({ articleId, reason: 'repeated_in_submission' })
        }
      }
      const started = this.#startWaitingJobs()
      if (added.length > 0 || started) this.#publish()
      return { snapshot: this.snapshot(), added, duplicates, listings }
    })
  }

  async onJobsChanged(listener: (snapshot: EngineSnapshot) => void): Promise<() => void> {
    this.#listeners.add(listener)
    return () => this.#listeners.delete(listener)
  }

  async getSettings(): Promise<Settings> {
    return this.#answer('getSettings', () => ({ ...this.settings }))
  }

  /**
   * Only refuses paths that are not absolute. Whether a folder can be used is
   * up to the disk; let `failNext` say so.
   */
  async updateSettings({ downloadRoot }: Settings): Promise<Settings> {
    return this.#answer('updateSettings', () => {
      if (!/^([a-z]:[\\/]|\\\\[^\\])/i.test(downloadRoot)) {
        throw {
          code: 'download_root_not_absolute',
          message: 'the download root is not an absolute path',
          path: downloadRoot,
        } satisfies EngineError
      }
      this.settings = { downloadRoot }
      return { ...this.settings }
    })
  }

  async pickDownloadRoot(): Promise<string | null> {
    return this.#answer('pickDownloadRoot', () => this.folderToPick)
  }

  /**
   * Puts a job in the list as it is, `queued` unless `fields` say otherwise, and
   * returns its id. Nothing starts because of it, so any state can be set up.
   */
  addJob(fields: Partial<DownloadJob> = {}): string {
    const id = this.#append(fields)
    this.#publish()
    return id
  }

  #append(fields: Partial<DownloadJob>): string {
    const number = this.#jobs.length + 1
    const articleId = fields.articleId ?? 1000 + number
    const job: DownloadJob = {
      id: `job-${number}`,
      articleId,
      sourceUrl: `${this.#origin}/articles/${articleId}`,
      status: 'queued',
      progress: { completed: 0, total: null },
      metadata: null,
      outputFolder: null,
      error: null,
      ...fields,
    }
    this.#jobs = [...this.#jobs, job]
    return job.id
  }

  /** Changes a job. One that ends makes room for the next in the same revision. */
  updateJob(id: string, fields: Partial<DownloadJob>): void {
    const before = this.#jobs.find((job) => job.id === id)
    if (!before) throw new Error(`There is no ${id}`)
    const after = { ...before, ...fields }
    this.#jobs = this.#jobs.map((job) => (job === before ? after : job))
    if (isActive(before) && !isActive(after)) this.#startWaitingJobs()
    this.#publish()
  }

  /** Oldest first, up to two running jobs. Tells whether any was started. */
  #startWaitingJobs(): boolean {
    const running = this.#jobs.filter((job) => isActive(job) && job.status !== 'queued').length
    const starting = this.#jobs
      .filter((job) => job.status === 'queued')
      .slice(0, Math.max(0, 2 - running))
    this.#jobs = this.#jobs.map((job) =>
      starting.includes(job) ? { ...job, status: 'resolving' } : job,
    )
    return starting.length > 0
  }

  /** Sends any snapshot to the listeners, for example one that arrives late. */
  deliver(snapshot: EngineSnapshot): void {
    for (const listener of [...this.#listeners]) listener(structuredClone(snapshot))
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
      this.#holds.delete(command)
      resolve()
    }
  }

  /**
   * Snapshots published from now on stay in transit until the returned function
   * is called, which delivers them in order.
   */
  holdEvents(): () => void {
    this.#heldEvents ??= []
    return () => {
      const held = this.#heldEvents ?? []
      this.#heldEvents = null
      held.forEach((snapshot) => this.deliver(snapshot))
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
        .filter((id) => /^[1-9]\d*$/.test(id))
        .map(Number),
      listings: this.#listings.filter(({ url }) => words.includes(url)),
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

  #publish(): void {
    this.#revision += 1
    if (this.#heldEvents) this.#heldEvents.push(this.snapshot())
    else this.deliver(this.snapshot())
  }
}

const isActive = ({ status }: DownloadJob) => status !== 'completed' && status !== 'failed'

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
