import { useCallback, useEffect, useReducer } from 'react'
import type { BackendAdapter, DownloadJob, EngineSnapshot } from './backend'
import { text } from './text'

type Phase = 'booting' | 'unreachable' | 'reconnecting' | 'ready'

interface State {
  phase: Phase
  /** Raw text of the last connection failure, when it had any. */
  failureDetail: string | null
  /** The newest snapshot received, whichever way it arrived. */
  snapshot: EngineSnapshot
  /** How many submits the engine has accepted. */
  acceptedCount: number
  /** What a screen reader should say next, and what it was last given. */
  unspoken: string[]
  announcement: Announcement
}

export interface Announcement {
  /** Tells two announcements with the same text apart. */
  id: number
  text: string
}

type Action =
  | { type: 'snapshot'; snapshot: EngineSnapshot }
  | { type: 'connected'; snapshot: EngineSnapshot }
  | { type: 'unreachable'; detail: string | null }
  | { type: 'reconnect' }
  | { type: 'accepted'; snapshot: EngineSnapshot }
  | { type: 'speak' }

const initialState: State = {
  phase: 'booting',
  failureDetail: null,
  snapshot: { revision: -1, jobs: [] },
  acceptedCount: 0,
  unspoken: [],
  announcement: { id: 0, text: '' },
}

function reduce(state: State, action: Action): State {
  switch (action.type) {
    case 'snapshot':
      return { ...state, snapshot: newer(state.snapshot, action.snapshot) }
    case 'connected':
      return { ...state, phase: 'ready', snapshot: newer(state.snapshot, action.snapshot) }
    case 'unreachable':
      return { ...state, phase: 'unreachable', failureDetail: action.detail }
    case 'reconnect':
      return { ...state, phase: 'reconnecting' }
    case 'accepted':
      return {
        ...state,
        snapshot: newer(state.snapshot, action.snapshot),
        acceptedCount: state.acceptedCount + 1,
        unspoken: [...state.unspoken, text['sr.jobAdded']],
      }
    case 'speak':
      return {
        ...state,
        unspoken: [],
        announcement: { id: state.announcement.id + 1, text: state.unspoken.join(' ') },
      }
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
  acceptedCount: number
  announcement: Announcement
  reconnect(): void
  /** Settles like `BackendAdapter.submitArticleUrl`. */
  submit(input: string): Promise<void>
}

/** Keeps the interface in step with the engine behind `backend`. */
export function useDownloader(backend: BackendAdapter): Downloader {
  const [state, dispatch] = useReducer(reduce, initialState)
  const connecting = state.phase === 'booting' || state.phase === 'reconnecting'

  // Listening ends only with the component or before a new attempt: `connecting`
  // turning false must not stop it, so it is not what the effect depends on.
  const [attempt, nextAttempt] = useReducer((count: number) => count + 1, 0)
  useEffect(() => {
    let active = true
    let stopListening: (() => void) | undefined

    async function connect() {
      try {
        // Events sent before this resolves are lost, so listen first.
        const stop = await backend.onJobsChanged((snapshot) => {
          if (active) dispatch({ type: 'snapshot', snapshot })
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
      const snapshot = await backend.submitArticleUrl(input)
      dispatch({ type: 'accepted', snapshot })
    },
    [backend],
  )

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
    acceptedCount: state.acceptedCount,
    announcement: state.announcement,
    reconnect,
    submit,
  }
}

/** The raw text of something thrown by the IPC layer, if it has any. */
export function describe(reason: unknown): string | null {
  if (typeof reason === 'string') return reason || null
  if (typeof reason === 'object' && reason !== null && 'message' in reason) {
    return String(reason.message) || null
  }
  return null
}
