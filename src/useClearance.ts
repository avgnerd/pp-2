import {
  useCallback,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useReducer,
  useRef,
} from 'react'
import type { BackendAdapter, ClearanceState, ClearanceStatus } from './backend'
import { explain, type Failure } from './failure'
import { clearanceCheckErrorText, clearanceOpenErrorText, text } from './text'

/** 인증 창을 여는 버튼이 있는 곳. 대화상자 안의 보류 안내는 배너를 대신한다. */
export type WindowOpener = 'popover' | 'banner'

interface State {
  status: Pick<ClearanceStatus, 'state' | 'error'>
  popover: 'closed' | 'opened_by_user' | 'opened_by_app'
  /** 인증 창을 열어 달라는 요청에 아직 답이 없다. */
  opening: boolean
  /**
   * 인증 창을 열지 못한 이유. 인증 상태와는 별개이고, `from` 한 곳에만 보인다.
   * `id`는 같은 오류가 되풀이돼도 다시 읽게 한다.
   */
  refusal: { failure: Failure; from: WindowOpener; id: number } | null
  refusalCount: number
}

type Action =
  | { type: 'changed'; status: ClearanceStatus; reveal: boolean }
  | { type: 'toggle' }
  | { type: 'close' }
  | { type: 'open_window' }
  | { type: 'window_opened' }
  /** `failure`가 없으면 다른 곳에서 이미 알렸다. */
  | { type: 'window_refused'; failure: Failure | null; from: WindowOpener }
  | { type: 'dismiss_refusal'; from: WindowOpener }

const initialState: State = {
  status: { state: 'idle' },
  popover: 'closed',
  opening: false,
  refusal: null,
  refusalCount: 0,
}

function reduce(state: State, action: Action): State {
  switch (action.type) {
    case 'changed': {
      const { status, reveal } = action
      const refuted = isUnderway(status.state) || status.state === 'ready'
      return {
        ...(reveal ? reopen(state) : state),
        status,
        refusal: refuted ? null : state.refusal,
      }
    }
    case 'toggle':
      return state.popover === 'closed' ? { ...state, popover: 'opened_by_user' } : close(state)
    case 'close':
      return close(state)
    case 'open_window':
      return { ...state, opening: true, refusal: null }
    case 'window_opened':
      return { ...state, opening: false }
    case 'window_refused':
      if (!action.failure) return { ...state, opening: false }
      return {
        ...(action.from === 'popover' ? reopen(state) : state),
        opening: false,
        refusal: { failure: action.failure, from: action.from, id: state.refusalCount + 1 },
        refusalCount: state.refusalCount + 1,
      }
    case 'dismiss_refusal':
      return dismissRefusal(state, action.from)
  }
}

function close(state: State): State {
  return dismissRefusal({ ...state, popover: 'closed' }, 'popover')
}

function dismissRefusal(state: State, from: WindowOpener): State {
  return state.refusal?.from === from ? { ...state, refusal: null } : state
}

function reopen(state: State): State {
  return state.popover === 'closed' ? { ...state, popover: 'opened_by_app' } : state
}

/** 사용자가 시작한 인증이 아직 끝나지 않았다. */
export const isUnderway = (state: ClearanceState) => state === 'verifying' || state === 'checking'

/**
 * 화면을 보지 않는 사용자에게 알릴 변화. 나머지는 다른 곳에서 읽거나 소음이다.
 * `resuming`이면 인증을 마친 것은 보류가 풀렸다는 소식이 알린다.
 */
function newsOf(
  before: ClearanceState,
  { state, error }: ClearanceStatus,
  resuming: boolean,
): string | null {
  if (state === before) return null
  if (state === 'ready') return resuming ? null : text['sr.clearanceReady']
  if (state === 'failed') return text['sr.clearanceFailed'](clearanceCheckErrorText(error))
  // 그 밖의 `required`는 보류가 걸렸다는 소식이 이미 알린다.
  if (state === 'required' && isUnderway(before)) return text['sr.clearanceIncomplete']
  return null
}

export interface Clearance extends State {
  /** 팝오버를 여닫는다. 상태를 듣지 못하고 있었으면 다시 연결해 본다. */
  toggle(): void
  close(): void
  /** 인증 창을 열거나 앞으로 가져온다. 답을 기다리거나 확인하는 동안에는 무시한다. */
  openWindow(from: WindowOpener): void
  /** 배너에 보이는 거부 이유를 지운다. 팝오버의 것은 `close`가 지운다. */
  dismissRefusal(): void
  /**
   * 대화상자가 열린 동안 팝오버를 닫아 두고 소식을 미룬다. `resumeNews`가
   * 그중 마지막 하나를, 아직 유효하면 알린다.
   */
  pauseNews(): void
  resumeNews(): void
}

/** **Clearance Session**의 상태와, 그것을 설명하는 팝오버. */
export function useClearance(
  backend: BackendAdapter,
  {
    connected,
    required,
    held,
    heldInDialog,
    tell,
  }: {
    /** 백엔드와 연결되었다. 그 전에는 상태를 읽지 않는다. */
    connected: boolean
    /** 대기열이 보안 인증을 기다린다. */
    required: boolean
    /** 그 보류의 배너나, 대화상자 안의 안내가 보인다. */
    held: boolean
    /** 안내가 대화상자 안에 있다. 그동안에는 소식을 미루지 않는다. */
    heldInDialog: boolean
    /** 화면 읽기 프로그램으로 알린다. */
    tell(message: string): void
  },
): Clearance {
  const [state, dispatch] = useReducer(reduce, initialState)
  /** 받은 것 중 가장 새로운 상태. 한 렌더 안에 여러 번 바뀔 수 있다. */
  const latest = useRef<ClearanceStatus | null>(null)
  const paused = useRef(false)
  /**
   * 미뤄 둔 소식. `about`은 소식을 만든 상태이고, 그 상태가 지나면 소식도
   * 지난 것이 된다. `null`이면 상태와 관계없이 유효하다.
   */
  const postponed = useRef<{ message: string; about: ClearanceState | null } | null>(null)

  const receive = useEffectEvent((status: ClearanceStatus, isNews: boolean) => {
    if (latest.current && status.revision <= latest.current.revision) return
    const before = latest.current?.state ?? 'idle'
    latest.current = status
    const resuming = isHeld.current || lifted.current
    if (status.state !== 'checking') lifted.current = false
    const finished = isUnderway(before) && (status.state === 'ready' || status.state === 'failed')
    dispatch({ type: 'changed', status, reveal: isNews && finished && !paused.current && !resuming })
    const message = isNews && newsOf(before, status, resuming)
    if (!message) return
    if (isDeferring()) postponed.current = { message, about: status.state }
    else tell(message)
  })

  const isHeld = useRef(held)
  const isHeldInDialog = useRef(heldInDialog)
  const isDeferring = () => paused.current && !isHeldInDialog.current
  /** 보류가 먼저 풀려, 곧 올 `ready`는 이미 알린 소식이다. */
  const lifted = useRef(false)
  useLayoutEffect(() => {
    if (isHeld.current && !held) {
      lifted.current = !required && latest.current?.state !== 'ready'
      dispatch({ type: 'dismiss_refusal', from: 'banner' })
    }
    isHeld.current = held
    isHeldInDialog.current = heldInDialog
  }, [held, heldInDialog, required])

  /** 구독이나 첫 조회 중 실패한 것을 다시 시도한다. 없으면 아무 일도 하지 않는다. */
  const retry = useRef<(() => void) | null>(null)

  useEffect(() => {
    if (!connected) return
    let active = true
    let stopListening: (() => void) | undefined
    /** 구독했고, 그 뒤의 상태도 읽었다. */
    let following = false

    // 인증 상태를 몰라도 다운로드는 할 수 있으므로, 실패를 따로 알리지 않는다.
    async function connect() {
      if (!active || following) return
      try {
        // 듣기 전에 보낸 이벤트는 사라지므로 먼저 듣는다.
        if (!stopListening) {
          const stop = await backend.onClearanceChanged((status) => {
            if (active) receive(status, true)
          })
          if (!active) return stop()
          stopListening = stop
        }
      } catch {}
      if (!active) return
      try {
        const status = await backend.getClearanceStatus()
        if (!active) return
        receive(status, false)
        following = stopListening !== undefined
      } catch {}
    }
    // 한 번에 하나씩 이어서 시도하므로 구독이 겹치지 않고, 시도 중의 요청도 남는다.
    let attempts = connect()
    retry.current = () => {
      attempts = attempts.then(connect)
    }

    return () => {
      active = false
      retry.current = null
      stopListening?.()
    }
  }, [backend, connected])

  const close = useCallback(() => dispatch({ type: 'close' }), [])

  return {
    ...state,
    toggle() {
      dispatch({ type: 'toggle' })
      retry.current?.()
    },
    close,
    dismissRefusal: () => dispatch({ type: 'dismiss_refusal', from: 'banner' }),
    async openWindow(from) {
      if (state.opening || state.status.state === 'checking') return
      dispatch({ type: 'open_window' })
      try {
        await backend.openClearanceWindow()
        dispatch({ type: 'window_opened' })
      } catch (reason) {
        const failure = explain(reason, clearanceOpenErrorText)
        if (isDeferring()) {
          const message = text['sr.clearanceOpenFailed'](failure.message)
          postponed.current = { message, about: null }
        }
        dispatch({
          type: 'window_refused',
          failure: isDeferring() ? null : failure,
          // 배너가 사라졌으면 팝오버가 대신 알린다.
          from: isHeld.current ? from : 'popover',
        })
      }
    },
    pauseNews() {
      paused.current = true
      close()
    },
    resumeNews() {
      paused.current = false
      const news = postponed.current
      postponed.current = null
      if (news && (news.about === null || news.about === latest.current?.state)) tell(news.message)
    },
  }
}
