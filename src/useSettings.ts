import { useEffect, useEffectEvent, useReducer, useRef } from 'react'
import {
  type BackendAdapter,
  type ConcurrencyLimit,
  type EngineError,
  isEngineError,
  type OutputMode,
  type ProxyMode,
  type Settings,
} from './backend'
import { explain, type Failure } from './failure'
import {
  concurrencyErrors,
  downloadRootErrors,
  outputTemplateErrors,
  proxyAddressErrors,
  settingsErrorText,
  storageErrorText,
  text,
} from './text'

type Phase =
  | 'loading'
  | 'load_error'
  | 'retrying'
  | 'ready'
  | 'picking'
  | 'saving'
  | 'confirming_discard'

/** Where the keyboard focus belongs after a change of phase. */
export type FocusTarget =
  | 'dialog'
  | 'retry'
  | 'downloadRoot'
  | 'browse'
  | 'outputTemplate'
  | 'save'
  | 'keepEditing'
  | 'resetHistory'
  | 'listingBatchPages'
  | 'proxyAddress'
  | ConcurrencyLimit

/** **Completed History**를 지우는 일이 어디까지 왔는지. `phase`와 따로 움직인다. */
type HistoryReset = 'idle' | 'confirming' | 'resetting' | 'done'

/** 엔진이 값을 거부한 항목. */
type RefusedField =
  | 'downloadRoot'
  | 'outputTemplate'
  | 'listingBatchPages'
  | 'proxyAddress'
  | ConcurrencyLimit

/** 무엇이 실패했는지. */
type FailureSource = 'load' | 'picker' | RefusedField | 'save'

/**
 * 엔진이 마지막으로 답한 예시 작품의 경로와 그때의 저장 형식, 또는 만들지 못한
 * 이유.
 */
type Preview =
  | { path: string; outputMode: OutputMode }
  | { failure: Failure; refused: RefusedField | null }

/** 입력이 이만큼 멈추면 미리보기를 요청하고, 답이 이만큼 늦으면 계산 중이라고 알린다. */
const previewDelay = 150

interface State {
  phase: Phase
  /** What the backend has. */
  saved: Settings
  /** The text in the download root field. */
  downloadRoot: string
  /** 이름 규칙 입력란의 글. */
  outputTemplate: string
  /** 고른 저장 형식. */
  outputMode: OutputMode
  /** 체크 상자의 상태. */
  metadataSidecars: boolean
  /** 고른 동시 다운로드 값. */
  limits: Record<ConcurrencyLimit, number>
  /** 고른 한 번에 불러올 페이지 수. */
  listingBatchPages: number
  /** 고른 프록시 연결 방식. */
  proxyMode: ProxyMode
  /** 프록시 주소 입력란의 글. 입력란이 없는 방식을 고른 동안에도 남겨 둔다. */
  proxyAddress: string
  /** 새 답이 올 때까지 앞의 답을 둔다. */
  preview: Preview | null
  /** 지금 기다리는 요청의 답이 늦는다. */
  previewSlow: boolean
  /** 마지막으로 바꾼 것이 타이핑이면 참. 미리보기를 요청하기 전에 잠깐 기다린다. */
  typing: boolean
  failure: (Failure & { source: FailureSource }) | null
  history: HistoryReset
  /** `id`는 실패를 세어, 같은 실패도 다시 알리게 한다. */
  historyFailure: { failure: Failure; id: number } | null
  /** Counts failures, so that repeating one is announced again. */
  failureId: number
  /** A new object each time the focus has to move. */
  focus: { target: FocusTarget; caret?: number }
}

type Action =
  | { type: 'loaded'; settings: Settings }
  | { type: 'load_failed'; failure: Failure }
  | { type: 'retry' }
  | { type: 'edited'; downloadRoot: string }
  | { type: 'template_changed'; outputTemplate: string; caret?: number }
  | { type: 'mode_changed'; outputMode: OutputMode }
  | { type: 'sidecars_changed'; metadataSidecars: boolean }
  | { type: 'limit_changed'; limit: ConcurrencyLimit; value: number }
  | { type: 'batch_pages_changed'; listingBatchPages: number }
  | { type: 'proxy_mode_changed'; proxyMode: ProxyMode }
  | { type: 'proxy_address_changed'; proxyAddress: string }
  | { type: 'pick' }
  | { type: 'picked'; folder: string | null }
  | { type: 'pick_failed'; failure: Failure }
  | { type: 'save' }
  | { type: 'save_refused'; failure: Failure; source: RefusedField | 'save' }
  | { type: 'preview_slow' }
  | { type: 'preview_dropped' }
  | { type: 'previewed'; preview: Preview }
  | { type: 'confirm_discard' }
  | { type: 'keep_editing' }
  | { type: 'ask_to_reset_history' }
  | { type: 'keep_history' }
  | { type: 'reset_history' }
  | { type: 'history_reset' }
  | { type: 'history_reset_refused'; failure: Failure; id: number }

const initialLimits: State['limits'] = {
  maxConcurrentJobs: 2,
  maxConcurrentSlidesPerJob: 4,
  maxConcurrentRequests: 8,
}

const initialState: State = {
  phase: 'loading',
  saved: {
    downloadRoot: '',
    outputTemplate: '',
    outputMode: 'folder',
    metadataSidecars: true,
    ...initialLimits,
    listingBatchPages: 10,
    proxy: { mode: 'system', address: '' },
  },
  downloadRoot: '',
  outputTemplate: '',
  outputMode: 'folder',
  metadataSidecars: true,
  limits: initialLimits,
  listingBatchPages: 10,
  proxyMode: 'system',
  proxyAddress: '',
  preview: null,
  previewSlow: false,
  typing: false,
  failure: null,
  history: 'idle',
  historyFailure: null,
  failureId: 0,
  focus: { target: 'dialog' },
}

function reduce(state: State, action: Action): State {
  switch (action.type) {
    case 'loaded':
      return {
        ...edit(state, action.settings.downloadRoot),
        outputTemplate: action.settings.outputTemplate,
        outputMode: action.settings.outputMode,
        metadataSidecars: action.settings.metadataSidecars,
        limits: {
          maxConcurrentJobs: action.settings.maxConcurrentJobs,
          maxConcurrentSlidesPerJob: action.settings.maxConcurrentSlidesPerJob,
          maxConcurrentRequests: action.settings.maxConcurrentRequests,
        },
        listingBatchPages: action.settings.listingBatchPages,
        proxyMode: action.settings.proxy.mode,
        proxyAddress: action.settings.proxy.address,
        saved: action.settings,
        focus: { target: 'downloadRoot' },
      }
    case 'load_failed':
      return {
        ...fail(state, action.failure, 'load'),
        phase: 'load_error',
        focus: { target: 'retry' },
      }
    case 'retry':
      return { ...state, phase: 'retrying', focus: { target: 'dialog' } }
    case 'edited':
      return {
        ...edit(state, action.downloadRoot),
        typing: true,
        // 프록시 주소의 오류는 프록시 설정을 고칠 때까지 남는다.
        failure: state.failure?.source === 'proxyAddress' ? state.failure : null,
      }
    case 'template_changed':
      return {
        ...state,
        phase: 'ready',
        outputTemplate: action.outputTemplate,
        typing: action.caret === undefined,
        failure: exceptTemplateFailure(state.failure),
        // 타이핑한 것이 아니면 초점이 누른 버튼에 있다.
        focus:
          action.caret === undefined
            ? state.focus
            : { target: 'outputTemplate', caret: action.caret },
      }
    case 'mode_changed':
      return {
        ...state,
        phase: 'ready',
        outputMode: action.outputMode,
        typing: false,
        // `.cbz`까지 붙인 길이가 달라지므로 이름 규칙의 오류도 다시 확인한다.
        failure: exceptTemplateFailure(state.failure),
      }
    case 'sidecars_changed':
      return {
        ...state,
        phase: 'ready',
        metadataSidecars: action.metadataSidecars,
        // 입력란 아래의 오류는 그 값을 고칠 때까지 남는다.
        failure: state.failure?.source === 'save' ? null : state.failure,
      }
    case 'limit_changed':
      return {
        ...state,
        phase: 'ready',
        limits: { ...state.limits, [action.limit]: action.value },
        failure: exceptLimitFailure(state.failure),
      }
    case 'batch_pages_changed':
      return {
        ...state,
        phase: 'ready',
        listingBatchPages: action.listingBatchPages,
        failure:
          state.failure?.source === 'save' || state.failure?.source === 'listingBatchPages'
            ? null
            : state.failure,
      }
    case 'proxy_mode_changed':
      return {
        ...state,
        phase: 'ready',
        proxyMode: action.proxyMode,
        failure: exceptProxyFailure(state.failure),
      }
    case 'proxy_address_changed':
      return {
        ...state,
        phase: 'ready',
        proxyAddress: action.proxyAddress,
        failure: exceptProxyFailure(state.failure),
      }
    case 'pick':
      // The button that was pressed is disabled now and would drop the focus.
      return { ...state, phase: 'picking', focus: { target: 'dialog' } }
    case 'picked':
      if (action.folder === null) return { ...state, phase: 'ready', focus: { target: 'browse' } }
      // The end of a long path says most about it.
      return {
        ...edit(state, action.folder),
        focus: { target: 'downloadRoot', caret: action.folder.length },
      }
    case 'pick_failed':
      return { ...fail(state, action.failure, 'picker'), focus: { target: 'downloadRoot' } }
    case 'save':
      return {
        ...edit(state, state.downloadRoot),
        phase: 'saving',
        history: 'idle',
        focus: { target: 'downloadRoot' },
      }
    case 'save_refused':
      return {
        ...fail(state, action.failure, action.source),
        focus: { target: action.source },
      }
    case 'preview_slow':
      return { ...state, previewSlow: true }
    case 'preview_dropped':
      return { ...state, previewSlow: false }
    case 'previewed':
      return { ...state, preview: action.preview, previewSlow: false }
    case 'confirm_discard':
      return {
        ...state,
        phase: 'confirming_discard',
        history: 'idle',
        focus: { target: 'keepEditing' },
      }
    case 'keep_editing':
      return { ...state, phase: 'ready', focus: { target: 'downloadRoot' } }
    case 'ask_to_reset_history':
      return { ...state, phase: 'ready', history: 'confirming', historyFailure: null }
    case 'keep_history':
      return { ...state, history: 'idle', focus: { target: 'resetHistory' } }
    case 'reset_history':
      return { ...state, history: 'resetting' }
    case 'history_reset':
      return { ...state, history: 'done', focus: { target: 'resetHistory' } }
    case 'history_reset_refused':
      return {
        ...state,
        history: 'idle',
        historyFailure: { failure: action.failure, id: action.id },
        focus: { target: 'resetHistory' },
      }
  }
}

/** A changed path is no longer the one that was refused. */
function edit(state: State, downloadRoot: string): State {
  return { ...state, phase: 'ready', downloadRoot, typing: false, failure: null }
}

/** 저장 폴더 아래의 오류는 경로를 고칠 때까지 남는다. */
function exceptTemplateFailure(failure: State['failure']): State['failure'] {
  return failure?.source === 'save' || failure?.source === 'outputTemplate' ? null : failure
}

/** 세 값의 오류는 한자리에 나오므로 어느 값을 고쳐도 지운다. */
function exceptLimitFailure(failure: State['failure']): State['failure'] {
  if (!failure || failure.source === 'save' || failure.source in initialLimits) return null
  return failure
}

function exceptProxyFailure(failure: State['failure']): State['failure'] {
  return failure?.source === 'save' || failure?.source === 'proxyAddress' ? null : failure
}

/** 프록시 주소를 직접 정하는 방식인지. */
export const usesProxyAddress = (mode: ProxyMode) => mode === 'http' || mode === 'socks5'

function fail(state: State, failure: Failure, source: FailureSource): State {
  return {
    ...state,
    phase: 'ready',
    failure: { ...failure, source },
    failureId: state.failureId + 1,
  }
}

export interface SettingsEditor extends State {
  canSave: boolean
  /** 폴더 선택, 저장, 완료 기록 초기화처럼 그만둘 수 없는 일을 기다린다. */
  busy: boolean
  retry(): void
  edit(downloadRoot: string): void
  /** `caret`은 타이핑이 아닌 변경에 주고, 입력란의 그 위치로 초점을 옮긴다. */
  editTemplate(outputTemplate: string, caret?: number): void
  setOutputMode(outputMode: OutputMode): void
  setMetadataSidecars(metadataSidecars: boolean): void
  setLimit(limit: ConcurrencyLimit, value: number): void
  setListingBatchPages(listingBatchPages: number): void
  setProxyMode(proxyMode: ProxyMode): void
  editProxyAddress(proxyAddress: string): void
  pickFolder(): void
  save(): void
  /** Closes, or asks first if that would lose changes. Does nothing while `busy`. */
  dismiss(): void
  keepEditing(): void
  /** Closes and forgets the changes. */
  discard(): void
  askToResetHistory(): void
  keepHistory(): void
  /** **Completed History**를 바로 지운다. 저장하지 않은 변경은 그대로 둔다. */
  resetHistory(): void
}

/** One visit to Settings, from loading them to closing the dialog. */
export function useSettings(
  backend: BackendAdapter,
  {
    onClose,
    onSaved,
    onHistoryReset,
  }: { onClose(): void; onSaved(): void; onHistoryReset(): void },
): SettingsEditor {
  const [state, dispatch] = useReducer(reduce, initialState)
  const downloadRoot = state.downloadRoot.trim()
  const outputTemplate = state.outputTemplate.trim()
  const resetting = state.history === 'resetting'
  const busy = state.phase === 'picking' || state.phase === 'saving' || resetting
  const editing = state.phase === 'ready' || state.phase === 'confirming_discard'
  const { saved, outputMode, metadataSidecars, limits, listingBatchPages, proxyMode } = state
  const needsProxyAddress = usesProxyAddress(proxyMode)
  const proxyAddress = needsProxyAddress ? state.proxyAddress.trim() : ''
  const draft: Settings = {
    downloadRoot,
    outputTemplate,
    outputMode,
    metadataSidecars,
    ...limits,
    listingBatchPages,
    proxy: { mode: proxyMode, address: proxyAddress },
  }
  const dirty =
    editing &&
    (downloadRoot !== saved.downloadRoot ||
      outputTemplate !== saved.outputTemplate ||
      outputMode !== saved.outputMode ||
      metadataSidecars !== saved.metadataSidecars ||
      limits.maxConcurrentJobs !== saved.maxConcurrentJobs ||
      limits.maxConcurrentSlidesPerJob !== saved.maxConcurrentSlidesPerJob ||
      limits.maxConcurrentRequests !== saved.maxConcurrentRequests ||
      listingBatchPages !== saved.listingBatchPages ||
      proxyMode !== saved.proxy.mode ||
      proxyAddress !== saved.proxy.address)
  const canSave =
    dirty &&
    !resetting &&
    downloadRoot !== '' &&
    outputTemplate !== '' &&
    (!needsProxyAddress || proxyAddress !== '')

  const historyFailures = useRef(0)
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

  const previewing = (editing || state.phase === 'picking') && downloadRoot !== ''
  const isTyping = useEffectEvent(() => state.typing)
  const requestPreview = useEffectEvent(() => backend.previewOutputPath(draft))
  useEffect(() => {
    if (!previewing) return
    let active = true
    let slow: ReturnType<typeof setTimeout> | undefined
    function settle(preview: Preview) {
      if (!active) return
      clearTimeout(slow)
      dispatch({ type: 'previewed', preview })
    }
    function request() {
      slow = setTimeout(() => dispatch({ type: 'preview_slow' }), previewDelay)
      requestPreview().then(
        (path) => settle({ path, outputMode }),
        (reason: unknown) =>
          settle({
            failure: explain(reason, orElse(text['error.settings.previewUnknown'])),
            refused: refusedField(reason),
          }),
      )
    }
    let pause: ReturnType<typeof setTimeout> | undefined
    if (isTyping()) pause = setTimeout(request, previewDelay)
    else request()
    return () => {
      active = false
      clearTimeout(pause)
      clearTimeout(slow)
      dispatch({ type: 'preview_dropped' })
    }
  }, [backend, previewing, downloadRoot, outputTemplate, outputMode])

  return {
    ...state,
    canSave,
    busy,
    retry() {
      dispatch({ type: 'retry' })
      nextAttempt()
    },
    edit: (next) => dispatch({ type: 'edited', downloadRoot: next }),
    editTemplate: (next, caret) =>
      dispatch({ type: 'template_changed', outputTemplate: next, caret }),
    setOutputMode: (next) => dispatch({ type: 'mode_changed', outputMode: next }),
    setMetadataSidecars: (next) => dispatch({ type: 'sidecars_changed', metadataSidecars: next }),
    setLimit: (limit, value) => dispatch({ type: 'limit_changed', limit, value }),
    setListingBatchPages: (next) =>
      dispatch({ type: 'batch_pages_changed', listingBatchPages: next }),
    setProxyMode: (next) => dispatch({ type: 'proxy_mode_changed', proxyMode: next }),
    editProxyAddress: (next) => dispatch({ type: 'proxy_address_changed', proxyAddress: next }),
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
        await backend.updateSettings(draft)
      } catch (reason) {
        const failure = explain(reason, orElse(text['error.settings.saveUnknown']))
        return dispatch({ type: 'save_refused', failure, source: refusedField(reason) ?? 'save' })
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
    askToResetHistory: () => dispatch({ type: 'ask_to_reset_history' }),
    keepHistory: () => dispatch({ type: 'keep_history' }),
    async resetHistory() {
      dispatch({ type: 'reset_history' })
      try {
        await backend.resetCompletedHistory()
      } catch (reason) {
        const failure = explain(reason, (error) => storageErrorText('historyReset', error))
        historyFailures.current += 1
        return dispatch({ type: 'history_reset_refused', failure, id: historyFailures.current })
      }
      dispatch({ type: 'history_reset' })
      onHistoryReset()
    },
  }
}

function refusedField(reason: unknown): RefusedField | null {
  if (!isEngineError(reason)) return null
  if (downloadRootErrors.has(reason.code)) return 'downloadRoot'
  if (outputTemplateErrors.has(reason.code)) return 'outputTemplate'
  if (reason.code === 'listing_batch_pages_out_of_range') return 'listingBatchPages'
  if (proxyAddressErrors.has(reason.code)) return 'proxyAddress'
  return concurrencyErrors.get(reason.code) ?? null
}

const orElse = (fallback: string) => (error: EngineError) => settingsErrorText(error, fallback)
