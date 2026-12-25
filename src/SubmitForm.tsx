import { useEffect, useRef, useState } from 'react'
import { text } from './text'

/** The Article URL field: typing, submitting, and explaining a refusal. */
export function SubmitForm({ disabled }: { disabled: boolean }) {
  const input = useRef<HTMLInputElement>(null)
  const [url, setUrl] = useState('')

  useEffect(() => {
    if (!disabled) input.current?.focus()
  }, [disabled])

  return (
    <form noValidate>
      <label htmlFor="article-url-input" className="mb-1 block text-meta text-secondary">
        {text['input.label']}
      </label>
      <div className="flex gap-2">
        <input
          ref={input}
          id="article-url-input"
          type="text"
          inputMode="url"
          spellCheck={false}
          autoComplete="off"
          autoCapitalize="off"
          placeholder={text['input.placeholder']}
          aria-describedby="article-url-help"
          disabled={disabled}
          value={url}
          onChange={(event) => setUrl(event.target.value)}
          className="h-9 min-w-0 flex-1 rounded-md border border-control bg-card px-[11px] text-body text-primary placeholder:text-muted disabled:bg-disabled"
        />
        <button type="submit" disabled={disabled || !url.trim()} className={`${primaryButton} min-w-[108px]`}>
          {text['input.submit']}
        </button>
      </div>
      <p id="article-url-help" className="mt-1.5 text-meta text-secondary">
        {text['input.helper']}
      </p>
    </form>
  )
}

export const primaryButton =
  'inline-flex h-9 shrink-0 items-center justify-center gap-2 rounded-md bg-accent px-4 text-body font-medium whitespace-nowrap text-accent-text transition-colors duration-(--duration-fast) hover:bg-accent-hover disabled:bg-disabled disabled:text-disabled-text'
