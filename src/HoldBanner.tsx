import { useRef } from 'react'
import type { ClearanceState, QueueHold } from './backend'
import { ClearanceIcon, OpenWindowButton } from './ClearanceBadge'
import { DismissButton, FailureCallout } from './ErrorDetails'
import { useFocusLoss } from './focus'
import { bar, column } from './layout'
import { text } from './text'
import type { Clearance } from './useClearance'

const tones = {
  warn: { banner: 'border-warn-border bg-warn', title: 'text-warn-text' },
  active: { banner: 'border-accent bg-active', title: 'text-active-text' },
  failed: { banner: 'border-failed-border bg-failed', title: 'text-failed-text' },
}

const looks = {
  clearance: { icon: 'required', tone: tones.warn },
  clearanceVerifying: { icon: 'verifying', tone: tones.active },
  clearanceChecking: { icon: 'checking', tone: tones.active },
  clearanceFailed: { icon: 'failed', tone: tones.failed },
  clearanceRejected: { icon: 'failed', tone: tones.failed },
  network: { icon: 'networkBlocked', tone: tones.warn },
} as const

function lookOf(hold: QueueHold, state: ClearanceState): keyof typeof looks {
  if (hold.kind === 'networkBlocked') return 'network'
  if (state === 'verifying') return 'clearanceVerifying'
  if (state === 'checking') return 'clearanceChecking'
  if (hold.rejected) return 'clearanceRejected'
  return state === 'failed' ? 'clearanceFailed' : 'clearance'
}

/** 보류를 보여 주는 모양. `look`은 문구의 키에 들어간다. */
export function holdNotice(hold: QueueHold, state: ClearanceState) {
  const look = lookOf(hold, state)
  return { look, ...looks[look] }
}

/**
 * 작업들이 왜 기다리는지와, 사용자가 할 수 있는 일. 걸리고 풀리는 것은 공유 알림
 * 영역이 읽는다. 종류가 바뀌면 `key`를 바꿔 새로 그려야 버튼의 초점이 옮겨진다.
 */
export function HoldBanner({
  hold,
  clearance,
  onFocusLost,
}: {
  hold: QueueHold
  clearance: Clearance
  /** 초점을 안에 둔 채 사라진다. */
  onFocusLost(): void
}) {
  const banner = useRef<HTMLElement>(null)
  const action = useRef<HTMLButtonElement>(null)
  useFocusLoss(banner, onFocusLost)
  const { look, icon, tone } = holdNotice(hold, clearance.status.state)
  const refusal = clearance.refusal?.from === 'banner' ? clearance.refusal : null

  return (
    <section
      ref={banner}
      id="queue-hold-banner"
      role="region"
      aria-labelledby="queue-hold-title"
      className={`hold-banner ${bar} ${tone.banner}`}
    >
      <div className={`${column} px-4 py-2`}>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
          <div className="flex min-w-0 flex-[1_1_260px] items-start gap-2">
            <span className={`mt-0.5 shrink-0 ${tone.title}`}>
              <ClearanceIcon name={icon} />
            </span>
            <div className="min-w-0 flex-1 text-meta">
              <h2 id="queue-hold-title" className={`font-semibold ${tone.title}`}>
                {text[`hold.${look}.title`]}
              </h2>
              <p className="text-secondary">{text[`hold.${look}.body`]}</p>
            </div>
          </div>
          {hold.kind === 'clearanceRequired' && (
            <div className="ml-auto shrink-0">
              <OpenWindowButton
                ref={action}
                clearance={clearance}
                from="banner"
                rejected={hold.rejected}
              />
            </div>
          )}
        </div>
        {refusal && (
          <div className="mt-2">
            <FailureCallout
              id="queue-hold-open-error"
              failure={refusal.failure}
              alertId={refusal.id}
            >
              <DismissButton
                label={text['action.errorDismissAria']}
                onDismiss={clearance.dismissRefusal}
                onFocusLost={() => action.current?.focus()}
              />
            </FailureCallout>
          </div>
        )}
      </div>
    </section>
  )
}
