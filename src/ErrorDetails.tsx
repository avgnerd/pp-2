import { type ReactNode, useLayoutEffect, useRef } from 'react'
import { CloseIcon } from './CloseIcon'
import type { Failure } from './failure'
import { useFocusLoss } from './focus'
import { text } from './text'

/** The path an error is about. */
export function ProblemPath({ path }: { path: NonNullable<Failure['path']> }) {
  return (
    <p>
      {path.label}{' '}
      <code dir="ltr" className="path text-primary">
        {path.value}
      </code>
    </p>
  )
}

/** The raw English text behind a Korean message. */
export function TechnicalDetail({ children }: { children: string }) {
  return (
    <p lang="en" className="font-mono text-tech wrap-anywhere text-muted">
      {children}
    </p>
  )
}

/** `FailureCallout`의 오른쪽 위에서 오류를 지운다. */
export function DismissButton({
  label,
  onDismiss,
  onFocusLost,
}: {
  label: string
  onDismiss(): void
  /** 초점을 가진 채 사라진다. */
  onFocusLost(): void
}) {
  const button = useRef<HTMLButtonElement>(null)
  useFocusLoss(button, onFocusLost)
  return (
    <button
      ref={button}
      type="button"
      aria-label={label}
      title={text['action.errorDismissAria']}
      onClick={onDismiss}
      className="flex size-6 shrink-0 items-center justify-center rounded-sm hover:bg-current/10"
    >
      <CloseIcon />
    </button>
  )
}

/** 무엇이 잘못되었는지. `id`는 한국어 문구에 붙는다. */
export function FailureCallout({
  id,
  failure: { message, path, technicalDetail },
  alertId,
  children,
}: {
  id?: string
  failure: Failure
  /**
   * 있으면 나타날 때 바로 읽고 보이는 곳으로 스크롤한다. 값이 바뀌면 같은
   * 문구라도 다시 읽는다.
   */
  alertId?: number
  /** 오른쪽 위에 놓이는 버튼. */
  children?: ReactNode
}) {
  const callout = useRef<HTMLDivElement>(null)

  // 안에 초점을 받을 것이 없어 키보드로는 여기까지 스크롤할 수 없다.
  useLayoutEffect(() => {
    if (alertId !== undefined) callout.current?.scrollIntoView({ block: 'nearest' })
  }, [alertId])

  return (
    <div
      ref={callout}
      className="callout flex items-start gap-2 rounded-sm py-2 pr-2.5 text-meta text-secondary"
    >
      <div className="min-w-0 flex-1 space-y-0.5">
        {/* 한국어 문구만 읽고 영문 상세는 읽지 않는다. */}
        <p
          key={alertId}
          id={id}
          role={alertId === undefined ? undefined : 'alert'}
          className="font-medium text-failed-text"
        >
          {message}
        </p>
        {path && <ProblemPath path={path} />}
        {technicalDetail && <TechnicalDetail>{technicalDetail}</TechnicalDetail>}
      </div>
      {children}
    </div>
  )
}
