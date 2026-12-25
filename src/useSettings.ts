import { useEffect, useReducer } from 'react'
import type { BackendAdapter, EngineError, Settings } from './backend'
import { explain, type Failure } from './failure'
import { settingsErrorText, text } from './text'

type Phase =
  | 'loading'
  | 'load_error'
  | 'retrying'
  | 'ready'
  | 'picking'
  | 'saving'
  | 'confirming_discard'

/** Where the keyboard focus belongs after a change of phase. */
export type FocusTarget = 'dialog' | 'retry' | 'downloadRoot' | 'browse' | 'keepEditing'

interface State {
  phase: Phase
  /** What the backend has. */
  saved: Settings
  /** The text in the download root field. */
  downloadRoot: string
  failure: Failure | null
  /** The failure is about the text in the field. */
  refused: boolean
  /** Counts failures, so that repeating one is announced again. */
  failureId: number
  /** A new object each time the focus has to move. */
  focus: { target: FocusTarget; caretAtEnd?: boolean }
}

type Action =
  | { type: 'loaded'; settings: Settings }
  | { type: 'load_failed'; failure: Failure }
  | { type: 'retry' }
  | { type: 'edited'; downloadRoot: string }
  | { type: 'pick' }
  | { type: 'picked'; folder: string | null }
  | { type: 'pick_failed'; failure: Failure }
  | { type: 'save' }
  | { type: 'save_refused'; failure: Failure }
  | { type: 'confirm_discard' }
  | { type: 'keep_editing' }

const initialState: State = {
  phase: 'loading',
  saved: { downloadRoot: '' },
  downloadRoot: '',
  failure: null,
  refused: false,
  failureId: 0,
  focus: { target: 'dialog' },
}

function reduce(state: State, action: Action): State {
  switch (action.type) {
    case 'loaded':
      return {
        ...edit(state, action.settings.downloadRoot),
        saved: action.settings,
        focus: { target: 'downloadRoot' },
      }
    case 'load_failed':
      return { ...fail(state, action.failure), phase: 'load_error', focus: { target: 'retry' } }
    case 'retry':
      return { ...state, phase: 'retrying', focus: { target: 'dialog' } }
    case 'edited':
      return edit(state, action.downloadRoot)
    case 'pick':
      // The button that was pressed is disabled now and would drop the focus.
      return { ...state, phase: 'picking', focus: { target: 'dialog' } }
    case 'picked':
      if (action.folder === null) return { ...state, phase: 'ready', focus: { target: 'browse' } }
      // The end of a long path says most about it.
      return { ...edit(state, action.folder), focus: { target: 'downloadRoot', caretAtEnd: true } }
    case 'pick_failed':
      return { ...fail(state, action.failure), focus: { target: 'downloadRoot' } }
    case 'save':
      return {
        ...edit(state, state.downloadRoot),
        phase: 'saving',
        focus: { target: 'downloadRoot' },
      }
    case 'save_refused':
      return { ...fail(state, action.failure), refused: true, focus: { target: 'downloadRoot' } }
    case 'confirm_discard':
      return { ...state, phase: 'confirming_discard', focus: { target: 'keepEditing' } }
    case 'keep_editing':
      return { ...state, phase: 'ready', focus: { target: 'downloadRoot' } }
  }
}

/** A changed path is no longer the one that was refused. */
function edit(state: State, downloadRoot: string): State {
  return { ...state, phase: 'ready', downloadRoot, failure: null, refused: false }
}

function fail(state: State, failure: Failure): State {
  return { ...state, phase: 'ready', failure, refused: false, failureId: state.failureId + 1 }
}

export interface SettingsEditor extends State {
  canSave: boolean
  /** Waiting for the folder picker or for the save, which cannot be abandoned. */
  busy: boolean
  retry(): void
  edit(downloadRoot: string): void
  pickFolder(): void
  save(): void
  /** Closes, or asks first if that would lose changes. Does nothing while `busy`. */
  dismiss(): void
  keepEditing(): void
  /** Closes and forgets the changes. */
  discard(): void
}

/** One visit to Settings, from loading them to closing the dialog. */
export function useSettings(
  backend: BackendAdapter,
  { onClose, onSaved }: { onClose(): void; onSaved(): void },
): SettingsEditor {
  const [state, dispatch] = useReducer(reduce, initialState)
  const downloadRoot = state.downloadRoot.trim()
  const busy = state.phase === 'picking' || state.phase === 'saving'
  const editing = state.phase === 'ready' || state.phase === 'confirming_discard'
  const dirty = editing && downloadRoot !== state.saved.downloadRoot
  const canSave = dirty && downloadRoot !== ''

  const [attempt, nextAttempt] = useReducer((count: number) => count + 1, 0)
  useEffect(() => {
    let active = true
    backend.getSettings().then(
      (settings) => {
        if (active) dispatch({ type: 'loaded', settings })
      },
      (reason: unknown) => {
        const failure = explain(reason, orElse(text['error.settings.loadUnknown']))
        if (active) dispatch({ type: 'load_failed', failure })
      },
    )
    return () => {
      active = false
    }
  }, [backend, attempt])

  return {
    ...state,
    canSave,
    busy,
    retry() {
      dispatch({ type: 'retry' })
      nextAttempt()
    },
    edit: (next) => dispatch({ type: 'edited', downloadRoot: next }),
    async pickFolder() {
      dispatch({ type: 'pick' })
      try {
        dispatch({ type: 'picked', folder: await backend.pickDownloadRoot() })
      } catch (reason) {
        const message = text['settings.picker.failed']
        dispatch({ type: 'pick_failed', failure: { ...explain(reason, () => message), message } })
      }
    },
    async save() {
      if (!canSave) return
      dispatch({ type: 'save' })
      try {
        await backend.updateSettings({ downloadRoot })
      } catch (reason) {
        const failure = explain(reason, orElse(text['error.settings.saveUnknown']))
        return dispatch({ type: 'save_refused', failure })
      }
      onSaved()
    },
    dismiss() {
      if (busy) return
      if (dirty) dispatch({ type: 'confirm_discard' })
      else onClose()
    },
    keepEditing: () => dispatch({ type: 'keep_editing' }),
    discard: onClose,
  }
}

const orElse = (fallback: string) => (error: EngineError) => settingsErrorText(error, fallback)
