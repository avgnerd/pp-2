import { useCallback, useEffect, useEffectEvent, useReducer, useRef } from 'react'
import type { BackendAdapter, ClearanceState, ClearanceStatus } from './backend'
import { explain, type Failure } from './failure'
import { clearanceCheckErrorText, clearanceOpenErrorText, text } from './text'

interface State {
  status: Pick<ClearanceStatus, 'state' | 'error'>
  popover: 'closed' | 'opened_by_user' | 'opened_by_app'
  /** 인증 창을 열어 달라는 요청에 아직 답이 없다. */
  opening: boolean
  /** 인증 창을 열지 못한 이유. 인증 상태와는 별개다. */
  openFailure: Failure | null
  /** 거부된 횟수. 같은 오류가 되풀이돼도 다시 읽게 한다. */
  openFailureId: number
}

type Action =
  | { type: 'changed'; status: ClearanceStatus; reveal: boolean }
  | { type: 'toggle' }
  | { type: 'close' }
  | { type: 'open_window' }
  | { type: 'window_opened' }
  /** `failure`가 없으면 다른 곳에서 이미 알렸다. */
  | { type: 'window_refused'; failure: Failure | null }

const initialState: State = {
  status: { state: 'idle' },
  popover: 'closed',
  opening: false,
  openFailure: null,
  openFailureId: 0,
}

function reduce(state: State, action: Action): State {
  switch (action.type) {
    case 'changed': {
      const { status, reveal } = action
      const refuted = isUnderway(status.state) || status.state === 'ready'
      return {
        ...(reveal ? reopen(state) : state),
        status,
        openFailure: refuted ? null : state.openFailure,
      }
    }
    case 'toggle':
      return state.popover === 'closed' ? { ...state, popover: 'opened_by_user' } : close(state)
    case 'close':
      return close(state)
    case 'open_window':
      return { ...state, opening: true, openFailure: null }
    case 'window_opened':
      return { ...state, opening: false }
    case 'window_refused':
      if (!action.failure) return { ...state, opening: false }
      return {
        ...reopen(state),
        opening: false,
        openFailure: action.failure,
        openFailureId: state.openFailureId + 1,
      }
  }
}

function close(state: State): State {
  return { ...state, popover: 'closed', openFailure: null }
}

function reopen(state: State): State {
  return state.popover === 'closed' ? { ...state, popover: 'opened_by_app' } : state
}

/** 사용자가 시작한 인증이 아직 끝나지 않았다. */
const isUnderway = (state: ClearanceState) => state === 'verifying' || state === 'checking'

/** 화면을 보지 않는 사용자에게 알릴 변화. 나머지는 다른 곳에서 읽거나 소음이다. */
function newsOf(before: ClearanceState, { state, error }: ClearanceStatus): string | null {
  if (state === before) return null
  if (state === 'ready') return text['sr.clearanceReady']
  if (state === 'failed') return text['sr.clearanceFailed'](clearanceCheckErrorText(error))
  // 그 밖의 `required`는 실패한 다운로드 작업이 이미 알린다.
  if (state === 'required' && isUnderway(before)) return text['sr.clearanceIncomplete']
  return null
}

export interface Clearance extends State {
  /** 팝오버를 여닫는다. 상태를 듣지 못하고 있었으면 다시 연결해 본다. */
  toggle(): void
  close(): void
  /** 인증 창을 열거나 앞으로 가져온다. 답을 기다리거나 확인하는 동안에는 무시한다. */
  openWindow(): void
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
    tell,
  }: {
    /** 백엔드와 연결되었다. 그 전에는 상태를 읽지 않는다. */
    connected: boolean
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
    const finished = isUnderway(before) && (status.state === 'ready' || status.state === 'failed')
    dispatch({ type: 'changed', status, reveal: isNews && finished && !paused.current })
    const message = isNews && newsOf(before, status)
    if (!message) return
    if (paused.current) postponed.current = { message, about: status.state }
    else tell(message)
  })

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
    async openWindow() {
      if (state.opening || state.status.state === 'checking') return
      dispatch({ type: 'open_window' })
      try {
        await backend.openClearanceWindow()
        dispatch({ type: 'window_opened' })
      } catch (reason) {
        const failure = explain(reason, clearanceOpenErrorText)
        if (paused.current) {
          const message = text['sr.clearanceOpenFailed'](failure.message)
          postponed.current = { message, about: null }
        }
        dispatch({ type: 'window_refused', failure: paused.current ? null : failure })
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
