import { useCallback, useEffect, useReducer } from 'react'
import { announceChanges, type ProgressLog } from './announcements'
import type {
  BackendAdapter,
  DownloadJob,
  EngineSnapshot,
  SubmissionResult,
} from './backend'
import { describe } from './failure'
import { summarize } from './submission'

/** How long progress stays silent after an answer to something the user did. */
const QUIET_WINDOW = 3_000

type Phase = 'booting' | 'unreachable' | 'reconnecting' | 'ready'

interface State {
  phase: Phase
  /** Raw text of the last connection failure, when it had any. */
  failureDetail: string | null
  /** The newest snapshot received, whichever way it arrived. */
  snapshot: EngineSnapshot
  /** How many submissions have added jobs. */
  additionCount: number
  /** What a screen reader should say next, and what it was last given. */
  unspoken: string[]
  /** Job endings to report once a dialog closes, or `null` while none is open. */
  deferred: string[] | null
  progressLog: ProgressLog
  /** When the user was last told what came of their own action. */
  userAnnouncementAt: number
  announcement: Announcement
}

export interface Announcement {
  /** Tells two announcements with the same text apart. */
  id: number
  text: string
}

type Action =
  | { type: 'snapshot'; snapshot: EngineSnapshot; now: number }
  | { type: 'connected'; snapshot: EngineSnapshot }
  | { type: 'unreachable'; detail: string | null }
  | { type: 'reconnect' }
  | { type: 'submitted'; result: SubmissionResult; now: number }
  | { type: 'told'; message: string; now: number }
  | { type: 'pause_job_news' }
  | { type: 'resume_job_news' }
  | { type: 'speak' }

const initialState: State = {
  phase: 'booting',
  failureDetail: null,
  snapshot: { revision: -1, jobs: [] },
  additionCount: 0,
  unspoken: [],
  deferred: null,
  progressLog: new Map(),
  userAnnouncementAt: -Infinity,
  announcement: { id: 0, text: '' },
}

function reduce(state: State, action: Action): State {
  switch (action.type) {
    case 'snapshot':
      return receive(state, action.snapshot, action.now)
    case 'connected':
      return { ...state, phase: 'ready', snapshot: newer(state.snapshot, action.snapshot) }
    case 'unreachable':
      return { ...state, phase: 'unreachable', failureDetail: action.detail }
    case 'reconnect':
      return { ...state, phase: 'reconnecting' }
    case 'submitted':
      return receive(
        {
          ...tellUser(state, summarize(action.result).text, action.now),
          additionCount: state.additionCount + (action.result.added.length > 0 ? 1 : 0),
        },
        action.result.snapshot,
        action.now,
      )
    case 'told':
      return tellUser(state, action.message, action.now)
    case 'pause_job_news':
      return { ...state, deferred: state.deferred ?? [] }
    case 'resume_job_news':
      return {
        ...state,
        unspoken: [...state.unspoken, ...(state.deferred ?? [])],
        deferred: null,
      }
    case 'speak':
      return {
        ...state,
        unspoken: [],
        announcement: { id: state.announcement.id + 1, text: state.unspoken.join(' ') },
      }
  }
}

/** Queues the answer to something the user did, and keeps progress off it. */
function tellUser(state: State, message: string, now: number): State {
  return { ...state, unspoken: [...state.unspoken, message], userAnnouncementAt: now }
}

function receive(state: State, incoming: EngineSnapshot, now: number): State {
  const snapshot = newer(state.snapshot, incoming)
  // What happened before the list was first shown is not news.
  if (snapshot === state.snapshot || state.phase !== 'ready') return { ...state, snapshot }
  const { messages, log } = announceChanges(
    state.snapshot.jobs,
    snapshot.jobs,
    state.progressLog,
    now,
    state.deferred !== null || now - state.userAnnouncementAt < QUIET_WINDOW,
  )
  return {
    ...state,
    snapshot,
    ...(state.deferred
      ? { deferred: [...state.deferred, ...messages] }
      : { unspoken: [...state.unspoken, ...messages] }),
    progressLog: log,
  }
}

/** Answers and events travel separately, so either can overtake the other. */
function newer(current: EngineSnapshot, incoming: EngineSnapshot): EngineSnapshot {
  return incoming.revision > current.revision ? incoming : current
}

export interface Downloader {
  phase: Phase
  failureDetail: string | null
  /** Submission order, oldest first. */
  jobs: DownloadJob[]
  additionCount: number
  announcement: Announcement
  reconnect(): void
  /** Settles like `BackendAdapter.submitText`. */
  submit(input: string): Promise<SubmissionResult>
  /** Has a screen reader say `message`, an answer to something the user did. */
  tell(message: string): void
  /**
   * Keeps job announcements from talking over a dialog. Progress is dropped
   * until `resumeJobNews`, which then reports the endings.
   */
  pauseJobNews(): void
  resumeJobNews(): void
}

/** Keeps the interface in step with the engine behind `backend`. */
export function useDownloader(backend: BackendAdapter): Downloader {
  const [state, dispatch] = useReducer(reduce, initialState)
  const connecting = state.phase === 'booting' || state.phase === 'reconnecting'

  // Each attempt listens afresh, and listening outlives a successful attempt.
  const [attempt, nextAttempt] = useReducer((count: number) => count + 1, 0)
  useEffect(() => {
    let active = true
    let stopListening: (() => void) | undefined

    async function connect() {
      try {
        // Events sent before this resolves are lost, so listen first.
        const stop = await backend.onJobsChanged((snapshot) => {
          if (active) dispatch({ type: 'snapshot', snapshot, now: performance.now() })
        })
        if (!active) return stop()
        stopListening = stop
        const snapshot = await backend.listJobs()
        if (active) dispatch({ type: 'connected', snapshot })
      } catch (reason) {
        if (active) dispatch({ type: 'unreachable', detail: describe(reason) })
      }
    }
    void connect()

    return () => {
      active = false
      stopListening?.()
    }
  }, [backend, attempt])

  const reconnect = useCallback(() => {
    if (connecting) return
    dispatch({ type: 'reconnect' })
    nextAttempt()
  }, [connecting])

  const submit = useCallback(
    async (input: string) => {
      const result = await backend.submitText(input)
      dispatch({ type: 'submitted', result, now: performance.now() })
      return result
    },
    [backend],
  )

  const tell = useCallback(
    (message: string) => dispatch({ type: 'told', message, now: performance.now() }),
    [],
  )

  const pauseJobNews = useCallback(() => dispatch({ type: 'pause_job_news' }), [])
  const resumeJobNews = useCallback(() => dispatch({ type: 'resume_job_news' }), [])

  // Several changes can land in one render; they are spoken together so that
  // none of them replaces another unheard.
  const hasUnspoken = state.unspoken.length > 0
  useEffect(() => {
    if (hasUnspoken) dispatch({ type: 'speak' })
  }, [hasUnspoken])

  return {
    phase: state.phase,
    failureDetail: state.failureDetail,
    jobs: state.snapshot.jobs,
    additionCount: state.additionCount,
    announcement: state.announcement,
    reconnect,
    submit,
    tell,
    pauseJobNews,
    resumeJobNews,
  }
}
