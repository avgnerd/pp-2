import {
  type ReactNode,
  type Ref,
  type RefObject,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useRef,
} from 'react'
import type { ClearanceState } from './backend'
import { compactPrimaryButton, compactSecondaryButton } from './buttons'
import { CloseIcon } from './CloseIcon'
import { FailureCallout } from './ErrorDetails'
import { explain, type Failure } from './failure'
import { isComposing, isJumpToInput } from './keyboard'
import { clearanceCheckErrorText, text } from './text'
import { type Clearance, isUnderway, type WindowOpener } from './useClearance'

/**
 * 헤더의 `보안 인증` 배지와, 배지가 여는 팝오버. 팝오버는 비모달이며 가장
 * 가까운 `relative` 조상의 아래쪽에 붙는다.
 */
export function ClearanceBadge({
  clearance,
  disabled,
}: {
  clearance: Clearance
  disabled: boolean
}) {
  const badge = useRef<HTMLButtonElement>(null)
  const { state } = clearance.status
  const open = clearance.popover !== 'closed'

  return (
    <>
      <button
        ref={badge}
        type="button"
        aria-expanded={open}
        aria-controls="clearance-popover"
        aria-label={state === 'verifying' ? text['clearance.badge.verifyingAria'] : undefined}
        disabled={disabled}
        onClick={clearance.toggle}
        className={`group inline-flex h-7 shrink-0 items-center gap-1.5 rounded-md border px-2.5 text-meta whitespace-nowrap transition-colors duration-(--duration-fast) disabled:pointer-events-none disabled:border-divider disabled:bg-disabled disabled:text-disabled-text ${badgeColors[state]}`}
      >
        <ClearanceIcon name={state} />
        {text[`clearance.badge.${state}`]}
      </button>
      {open && <Popover clearance={clearance} badge={badge} />}
    </>
  )
}

const badgeColors: Record<ClearanceState, string> = {
  idle: 'border-control bg-card font-medium text-primary hover:bg-hover',
  required: 'border-warn-border bg-warn font-semibold text-warn-text hover:bg-warn-hover',
  verifying: 'border-accent bg-active font-semibold text-active-text hover:bg-active-hover',
  checking: 'border-accent bg-active font-semibold text-active-text hover:bg-active-hover',
  ready: 'border-done-border bg-done font-semibold text-done-text hover:bg-done-hover',
  failed: 'border-failed-border bg-failed font-semibold text-failed-text hover:bg-danger-hover',
}

const shield = 'M7 1.2 2.2 3v3.6c0 3 2 5.2 4.8 6.2 2.8-1 4.8-3.2 4.8-6.2V3z'
const icons = {
  idle: shield,
  required: 'M7 1.7 1.1 12.2h11.8zM7 5.5v3M7 10.2v.3',
  verifying: 'M5.5 2.5h-3v9h9v-3M8 1.8h4.2V6M12 2 6.5 7.5',
  ready: `${shield}M4.8 6.9l1.6 1.6 2.9-3.1`,
  failed: 'M12.5 7a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0zM5 5l4 4M9 5 5 9',
  networkBlocked: 'M6 4 7.6 2.4a2.8 2.8 0 0 1 4 4L10 8M8 10l-1.6 1.6a2.8 2.8 0 0 1-4-4L4 6M2 2l10 10',
  rateLimited: 'M12.5 7a5.5 5.5 0 1 1-11 0 5.5 5.5 0 0 1 11 0zM7 4v3l2 1.2',
} satisfies Record<
  Exclude<ClearanceState, 'checking'> | 'networkBlocked' | 'rateLimited',
  string
>

/** 인증 상태나, 요청들이 기다리는 이유를 나타내는 아이콘. 색은 둘레의 글을 따른다. */
export function ClearanceIcon({ name }: { name: keyof typeof icons | 'checking' }) {
  if (name === 'checking') return <span aria-hidden="true" className="spinner block" />
  return (
    <svg
      aria-hidden="true"
      width="14"
      height="14"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.3"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={name === 'idle' ? 'text-secondary group-disabled:text-disabled-text' : undefined}
    >
      <path d={icons[name]} />
    </svg>
  )
}

function Popover({
  clearance,
  badge,
}: {
  clearance: Clearance
  badge: RefObject<HTMLButtonElement | null>
}) {
  const popover = useRef<HTMLElement>(null)
  const { status } = clearance
  const refusal = clearance.refusal?.from === 'popover' ? clearance.refusal : null
  const checkFailure = status.state === 'failed' ? explainCheck(status.error) : null
  const takesFocus = clearance.popover === 'opened_by_user'

  useLayoutEffect(() => {
    if (takesFocus) popover.current!.focus()
  }, [takesFocus])

  // 어떻게 닫히든 안에 있던 초점이 사라지지 않게 한다. 제거되기 직전에 실행된다.
  useLayoutEffect(() => {
    const element = popover.current!
    const opener = badge.current
    return () => {
      if (element.contains(document.activeElement)) opener?.focus()
    }
  }, [badge])

  const handleKey = useEffectEvent((event: KeyboardEvent) => {
    if (isComposing(event)) return
    if (event.key === 'Escape' || isJumpToInput(event)) clearance.close()
  })
  const handlePress = useEffectEvent(({ target }: PointerEvent) => {
    const inside = [popover.current, badge.current].some((element) =>
      element?.contains(target as Node),
    )
    if (!inside) clearance.close()
  })
  useEffect(() => {
    window.addEventListener('keydown', handleKey)
    window.addEventListener('pointerdown', handlePress)
    return () => {
      window.removeEventListener('keydown', handleKey)
      window.removeEventListener('pointerdown', handlePress)
    }
  }, [])

  // 화면 읽기 프로그램에는 한국어 문구만 연결한다.
  const descriptions = [
    checkFailure && 'clearance-popover-check-error',
    'clearance-popover-desc',
    refusal && 'clearance-popover-open-error',
  ]

  return (
    <section
      ref={popover}
      id="clearance-popover"
      role="region"
      aria-labelledby="clearance-popover-title"
      aria-describedby={descriptions.filter(Boolean).join(' ')}
      tabIndex={-1}
      className="clearance-popover absolute top-[calc(100%+6px)] right-4 z-30 max-h-[calc(100vh-60px)] w-[min(360px,calc(100vw-32px))] overflow-y-auto rounded-lg border border-divider bg-card px-4 pt-3 pb-3.5 shadow-dialog"
    >
      <div className="flex items-center justify-between gap-2">
        <h2 id="clearance-popover-title" className="text-row-title">
          {text[`clearance.title.${status.state}`]}
        </h2>
        <button
          type="button"
          aria-label={text['clearance.closeAria']}
          title={text['clearance.closeAria']}
          onClick={clearance.close}
          className="flex size-6 shrink-0 items-center justify-center rounded-md text-secondary hover:bg-hover"
        >
          <CloseIcon />
        </button>
      </div>
      <div className="mt-2 space-y-2 text-meta text-secondary">
        {checkFailure && (
          // 공유 알림 영역이 이미 읽었으므로 `alert`가 아니다.
          <FailureCallout id="clearance-popover-check-error" failure={checkFailure} />
        )}
        <div id="clearance-popover-desc" className="space-y-2">
          <Explanation state={status.state} />
        </div>
        {refusal && (
          <FailureCallout
            id="clearance-popover-open-error"
            failure={refusal.failure}
            alertId={refusal.id}
          />
        )}
      </div>
      <div className="mt-3 flex justify-end">
        <OpenWindowButton clearance={clearance} from="popover" />
      </div>
    </section>
  )
}

/** 인증 결과를 확인하지 못한 이유. */
export function explainCheck(error: Clearance['status']['error']): Failure {
  if (error) return explain(error, clearanceCheckErrorText)
  return { message: clearanceCheckErrorText(undefined), technicalDetail: null, path: null }
}

function Explanation({ state }: { state: ClearanceState }): ReactNode {
  switch (state) {
    case 'verifying':
      return (
        <>
          <p>{text['clearance.body.verifying']}</p>
          <p className="text-muted">{text['clearance.body.verifyingHint']}</p>
        </>
      )
    case 'failed':
      return <p>{text['clearance.body.failedNext']}</p>
    default:
      return <p>{text[`clearance.body.${state}`]}</p>
  }
}

const actions = {
  idle: 'clearance.action.open',
  required: 'clearance.action.open',
  verifying: 'clearance.action.focus',
  checking: 'clearance.action.checking',
  ready: 'clearance.action.open',
  failed: 'clearance.action.reopen',
} as const satisfies Record<ClearanceState, keyof typeof text>

/** 바쁜 동안에도 초점을 잃지 않도록 `disabled` 대신 `aria-disabled`를 쓴다. */
export function OpenWindowButton({
  ref,
  clearance,
  from,
  rejected,
}: {
  ref?: Ref<HTMLButtonElement>
  clearance: Clearance
  from: WindowOpener
  /** 사이트가 마친 인증을 받아들이지 않았다. */
  rejected?: boolean
}) {
  const {
    status: { state },
    opening,
  } = clearance
  const busy = opening || state === 'checking'
  const optional = from === 'popover' && (state === 'idle' || state === 'ready')
  const action = rejected && !isUnderway(state) ? 'clearance.action.reopen' : actions[state]

  return (
    <button
      ref={ref}
      type="button"
      aria-disabled={busy || undefined}
      aria-busy={busy || undefined}
      onClick={() => clearance.openWindow(from)}
      className={optional ? compactSecondaryButton : compactPrimaryButton}
    >
      {busy && <span aria-hidden="true" className="spinner" />}
      {text[opening ? 'clearance.action.opening' : action]}
    </button>
  )
}
