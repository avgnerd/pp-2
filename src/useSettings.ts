import { useEffect, useReducer } from 'react'
import type { BackendAdapter, Settings } from './backend'
import { explain, type Failure } from './failure'
import { settingsErrorText, text } from './text'

type Phase = 'loading' | 'load_error' | 'retrying' | 'ready'

/** Where the keyboard focus belongs after a change of phase. */
export type FocusTarget = 'dialog' | 'retry' | 'downloadRoot'

interface State {
  phase: Phase
  /** The text in the field. */
  downloadRoot: string
  failure: Failure | null
  /** Counts failures, so that repeating one is announced again. */
  failureId: number
  /** A new object each time the focus has to move. */
  focus: { target: FocusTarget }
}

type Action =
  | { type: 'loaded'; settings: Settings }
  | { type: 'load_failed'; failure: Failure }
  | { type: 'retry' }

const initialState: State = {
  phase: 'loading',
  downloadRoot: '',
  failure: null,
  failureId: 0,
  focus: { target: 'dialog' },
}

function reduce(state: State, action: Action): State {
  switch (action.type) {
    case 'loaded':
      return {
        ...state,
        phase: 'ready',
        downloadRoot: action.settings.downloadRoot,
        failure: null,
        focus: { target: 'downloadRoot' },
      }
    case 'load_failed':
      return {
        ...state,
        phase: 'load_error',
        failure: action.failure,
        failureId: state.failureId + 1,
        focus: { target: 'retry' },
      }
    case 'retry':
      return { ...state, phase: 'retrying', focus: { target: 'dialog' } }
  }
}

export interface SettingsEditor extends State {
  retry(): void
  /** Closes. */
  dismiss(): void
}

/** One visit to Settings, from loading them to closing the dialog. */
export function useSettings(
  backend: BackendAdapter,
  { onClose }: { onClose(): void },
): SettingsEditor {
  const [state, dispatch] = useReducer(reduce, initialState)

  const [attempt, nextAttempt] = useReducer((count: number) => count + 1, 0)
  useEffect(() => {
    let active = true
    backend.getSettings().then(
      (settings) => {
        if (active) dispatch({ type: 'loaded', settings })
      },
      (reason: unknown) => {
        if (active) dispatch({ type: 'load_failed', failure: explain(reason, loadErrorText) })
      },
    )
    return () => {
      active = false
    }
  }, [backend, attempt])

  return {
    ...state,
    retry() {
      dispatch({ type: 'retry' })
      nextAttempt()
    },
    dismiss: onClose,
  }
}

const loadErrorText = (error: Parameters<typeof settingsErrorText>[0]) =>
  settingsErrorText(error, text['error.settings.loadUnknown'])
