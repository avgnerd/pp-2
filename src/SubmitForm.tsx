import { type FormEvent, type KeyboardEvent, useEffect, useRef, useState } from 'react'
import { isEngineError } from './backend'
import { errorText, text } from './text'
import { describe } from './useDownloader'

interface Refusal {
  /** Counts refusals, so that repeating one is announced again. */
  id: number
  message: string
  technicalDetail: string | null
}

interface SubmitFormProps {
  disabled: boolean
  /** Rejects with an `EngineError`, or with anything else on an IPC failure. */
  onSubmit(url: string): Promise<void>
}

/** The Article URL field: typing, submitting, and explaining a refusal. */
export function SubmitForm({ disabled, onSubmit }: SubmitFormProps) {
  const input = useRef<HTMLInputElement>(null)
  const refusalCount = useRef(0)
  const [typed, setTyped] = useState('')
  const [pending, setPending] = useState(false)
  const [refusal, setRefusal] = useState<Refusal | null>(null)
  const url = typed.trim()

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

  async function submit(event: FormEvent) {
    event.preventDefault()
    if (disabled || pending || !url) return
    // Reached by keyboard, the button has the focus and is about to be disabled.
    input.current?.focus()
    setPending(true)
    try {
      await onSubmit(url)
      setTyped('')
      setRefusal(null)
    } catch (reason) {
      refusalCount.current += 1
      setRefusal({ id: refusalCount.current, ...explain(reason) })
    } finally {
      setPending(false)
    }
  }

  function dismissRefusal(event: KeyboardEvent) {
    if (event.key === 'Escape' && !event.nativeEvent.isComposing) setRefusal(null)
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
        className="flex gap-2"
        // A second click lands on the disabled button, which would drop the
        // focus. Disabled buttons swallow the event, so they let it through.
        onMouseDown={(event) => {
          if (event.target !== input.current) event.preventDefault()
        }}
      >
        <input
          ref={input}
          id="article-url-input"
          type="text"
          inputMode="url"
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="off"
          placeholder={text['input.placeholder']}
          aria-invalid={refusal ? true : undefined}
          aria-describedby={refusal ? 'article-url-error' : 'article-url-help'}
          disabled={disabled}
          readOnly={pending}
          value={typed}
          onChange={(event) => {
            setTyped(event.target.value)
            setRefusal(null)
          }}
          onKeyDown={dismissRefusal}
          className="h-9 min-w-0 flex-1 rounded-md border border-control bg-card px-[11px] text-body text-primary placeholder:text-muted read-only:text-secondary disabled:bg-disabled aria-invalid:border-2 aria-invalid:border-failed-border aria-invalid:px-[10px]"
        />
        <button
          type="submit"
          disabled={disabled || pending || !url}
          className={`${primaryButton} min-w-[108px]`}
        >
          {pending && <span aria-hidden="true" className="spinner" />}
          {pending ? text['input.submitting'] : text['input.submit']}
        </button>
      </div>
      {refusal ? (
        <div className="mt-1.5">
          {/* Only the Korean message is announced, not the English detail. */}
          <p
            key={refusal.id}
            id="article-url-error"
            role="alert"
            className="text-meta font-medium text-failed-text"
          >
            {refusal.message}
          </p>
          {refusal.technicalDetail && (
            <p
              lang="en"
              title={refusal.technicalDetail}
              className="truncate font-mono text-tech text-muted"
            >
              {refusal.technicalDetail}
            </p>
          )}
        </div>
      ) : (
        <p id="article-url-help" className="mt-1.5 text-meta text-secondary">
          {text['input.helper']}
        </p>
      )}
    </form>
  )
}

function explain(reason: unknown): Omit<Refusal, 'id'> {
  if (isEngineError(reason)) {
    return {
      message: errorText(reason, text['error.submit.unknown']),
      technicalDetail: `${reason.code} · ${reason.message}`,
    }
  }
  return { message: text['error.ipc.unavailable'], technicalDetail: describe(reason) }
}

export const primaryButton =
  'inline-flex h-9 shrink-0 items-center justify-center gap-2 rounded-md bg-accent px-4 text-body font-medium whitespace-nowrap text-accent-text transition-colors duration-(--duration-fast) hover:bg-accent-hover disabled:pointer-events-none disabled:bg-disabled disabled:text-disabled-text'
