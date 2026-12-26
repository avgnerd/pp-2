import { type FormEvent, type KeyboardEvent, useEffect, useEffectEvent, useLayoutEffect, useRef } from 'react'
import type { Summary } from './submission'
import { text } from './text'
import type { Feedback, Intake } from './useIntake'

/** The text field: typing, submitting, and what came of the last submission. */
export function SubmitForm({ disabled, intake }: { disabled: boolean; intake: Intake }) {
  const input = useRef<HTMLTextAreaElement>(null)
  const { draft, pending, feedback } = intake

  useEffect(() => {
    if (!disabled) input.current?.focus()
  }, [disabled])

  useEffect(() => {
    if (disabled) return
    function jumpToInput(event: globalThis.KeyboardEvent) {
      if (!event.ctrlKey || event.altKey || event.shiftKey || event.metaKey) return
      if (event.key.toLowerCase() !== 'l') return
      event.preventDefault()
      input.current?.focus()
      input.current?.select()
    }
    window.addEventListener('keydown', jumpToInput)
    return () => window.removeEventListener('keydown', jumpToInput)
  }, [disabled])

  // A drop disables the submit button too. Save the focus if it was there, and
  // leave it alone anywhere else.
  useLayoutEffect(() => {
    if (pending && input.current?.form?.contains(document.activeElement)) input.current.focus()
  }, [pending])

  function submit(event: FormEvent) {
    event.preventDefault()
    // A click on the button leaves the focus where it was: maybe in the queue.
    input.current?.focus()
    intake.submitDraft()
  }

  function handleKey(event: KeyboardEvent) {
    if (isComposing(event)) return
    if (event.key === 'Escape') {
      intake.dismissFeedback()
    } else if (event.key === 'Enter' && !event.shiftKey && !event.altKey && !event.metaKey) {
      event.preventDefault()
      intake.submitDraft()
    }
  }

  return (
    <form noValidate aria-busy={pending} onSubmit={submit}>
      <label
        htmlFor="article-url-input"
        className="mb-1 block w-fit text-meta font-medium text-secondary"
      >
        {text['input.label']}
      </label>
      <div
        className="flex items-end gap-2"
        // A second click lands on the disabled button, which would drop the
        // focus. Disabled buttons swallow the event, so they let it through.
        onMouseDown={(event) => {
          if (event.target !== input.current) event.preventDefault()
        }}
      >
        <textarea
          ref={input}
          id="article-url-input"
          rows={1}
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="off"
          placeholder={text['input.placeholder']}
          aria-invalid={(feedback?.kind === 'error' && feedback.ofDraft) || undefined}
          aria-describedby={describedBy(feedback)}
          disabled={disabled}
          readOnly={pending}
          value={draft}
          onChange={(event) => intake.edit(event.target.value)}
          onKeyDown={handleKey}
          // Grows with the text from one line to five, then scrolls. The thicker
          // border of an invalid input takes its space from the padding.
          className="field-sizing-content max-h-[116px] min-h-9 min-w-0 flex-1 resize-none rounded-md border border-control bg-card px-[11px] py-[7px] text-body text-primary placeholder:text-muted read-only:text-secondary disabled:bg-disabled aria-invalid:border-2 aria-invalid:border-failed-border aria-invalid:px-[10px] aria-invalid:py-[6px]"
        />
        <button
          type="submit"
          disabled={disabled || pending || !draft.trim()}
          className={`${primaryButton} min-w-[108px]`}
        >
          {pending && <span aria-hidden="true" className="spinner" />}
          {pending ? text['input.submitting'] : text['input.submit']}
        </button>
      </div>
      <FeedbackSlot
        feedback={feedback}
        onDismiss={intake.dismissFeedback}
        onFocusLost={() => input.current?.focus()}
      />
    </form>
  )
}

/** An Enter that commits a Hangul syllable must not also submit it. */
function isComposing({ key, keyCode, nativeEvent }: KeyboardEvent): boolean {
  return nativeEvent.isComposing || key === 'Process' || keyCode === 229
}

function describedBy(feedback: Feedback | null): string {
  if (!feedback) return 'article-url-help'
  return feedback.kind === 'error' ? 'article-url-error' : 'article-url-summary'
}

const toneClasses: Record<Summary['tone'], string> = {
  done: 'bg-done text-done-text',
  neutral: 'bg-queued text-queued-text',
  warn: 'bg-warn text-warn-text',
}

/** One slot below the input: the helper text, a summary, or an error. */
function FeedbackSlot({
  feedback,
  onDismiss,
  onFocusLost,
}: {
  feedback: Feedback | null
  onDismiss(): void
  /** The slot removed a control that had the focus. */
  onFocusLost(): void
}) {
  if (!feedback) {
    return (
      <p id="article-url-help" className="mt-1.5 text-meta text-secondary">
        {text['input.helper']}
      </p>
    )
  }
  if (feedback.kind === 'summary') {
    // Announced by the shared live region, not from here.
    return (
      <div
        className={`summary mt-1.5 flex items-center justify-between gap-2 rounded-sm px-2.5 py-1.5 text-meta font-medium ${toneClasses[feedback.tone]}`}
      >
        <p id="article-url-summary" className="min-w-0">{feedback.text}</p>
        <DismissButton onDismiss={onDismiss} onFocusLost={onFocusLost} />
      </div>
    )
  }
  return (
    <div className="mt-1.5">
      {/* Only the Korean message is announced, not the English detail. */}
      <p
        key={feedback.id}
        id="article-url-error"
        role="alert"
        className="text-meta font-medium text-failed-text"
      >
        {feedback.message}
      </p>
      {feedback.technicalDetail && (
        <p
          lang="en"
          title={feedback.technicalDetail}
          className="truncate font-mono text-tech text-muted"
        >
          {feedback.technicalDetail}
        </p>
      )}
    </div>
  )
}

function DismissButton({
  onDismiss,
  onFocusLost,
}: {
  onDismiss(): void
  onFocusLost(): void
}) {
  const button = useRef<HTMLButtonElement>(null)
  const focusLost = useEffectEvent(onFocusLost)
  useLayoutEffect(() => {
    const element = button.current
    // Runs just before the button is removed, while it can still have the focus.
    return () => {
      if (element && element === document.activeElement) focusLost()
    }
  }, [])

  return (
    <button
      ref={button}
      type="button"
      aria-label={text['intake.dismissAria']}
      title={text['intake.dismissAria']}
      onClick={onDismiss}
      className="flex size-6 shrink-0 items-center justify-center rounded-sm hover:bg-current/10"
    >
      <svg aria-hidden="true" width="10" height="10" stroke="currentColor" strokeWidth="1.5">
        <path d="M1 1l8 8M9 1l-8 8" />
      </svg>
    </button>
  )
}

export const primaryButton =
  'inline-flex h-9 shrink-0 items-center justify-center gap-2 rounded-md bg-accent px-4 text-body font-medium whitespace-nowrap text-accent-text transition-colors duration-(--duration-fast) hover:bg-accent-hover disabled:pointer-events-none disabled:bg-disabled disabled:text-disabled-text'
