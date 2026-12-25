import type {
  ArticleMetadata,
  BackendAdapter,
  DownloadJob,
  EngineError,
  EngineSnapshot,
} from '../backend'

type Command = 'listJobs' | 'submitArticleUrl'

/**
 * A stateful stand-in for the engine and its Tauri shell, shared by the tests
 * and the development preview. It keeps the real contract: jobs are appended
 * oldest first, every change raises the revision and publishes a complete
 * snapshot, and snapshots published while nobody listens are lost.
 */
export class MemoryBackend implements BackendAdapter {
  /** The one site this engine downloads from. */
  readonly #origin: string
  /** Inputs that reached the engine, including refused ones. */
  readonly submissions: string[] = []

  #revision = 0
  #jobs: DownloadJob[] = []
  #listeners = new Set<(snapshot: EngineSnapshot) => void>()
  #failures = new Map<Command, unknown[]>()
  #holds = new Map<Command, Promise<void>>()
  #heldEvents: EngineSnapshot[] | null = null

  constructor({ origin = 'https://hentaipaw.com' } = {}) {
    this.#origin = new URL(origin).origin
  }

  snapshot(): EngineSnapshot {
    return structuredClone({ revision: this.#revision, jobs: this.#jobs })
  }

  async listJobs(): Promise<EngineSnapshot> {
    return this.#answer('listJobs', () => this.snapshot())
  }

  async submitArticleUrl(input: string): Promise<EngineSnapshot> {
    this.submissions.push(input)
    return this.#answer('submitArticleUrl', () => {
      const articleId = this.#parseArticleInput(input)
      this.addJob({ articleId, sourceUrl: `${this.#origin}/articles/${articleId}` })
      return this.snapshot()
    })
  }

  async onJobsChanged(listener: (snapshot: EngineSnapshot) => void): Promise<() => void> {
    this.#listeners.add(listener)
    return () => this.#listeners.delete(listener)
  }

  /** Appends a job, `queued` unless `fields` say otherwise, and returns its id. */
  addJob(fields: Partial<DownloadJob> = {}): string {
    const number = this.#jobs.length + 1
    const articleId = fields.articleId ?? 1000 + number
    const job: DownloadJob = {
      id: `job-${number}`,
      articleId,
      sourceUrl: `https://hentaipaw.com/articles/${articleId}`,
      status: 'queued',
      progress: { completed: 0, total: null },
      metadata: null,
      outputFolder: null,
      error: null,
      ...fields,
    }
    this.#jobs = [...this.#jobs, job]
    this.#publish()
    return job.id
  }

  updateJob(id: string, fields: Partial<DownloadJob>): void {
    this.#jobs = this.#jobs.map((job) => (job.id === id ? { ...job, ...fields } : job))
    this.#publish()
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

  /** The rule of `parse_article_input` in `crates/engine/src/engine.rs`. */
  #parseArticleInput(input: string): number {
    const refuse = (message: string) =>
      ({ code: 'invalid_article_url', message }) satisfies EngineError
    const example = `${this.#origin}/articles/123`

    const url = URL.parse(input.trim())
    if (!url) throw refuse(`That is not a valid URL. Paste one Article URL such as ${example}.`)
    if (url.origin !== this.#origin) {
      throw refuse(`Only Article URLs on ${new URL(this.#origin).hostname} are supported.`)
    }
    const articleId = Number(/^\/articles\/\+?(\d+)\/?$/.exec(url.pathname)?.[1])
    if (!Number.isSafeInteger(articleId) || articleId < 1) {
      throw refuse(`Only one Article URL in the form ${example} is supported right now.`)
    }
    return articleId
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
