import {
  type RefObject,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useRef,
} from 'react'
import { rowButton, rowDangerButton } from './buttons'
import { CloseIcon } from './CloseIcon'
import { FailureCallout } from './ErrorDetails'
import { useFocusLoss } from './focus'
import { isComposing, isJumpToInput } from './keyboard'
import { commandText, text } from './text'
import type { JobControl } from './useJobControl'

/** 작업의 상태에 맞는 버튼들. */
export function JobActions({
  title,
  control,
  confirming,
  onMain,
  onCancel,
}: {
  title: string
  control: JobControl
  /** 취소해도 되는지 묻는 중이다. 묻지 않고 바로 취소하는 작업이면 없다. */
  confirming: boolean | undefined
  onMain(): void
  onCancel(): void
}) {
  const { main, cancellable, pending } = control
  if (!main) return null
  const cancelling = pending === 'cancel_job'
  // 이벤트가 응답보다 먼저 와 동작이 바뀌어도, 누른 자리에서 기다린다.
  const waiting = pending && !cancelling ? commandText[pending].pending : null

  return (
    <div className="ml-auto flex shrink-0 flex-wrap items-center gap-1.5">
      <ActionButton
        element={control.mainButton}
        title={title}
        label={waiting ?? commandText[main].label}
        busy={waiting !== null}
        // 그사이 실패했으면 사라진 `취소`의 초점을 넘겨받아야 한다.
        disabled={cancelling && cancellable}
        onPress={onMain}
        onFocusLost={() => control.loseFocus('main')}
      />
      {cancellable && (
        <ActionButton
          element={control.cancelButton}
          title={title}
          label={commandText.cancel_job[cancelling && !confirming ? 'pending' : 'label']}
          busy={cancelling && !confirming}
          disabled={waiting !== null || (cancelling && confirming)}
          expanded={confirming}
          onPress={onCancel}
          onFocusLost={() => control.loseFocus('main')}
        />
      )}
    </div>
  )
}

function ActionButton({
  element,
  title,
  label,
  busy,
  disabled,
  expanded,
  onPress,
  onFocusLost,
}: {
  element: RefObject<HTMLButtonElement | null>
  title: string
  label: string
  /** 누른 명령의 응답을 기다린다. 초점을 지키려고 `disabled`를 쓰지 않는다. */
  busy: boolean
  disabled?: boolean
  expanded?: boolean
  onPress(): void
  onFocusLost(): void
}) {
  useFocusLoss(element, onFocusLost)
  return (
    <button
      ref={element}
      type="button"
      aria-label={text['action.ariaLabel'](label, title)}
      aria-expanded={expanded}
      aria-disabled={busy || undefined}
      aria-busy={busy || undefined}
      disabled={disabled}
      onClick={busy ? undefined : onPress}
      className={rowButton}
    >
      {busy && <span aria-hidden="true" className="spinner" />}
      {label}
    </button>
  )
}

/** 받아 둔 이미지를 지워도 되는지 행 안에서 묻는다. */
export function CancelConfirm({
  title,
  control,
  popoverOpen,
  onKeep,
}: {
  title: string
  control: JobControl
  /** `Escape`는 먼저 팝오버를 닫는다. */
  popoverOpen: boolean
  onKeep(): void
}) {
  const bar = useRef<HTMLDivElement>(null)
  const keepButton = useRef<HTMLButtonElement>(null)
  const busy = control.pending === 'cancel_job'
  const confirm = busy ? text['action.cancelling'] : text['action.cancelConfirm.confirm']

  useLayoutEffect(() => keepButton.current!.focus(), [])
  useFocusLoss(bar, () => control.loseFocus('cancel'))

  const handleKey = useEffectEvent((event: KeyboardEvent) => {
    if (isComposing(event)) return
    const dismissed = event.key === 'Escape' && !popoverOpen && !busy
    if (dismissed || isJumpToInput(event)) onKeep()
  })
  useEffect(() => {
    // 팝오버가 같은 키로 닫히기 전에 확인하려고 캡처 단계에서 듣는다.
    window.addEventListener('keydown', handleKey, true)
    return () => window.removeEventListener('keydown', handleKey, true)
  }, [])

  return (
    <div
      ref={bar}
      className="cancel-confirm mt-2 flex flex-wrap items-center justify-between gap-x-3 gap-y-2 rounded-sm border border-warn-border bg-warn px-2.5 py-2"
    >
      <p role="alert" className="text-meta font-medium text-warn-text">
        {text['action.cancelConfirm.prompt']}
      </p>
      <div className="ml-auto flex shrink-0 gap-2">
        <button
          ref={keepButton}
          type="button"
          aria-label={text['action.ariaLabel'](text['action.cancelConfirm.keep'], title)}
          disabled={busy}
          onClick={onKeep}
          className={rowButton}
        >
          {text['action.cancelConfirm.keep']}
        </button>
        <button
          type="button"
          aria-label={text['action.ariaLabel'](confirm, title)}
          aria-disabled={busy || undefined}
          aria-busy={busy || undefined}
          onClick={() => control.run('cancel_job')}
          className={rowDangerButton}
        >
          {busy && <span aria-hidden="true" className="spinner" />}
          {confirm}
        </button>
      </div>
    </div>
  )
}

/** 명령이 거부된 이유. */
export function RefusedAction({ title, control }: { title: string; control: JobControl }) {
  const { failure, alertId } = control.refusal!
  const dismissButton = useRef<HTMLButtonElement>(null)
  useFocusLoss(dismissButton, () => control.loseFocus('main'))

  return (
    <div className="mt-2">
      <FailureCallout failure={failure} alertId={alertId}>
        <button
          ref={dismissButton}
          type="button"
          aria-label={text['action.ariaLabel'](text['action.errorDismissAria'], title)}
          title={text['action.errorDismissAria']}
          onClick={control.dismissRefusal}
          className="flex size-6 shrink-0 items-center justify-center rounded-sm hover:bg-current/10"
        >
          <CloseIcon />
        </button>
      </FailureCallout>
    </div>
  )
}
