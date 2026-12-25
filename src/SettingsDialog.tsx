import {
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useRef,
} from 'react'
import type { BackendAdapter } from './backend'
import { primaryButton, secondaryButton } from './buttons'
import { ProblemPath, TechnicalDetail } from './ErrorDetails'
import type { Failure } from './failure'
import { isComposing } from './keyboard'
import { text } from './text'
import { type FocusTarget, type SettingsEditor, useSettings } from './useSettings'

/**
 * Settings, above a main window that the caller makes `inert`.
 *
 * Not a native modal `<dialog>`: that would make everything else inert too,
 * including the live region that speaks for the whole app.
 */
export function SettingsDialog({
  backend,
  onClose,
  onSaved,
}: {
  backend: BackendAdapter
  onClose(): void
  /** Closes as well, after a successful save. */
  onSaved(): void
}) {
  const settings = useSettings(backend, { onClose, onSaved })
  const { phase, focus, busy } = settings
  const dialog = useRef<HTMLDivElement>(null)

  useLayoutEffect(() => {
    if (focus.target === 'dialog') return dialog.current!.focus()
    const target = dialog.current!.querySelector<HTMLElement>(`#${focusIds[focus.target]}`)!
    target.focus()
    if (focus.caretAtEnd && target instanceof HTMLInputElement) {
      target.setSelectionRange(target.value.length, target.value.length)
      target.scrollLeft = target.scrollWidth
    }
  }, [focus])

  // On the window, because a click can take the focus out of the dialog.
  const handleKey = useEffectEvent((event: globalThis.KeyboardEvent) => {
    if (isComposing(event)) return
    if (event.key === 'Escape') settings.dismiss()
  })
  useEffect(() => {
    window.addEventListener('keydown', handleKey)
    return () => window.removeEventListener('keydown', handleKey)
  }, [])

  return (
    <Backdrop onPress={settings.dismiss}>
      <div
        ref={dialog}
        role="dialog"
        aria-modal="true"
        aria-labelledby="settings-dialog-title"
        tabIndex={-1}
        className="settings-dialog flex max-h-full w-full max-w-[520px] flex-col overflow-hidden rounded-lg border border-divider bg-card shadow-dialog outline-none"
      >
        <header className="flex shrink-0 items-center justify-between border-b border-divider px-4 py-3">
          <h2 id="settings-dialog-title" className="text-title">
            {text['settings.title']}
          </h2>
          <button
            type="button"
            aria-label={text['settings.closeAria']}
            title={text['settings.closeAria']}
            disabled={busy}
            onClick={settings.dismiss}
            className="flex size-7 shrink-0 items-center justify-center rounded-md text-secondary hover:bg-hover disabled:pointer-events-none disabled:text-disabled-text"
          >
            <svg aria-hidden="true" width="10" height="10" stroke="currentColor" strokeWidth="1.5">
              <path d="M1 1l8 8M9 1l-8 8" />
            </svg>
          </button>
        </header>
        <div className="min-h-0 flex-1 overflow-y-auto p-4 [scrollbar-gutter:stable]">
          {phase === 'loading' ? (
            <p aria-busy="true" className="py-6 text-center text-muted">
              {text['settings.loading']}
            </p>
          ) : phase === 'load_error' || phase === 'retrying' ? (
            <LoadError settings={settings} />
          ) : (
            <StorageGroup settings={settings} />
          )}
        </div>
        <footer className="flex shrink-0 items-center justify-end gap-2 border-t border-divider bg-subtle px-4 py-3">
          <button
            type="button"
            disabled={busy}
            onClick={settings.dismiss}
            className={`${secondaryButton} min-w-[76px]`}
          >
            {text['settings.cancel']}
          </button>
          <button
            type="submit"
            form="settings-form"
            disabled={!settings.canSave}
            className={`${primaryButton} min-w-[88px]`}
          >
            {phase === 'saving' && <span aria-hidden="true" className="spinner" />}
            {phase === 'saving' ? text['settings.saving'] : text['settings.save']}
          </button>
        </footer>
      </div>
    </Backdrop>
  )
}

const focusIds: Record<Exclude<FocusTarget, 'dialog'>, string> = {
  retry: 'settings-retry',
  downloadRoot: 'settings-download-root-input',
  browse: 'settings-download-root-browse',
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
      className="settings-backdrop fixed inset-0 z-40 flex items-center justify-center bg-backdrop p-4"
    >
      {children}
    </div>
  )
}

function LoadError({ settings }: { settings: SettingsEditor }) {
  const retrying = settings.phase === 'retrying'
  return (
    <div className="flex flex-col items-center gap-4">
      <div className="w-full">
        <Callout id="settings-load-error" settings={settings} />
      </div>
      <button
        id="settings-retry"
        type="button"
        disabled={retrying}
        onClick={settings.retry}
        className={`${primaryButton} min-w-[112px]`}
      >
        {retrying ? text['settings.retryingLoad'] : text['settings.retryLoad']}
      </button>
    </div>
  )
}

/** Later settings about saving go into this group, others into groups beside it. */
function StorageGroup({ settings }: { settings: SettingsEditor }) {
  const { downloadRoot, busy, failure, refused } = settings

  function handleKey(event: KeyboardEvent) {
    if (event.key !== 'Enter' || isComposing(event.nativeEvent)) return
    event.preventDefault()
    settings.save()
  }

  return (
    <section aria-labelledby="settings-group-storage">
      <h3 id="settings-group-storage" className="mb-3 text-row-title">
        {text['settings.group.storage']}
      </h3>
      <form
        id="settings-form"
        noValidate
        aria-busy={busy}
        onSubmit={(event) => {
          event.preventDefault()
          settings.save()
        }}
      >
        <label
          htmlFor="settings-download-root-input"
          className="mb-1.5 block w-fit text-meta font-medium text-secondary"
        >
          {text['settings.downloadRoot.label']}
        </label>
        <div className="flex items-center gap-2">
          <input
            id="settings-download-root-input"
            type="text"
            dir="ltr"
            spellCheck={false}
            autoComplete="off"
            autoCapitalize="off"
            title={downloadRoot}
            aria-invalid={refused || undefined}
            aria-describedby={`${failure ? 'settings-download-root-error ' : ''}settings-download-root-help`}
            value={downloadRoot}
            readOnly={busy}
            onChange={(event) => settings.edit(event.target.value)}
            onKeyDown={handleKey}
            className="h-9 min-w-0 flex-1 rounded-md border border-control bg-card px-[11px] font-mono text-body text-primary read-only:text-secondary aria-invalid:border-2 aria-invalid:border-failed-border aria-invalid:px-[10px]"
          />
          <button
            id="settings-download-root-browse"
            type="button"
            disabled={busy}
            onClick={settings.pickFolder}
            className={`${secondaryButton} min-w-[92px]`}
          >
            {text['settings.downloadRoot.browse']}
          </button>
        </div>
        <p id="settings-download-root-help" className="mt-1.5 text-meta text-secondary">
          {text['settings.downloadRoot.scopeHelp']}
        </p>
        {failure && (
          <div className="mt-2">
            <Callout id="settings-download-root-error" settings={settings} />
          </div>
        )}
      </form>
    </section>
  )
}

/** What went wrong. `id` is that of the Korean message. */
function Callout({ id, settings }: { id: string; settings: SettingsEditor }) {
  const { message, path, technicalDetail } = settings.failure as Failure
  return (
    <div className="callout space-y-0.5 rounded-sm py-2 pr-2.5 text-meta text-secondary">
      {/* Only the Korean message is announced, not the English detail. */}
      <p key={settings.failureId} id={id} role="alert" className="font-medium text-failed-text">
        {message}
      </p>
      {path && <ProblemPath path={path} />}
      {technicalDetail && <TechnicalDetail>{technicalDetail}</TechnicalDetail>}
    </div>
  )
}
