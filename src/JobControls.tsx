import { type RefObject, useEffect, useEffectEvent } from 'react'
import type { DownloadJob, JobCommand } from './backend'
import { rowAccentButton, rowButton, rowDoneButton } from './buttons'
import { ConfirmBar } from './ConfirmBar'
import { DismissButton, FailureCallout } from './ErrorDetails'
import { useFocusLoss } from './focus'
import { asksFirst, outputKind } from './job'
import { isComposing, isJumpToInput } from './keyboard'
import { commandText, text } from './text'
import type { JobControl } from './useJobControl'

/** 작업의 상태에 맞는 버튼들. */
export function JobActions({
  title,
  job,
  control,
  confirming,
  blocked,
  onPress,
  onOpen,
  onCopy,
}: {
  title: string
  job: DownloadJob
  control: JobControl
  /** 실행해도 되는지 묻고 있는 명령. */
  confirming: JobCommand | null
  /** 목록 전체를 다루는 명령이 이 작업도 다루는 중이다. */
  blocked: boolean
  onPress(command: JobCommand): void
  onOpen(): void
  onCopy(): void
}) {
  const { main, last, pending, copied } = control
  const output = outputKind(job)
  const opening = pending === 'open_output'
  const asking = pending !== null && confirming === pending
  // 이벤트가 응답보다 먼저 와 동작이 바뀌어도, 누른 자리에서 기다린다.
  const waitingLast = pending === 'cancel_job' || pending === 'remove_job'
  const waiting = pending !== null && !opening && !waitingLast && !asking ? pending : null
  const lastBusy = pending === last && !asking
  const expanded = (command: JobCommand) =>
    asksFirst(command, job) ? confirming === command : undefined

  const mainAction = main && (
    <ActionButton
      // 초점을 가진 `일시정지`가 `파일 삭제`로 바뀌지 않게 한다.
      key={main === 'delete_job_files' ? main : 'main'}
      element={control.mainButton}
      title={title}
      label={waiting ? commandText[waiting].pending : commandText[main].label}
      tooltip={commandText[main].tooltip}
      busy={waiting !== null}
      // 그사이 실패했으면 사라진 `취소`의 초점을 넘겨받아야 한다.
      disabled={blocked || opening || asking || pending === last}
      expanded={expanded(main)}
      onPress={() => onPress(main)}
      onFocusLost={() => control.loseFocus(null)}
    />
  )

  return (
    <div className="ml-auto flex shrink-0 flex-wrap items-center justify-end gap-1.5">
      {output && (
        <ActionButton
          key="open"
          element={control.openButton}
          title={title}
          label={text[opening ? 'action.opening' : output === 'folder' ? 'action.openFolder' : 'action.openFile']}
          tooltip={text[output === 'folder' ? 'action.openFolderTooltip' : 'action.openFileTooltip']}
          busy={opening}
          disabled={blocked || (pending !== null && !opening)}
          look={rowAccentButton}
          onPress={onOpen}
          onFocusLost={() => control.loseFocus(null)}
        />
      )}
      {main !== 'delete_job_files' && mainAction}
      <ActionButton
        key="copy"
        element={control.copyButton}
        title={title}
        label={text[copied ? 'action.copied' : 'action.copyUrl']}
        tooltip={text['action.copyUrlTooltip']}
        busy={false}
        disabled={blocked || pending !== null}
        // 문구가 바뀌어도 옆 버튼이 움직이지 않게 한다.
        look={`${copied ? rowDoneButton : rowButton} min-w-[73px]`}
        onPress={onCopy}
        onFocusLost={() => control.loseFocus(null)}
      />
      {main === 'delete_job_files' && mainAction}
      <ActionButton
        // 초점을 가진 `취소`가 `목록에서 제거`로 바뀌지 않게 한다.
        key={last}
        element={control.lastButton}
        title={title}
        label={commandText[last][lastBusy ? 'pending' : 'label']}
        tooltip={commandText[last].tooltip}
        busy={lastBusy}
        disabled={blocked || (pending !== null && !lastBusy)}
        expanded={expanded(last)}
        onPress={() => onPress(last)}
        onFocusLost={() => control.loseFocus(null)}
      />
    </div>
  )
}

function ActionButton({
  element,
  title,
  label,
  tooltip,
  busy,
  disabled,
  expanded,
  look = rowButton,
  onPress,
  onFocusLost,
}: {
  element: RefObject<HTMLButtonElement | null>
  title: string
  label: string
  tooltip?: string
  /** 누른 명령의 응답을 기다린다. 초점을 지키려고 `disabled`를 쓰지 않는다. */
  busy: boolean
  disabled?: boolean
  expanded?: boolean
  /** 모양과 크기의 클래스. */
  look?: string
  onPress(): void
  onFocusLost(): void
}) {
  useFocusLoss(element, onFocusLost)
  return (
    <button
      ref={element}
      type="button"
      aria-label={text['action.ariaLabel'](label, title)}
      title={tooltip}
      aria-expanded={expanded}
      aria-disabled={busy || undefined}
      aria-busy={busy || undefined}
      disabled={disabled}
      onClick={busy ? undefined : onPress}
      className={look}
    >
      {busy && <span aria-hidden="true" className="spinner" />}
      {label}
    </button>
  )
}

/** `command`를 실행해도 되는지 행 안에서 묻는다. */
export function JobConfirm({
  title,
  job,
  command,
  control,
  popoverOpen,
  onKeep,
}: {
  title: string
  job: DownloadJob
  command: JobCommand
  control: JobControl
  /** `Escape`는 먼저 팝오버를 닫는다. */
  popoverOpen: boolean
  onKeep(): void
}) {
  const busy = control.pending === command
  const { prompt, keep, confirm } = questionOf(command, job)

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
    <ConfirmBar
      prompt={prompt}
      keep={keep}
      confirm={busy ? commandText[command].pending : confirm}
      busy={busy}
      nameOf={(label) => text['action.ariaLabel'](label, title)}
      onKeep={onKeep}
      onConfirm={() => control.run(command)}
      onFocusLost={() => control.loseFocus(command)}
    />
  )
}

function questionOf(command: JobCommand, job: DownloadJob) {
  if (command === 'delete_job_files') {
    const kind = !job.outputArchive ? 'folder' : !job.outputFolder ? 'cbz' : 'both'
    return {
      prompt: text[`action.deleteConfirm.${kind}`],
      keep: text['action.deleteConfirm.keep'],
      confirm: text['action.deleteConfirm.confirm'],
    }
  }
  const keep = text['action.cancelConfirm.keep']
  if (command === 'remove_job') {
    return {
      prompt: text['action.removeConfirm.prompt'],
      keep,
      confirm: text['action.removeConfirm.confirm'],
    }
  }
  return {
    prompt: text[`action.cancelConfirm.${job.isReplacement ? 'promptReplace' : 'prompt'}`],
    keep,
    confirm: text['action.cancelConfirm.confirm'],
  }
}

/** 명령이 거부된 이유. */
export function RefusedAction({ title, control }: { title: string; control: JobControl }) {
  const { failure, alertId } = control.refusal!
  return (
    <div className="mt-2">
      <FailureCallout failure={failure} alertId={alertId}>
        <DismissButton
          label={text['action.ariaLabel'](text['action.errorDismissAria'], title)}
          onDismiss={control.dismissRefusal}
          onFocusLost={control.returnFromRefusal}
        />
      </FailureCallout>
    </div>
  )
}
