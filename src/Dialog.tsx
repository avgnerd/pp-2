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
 * A modal above a main window that the caller makes `inert`.
 *
 * Not a native modal `<dialog>`: that would make everything else inert too,
 * including the live region that speaks for the whole app.
 */
export function Dialog({
  element,
  id,
  title,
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
    if (event.key === 'Escape') onEscape()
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
        className="dialog flex max-h-full w-full max-w-[520px] flex-col overflow-hidden rounded-lg border border-divider bg-card shadow-dialog outline-none"
      >
        <header className="flex shrink-0 items-center justify-between border-b border-divider px-4 py-3">
          <h2 id={`${id}-title`} className="text-title">
            {title}
          </h2>
          <button
            type="button"
            aria-label={closeLabel}
            title={closeLabel}
            disabled={closeDisabled}
            onClick={onClose}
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
    ...dialog.querySelectorAll<HTMLElement>(':is(button, input):enabled:not([tabindex="-1"])'),
  ]
  const focused = document.activeElement
  const atEnd = focused === (event.shiftKey ? stops[0] : stops.at(-1))
  if (!atEnd && focused !== dialog && dialog.contains(focused)) return
  event.preventDefault()
  stops.at(event.shiftKey ? -1 : 0)?.focus()
}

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
        if (pressed.current && event.target === event.currentTarget) onPress()
      }}
      className="dialog-backdrop fixed inset-0 z-40 flex items-center justify-center bg-backdrop p-4"
    >
      {children}
    </div>
  )
}
