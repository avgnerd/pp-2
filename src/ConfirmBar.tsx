import { useLayoutEffect, useRef } from 'react'
import { rowButton, rowDangerButton } from './buttons'
import { useFocusLoss } from './focus'

/**
 * 되돌릴 수 없거나 파일을 옮기는 동작을 그 자리에서 묻는다. 열리면 안전한 버튼이
 * 초점을 받는다.
 */
export function ConfirmBar({
  prompt,
  keep,
  confirm,
  busy,
  spacing = 'mt-2 px-2.5 py-2',
  nameOf = (label) => label,
  onKeep,
  onConfirm,
  onFocusLost = () => {},
}: {
  prompt: string
  /** 안전한 버튼의 문구. */
  keep: string
  /** 위험한 버튼의 문구. 응답을 기다리는 동안에는 그때의 문구다. */
  confirm: string
  busy: boolean
  /** 위쪽 간격과 안쪽 여백의 클래스. */
  spacing?: string
  /** 버튼 문구로 접근 가능한 이름을 만든다. */
  nameOf?(label: string): string
  onKeep(): void
  onConfirm(): void
  /** 초점을 가진 채 사라진다. */
  onFocusLost?(): void
}) {
  const bar = useRef<HTMLDivElement>(null)
  const keepButton = useRef<HTMLButtonElement>(null)
  useLayoutEffect(() => keepButton.current!.focus(), [])
  useFocusLoss(bar, onFocusLost)

  return (
    <div
      ref={bar}
      className={`confirm-bar flex flex-wrap items-center justify-between gap-x-3 gap-y-2 rounded-sm border border-warn-border bg-warn ${spacing}`}
    >
      <p role="alert" className="text-meta font-medium text-warn-text">
        {prompt}
      </p>
      <div className="ml-auto flex shrink-0 gap-2">
        <button
          ref={keepButton}
          type="button"
          aria-label={nameOf(keep)}
          disabled={busy}
          onClick={onKeep}
          className={rowButton}
        >
          {keep}
        </button>
        <button
          type="button"
          aria-label={nameOf(confirm)}
          aria-disabled={busy || undefined}
          aria-busy={busy || undefined}
          onClick={busy ? undefined : onConfirm}
          className={rowDangerButton}
        >
          {busy && <span aria-hidden="true" className="spinner" />}
          {confirm}
        </button>
      </div>
    </div>
  )
}
