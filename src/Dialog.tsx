import {
  type MouseEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useEffectEvent,
  useRef,
} from 'react'
import { CloseIcon } from './CloseIcon'
import { isComposing } from './keyboard'

/**
 * 호출하는 쪽이 `inert`로 만든 메인 창 위에 여는 모달.
 *
 * 네이티브 모달 `<dialog>`는 앱 전체의 알림을 읽는 라이브 영역까지, 나머지를 모두
 * `inert`로 만들기 때문에 쓰지 않는다.
 */
export function Dialog({
  element,
  id,
  title,
  subtitle,
  wide,
  describedBy,
  closeLabel,
  closeDisabled,
  onClose,
  onEscape = onClose,
  onBackdropPress = onClose,
  children,
}: {
  element?: RefObject<HTMLDivElement | null>
  /** 제목의 `id`는 여기에 `-title`을 붙인 것이다. */
  id: string
  title: string
  /** 제목 아래의 한 줄. */
  subtitle?: ReactNode
  /** 긴 목록을 담는다. */
  wide?: boolean
  describedBy?: string
  closeLabel: string
  closeDisabled: boolean
  onClose(): void
  onEscape?(): void
  onBackdropPress?(): void
  /** 스크롤하는 본문과 바닥글. */
  children: ReactNode
}) {
  const own = useRef<HTMLDivElement>(null)
  const dialog = element ?? own

  // On the window, because a click can take the focus out of the dialog.
  const handleKey = useEffectEvent((event: globalThis.KeyboardEvent) => {
    if (isComposing(event)) return
    if (event.key === 'Tab') keepTabInside(dialog.current!, event)
    // 누르고 있어도 이어서 열린 다음 것까지 닫지 않는다.
    if (event.key === 'Escape' && !event.repeat) onEscape()
  })
  useEffect(() => {
    window.addEventListener('keydown', handleKey)
    return () => window.removeEventListener('keydown', handleKey)
  }, [])

  return (
    <Backdrop onPress={onBackdropPress}>
      <div
        ref={dialog}
        role="dialog"
        aria-modal="true"
        aria-labelledby={`${id}-title`}
        aria-describedby={describedBy}
        tabIndex={-1}
        className={`dialog flex max-h-full w-full flex-col overflow-hidden rounded-lg border border-divider bg-card shadow-dialog outline-none ${wide ? 'max-w-[760px]' : 'max-w-[520px]'}`}
      >
        <header className="flex shrink-0 items-center justify-between gap-3 border-b border-divider px-4 py-3">
          <div className="min-w-0 flex-1">
            <h2 id={`${id}-title`} className="text-title">
              {title}
            </h2>
            {subtitle}
          </div>
          <button
            type="button"
            aria-label={closeLabel}
            title={closeLabel}
            disabled={closeDisabled}
            onClick={(event) => {
              if (!isSecondClick(event)) onClose()
            }}
            className="flex size-7 shrink-0 items-center justify-center rounded-md text-secondary hover:bg-hover disabled:pointer-events-none disabled:text-disabled-text"
          >
            <CloseIcon />
          </button>
        </header>
        {children}
      </div>
    </Backdrop>
  )
}

/**
 * Lets Tab go round in the dialog instead of leaving the page at its ends.
 * Between them the browser moves the focus.
 */
function keepTabInside(dialog: HTMLElement, event: globalThis.KeyboardEvent) {
  const stops = [
    ...dialog.querySelectorAll<HTMLElement>(
      ':is(button, input, select):enabled:not([tabindex="-1"])',
    ),
  ]
  const focused = document.activeElement
  const atEnd = focused === (event.shiftKey ? stops[0] : stops.at(-1))
  if (!atEnd && focused !== dialog && dialog.contains(focused)) return
  event.preventDefault()
  stops.at(event.shiftKey ? -1 : 0)?.focus()
}

/** 더블 클릭의 두 번째 클릭. 첫 번째로 내용이 바뀐 대화상자까지 닫지 않게 한다. */
const isSecondClick = ({ detail }: MouseEvent) => detail > 1

/** Dims the main window. A press counts only if it also began here. */
function Backdrop({ onPress, children }: { onPress(): void; children: ReactNode }) {
  const pressed = useRef(false)

  function press(event: MouseEvent) {
    pressed.current = event.target === event.currentTarget
    // Leaves the focus in the dialog.
    if (pressed.current) event.preventDefault()
  }

  return (
    <div
      onMouseDown={press}
      onClick={(event) => {
        if (isSecondClick(event)) return
        if (pressed.current && event.target === event.currentTarget) onPress()
      }}
      className="dialog-backdrop fixed inset-0 z-40 flex items-center justify-center bg-backdrop p-4"
    >
      {children}
    </div>
  )
}
