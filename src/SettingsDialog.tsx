import {
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import { type BackendAdapter, defaultOutputTemplate } from './backend'
import { dangerButton, primaryButton, secondaryButton } from './buttons'
import { CloseIcon } from './CloseIcon'
import { FailureCallout } from './ErrorDetails'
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
  const confirming = phase === 'confirming_discard'
  const dialog = useRef<HTMLDivElement>(null)

  useLayoutEffect(() => {
    if (focus.target === 'dialog') return dialog.current!.focus()
    const target = dialog.current!.querySelector<HTMLElement>(`#${focusIds[focus.target]}`)!
    if (focus.caret === undefined || !(target instanceof HTMLInputElement)) return target.focus()
    // 초점을 받을 때 커서가 있는 곳까지 스크롤하므로 커서를 먼저 옮긴다.
    target.setSelectionRange(focus.caret, focus.caret)
    target.focus()
    if (focus.caret === target.value.length) target.scrollLeft = target.scrollWidth
  }, [focus])

  // On the window, because a click can take the focus out of the dialog.
  const handleKey = useEffectEvent((event: globalThis.KeyboardEvent) => {
    if (isComposing(event)) return
    if (event.key === 'Tab') keepTabInside(dialog.current!, event)
    if (event.key === 'Escape') {
      if (confirming) settings.keepEditing()
      else settings.dismiss()
    }
  })
  useEffect(() => {
    window.addEventListener('keydown', handleKey)
    return () => window.removeEventListener('keydown', handleKey)
  }, [])

  return (
    <Backdrop
      onPress={() => {
        // The second click of a double-click is no answer to the question.
        if (!confirming) settings.dismiss()
      }}
    >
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
            <CloseIcon />
          </button>
        </header>
        <div className="min-h-0 flex-1 overflow-y-auto p-4">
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
        {confirming ? <DiscardPrompt settings={settings} /> : <Actions settings={settings} />}
      </div>
    </Backdrop>
  )
}

const focusIds: Record<Exclude<FocusTarget, 'dialog'>, string> = {
  retry: 'settings-retry',
  downloadRoot: 'settings-download-root-input',
  outputTemplate: 'settings-output-template-input',
  browse: 'settings-download-root-browse',
  save: 'settings-save',
  keepEditing: 'settings-keep-editing',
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

function Actions({ settings }: { settings: SettingsEditor }) {
  const saving = settings.phase === 'saving'
  return (
    <footer className="flex shrink-0 items-center justify-end gap-2 border-t border-divider bg-subtle px-4 py-3">
      <button
        type="button"
        disabled={settings.busy}
        onClick={settings.dismiss}
        className={`${secondaryButton} min-w-[76px]`}
      >
        {text['settings.cancel']}
      </button>
      <button
        id="settings-save"
        type="submit"
        form="settings-form"
        disabled={!settings.canSave}
        className={`${primaryButton} min-w-[88px]`}
      >
        {saving && <span aria-hidden="true" className="spinner" />}
        {saving ? text['settings.saving'] : text['settings.save']}
      </button>
    </footer>
  )
}

/** Takes the place of the actions, so that the changes stay in view. */
function DiscardPrompt({ settings }: { settings: SettingsEditor }) {
  return (
    <footer className="discard-prompt flex shrink-0 flex-wrap items-center justify-between gap-x-3 gap-y-2 border-t border-warn-border bg-warn px-4 py-3">
      <p role="alert" className="text-meta font-medium text-warn-text">
        {text['settings.discard.prompt']}
      </p>
      <div className="ml-auto flex shrink-0 gap-2">
        <button
          id="settings-keep-editing"
          type="button"
          onClick={settings.keepEditing}
          className={`${secondaryButton} min-w-[88px]`}
        >
          {text['settings.discard.keepEditing']}
        </button>
        <button
          type="button"
          onClick={settings.discard}
          className={`${dangerButton} min-w-[132px]`}
        >
          {text['settings.discard.confirm']}
        </button>
      </div>
    </footer>
  )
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

const pathInput =
  'h-9 min-w-0 rounded-md border border-control bg-card px-[11px] font-mono text-body text-primary read-only:text-secondary aria-invalid:border-2 aria-invalid:border-failed-border aria-invalid:px-[10px]'

/** 저장에 관한 설정은 이 묶음에, 나머지는 옆에 새 묶음으로 넣는다. */
function StorageGroup({ settings }: { settings: SettingsEditor }) {
  const { downloadRoot, metadataSidecars, busy, failure } = settings
  const refused = failure?.source === 'downloadRoot'
  const besidePath = refused || failure?.source === 'picker'

  return (
    <section aria-labelledby="settings-group-storage">
      <h3 id="settings-group-storage" className="mb-1 text-row-title">
        {text['settings.group.storage']}
      </h3>
      <p id="settings-storage-scope-help" className="mb-4 text-meta text-secondary">
        {text['settings.storage.scopeHelp']}
      </p>
      <form
        id="settings-form"
        noValidate
        aria-busy={busy}
        onSubmit={(event) => {
          event.preventDefault()
          settings.save()
        }}
        className="flex flex-col gap-4"
      >
        <div>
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
              aria-describedby={`${besidePath ? 'settings-download-root-error ' : ''}settings-storage-scope-help`}
              value={downloadRoot}
              readOnly={busy}
              onChange={(event) => settings.edit(event.target.value)}
              onKeyDown={(event) => saveOnEnter(event, settings)}
              className={`${pathInput} flex-1`}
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
          {besidePath && (
            <div className="mt-2">
              <Callout id="settings-download-root-error" settings={settings} />
            </div>
          )}
        </div>
        <TemplateField settings={settings} />
        <OutputModeField settings={settings} />
        <Choice
          type="checkbox"
          id="settings-metadata-sidecars"
          label={text['settings.metadataSidecars.label']}
          help={text['settings.metadataSidecars.help']}
          checked={metadataSidecars}
          disabled={busy}
          onChange={settings.setMetadataSidecars}
        />
        {failure?.source === 'save' && <Callout id="settings-save-error" settings={settings} />}
      </form>
    </section>
  )
}

const outputModes = ['folder', 'cbz', 'folderAndCbz'] as const

function OutputModeField({ settings }: { settings: SettingsEditor }) {
  return (
    <fieldset className="min-w-0">
      <legend className="mb-1.5 text-meta font-medium text-secondary">
        {text['settings.outputMode.label']}
      </legend>
      <div className="flex flex-col gap-2">
        {outputModes.map((mode) => (
          <Choice
            key={mode}
            type="radio"
            name="output-mode"
            value={mode}
            id={`settings-output-mode-${mode}`}
            label={text[`settings.outputMode.${mode}.label`]}
            help={text[`settings.outputMode.${mode}.help`]}
            checked={settings.outputMode === mode}
            disabled={settings.busy}
            onChange={() => settings.setOutputMode(mode)}
          />
        ))}
      </div>
    </fieldset>
  )
}

/** 설명이 딸린 체크 상자나 라디오. */
function Choice({
  type,
  name,
  value,
  id,
  label,
  help,
  checked,
  disabled,
  onChange,
}: {
  type: 'checkbox' | 'radio'
  name?: string
  value?: string
  id: string
  label: string
  help: string
  checked: boolean
  disabled: boolean
  onChange(checked: boolean): void
}) {
  return (
    <div className="flex items-start gap-2.5">
      <input
        id={`${id}-input`}
        type={type}
        name={name}
        value={value}
        aria-describedby={`${id}-help`}
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
        onKeyDown={(event) => {
          // 막지 않으면 브라우저가 폼을 제출한다.
          if (event.key === 'Enter') event.preventDefault()
        }}
        className="mt-0.5 size-4 shrink-0 accent-accent"
      />
      <div className="min-w-0 flex-1">
        <label
          htmlFor={`${id}-input`}
          className={`block w-fit text-body font-medium ${disabled ? 'text-secondary' : 'cursor-pointer text-primary'}`}
        >
          {label}
        </label>
        <p id={`${id}-help`} className="mt-0.5 text-meta text-secondary">
          {help}
        </p>
      </div>
    </div>
  )
}

function saveOnEnter(event: KeyboardEvent, settings: SettingsEditor) {
  if (event.key !== 'Enter' || isComposing(event.nativeEvent)) return
  event.preventDefault()
  settings.save()
}

/** 미리보기 자리에는 예시 경로나 오류 가운데 하나만 나온다. */
function TemplateField({ settings }: { settings: SettingsEditor }) {
  const { outputTemplate, preview, busy, failure } = settings
  const hasRoot = settings.downloadRoot.trim() !== ''
  const saveRefused = failure?.source === 'outputTemplate'
  const previewFailure =
    hasRoot && preview && 'failure' in preview && preview.refused !== 'downloadRoot'
      ? preview
      : null
  const shownFailure = saveRefused ? failure : previewFailure?.failure
  const input = useRef<HTMLInputElement>(null)
  const visit = useRef<'never' | 'focused' | 'touched'>('never')

  function insert(token: string) {
    const length = outputTemplate.length
    let start = input.current!.selectionStart ?? length
    let end = input.current!.selectionEnd ?? length
    // Tab으로 들어오면 브라우저가 전체를 선택한다. 사용자가 고른 것이 아니므로
    // 지우지 않고, 커서를 둔 적이 없을 때처럼 끝에 넣는다.
    const selectedByTab = visit.current === 'focused' && start === 0 && end === length
    if (visit.current === 'never' || selectedByTab) start = end = length
    const next = outputTemplate.slice(0, start) + token + outputTemplate.slice(end)
    settings.editTemplate(next, start + token.length)
  }

  return (
    <div>
      <div className="mb-1.5 flex flex-wrap items-center justify-between gap-2">
        <label
          htmlFor="settings-output-template-input"
          className="text-meta font-medium text-secondary"
        >
          {text['settings.outputTemplate.label']}
        </label>
        <button
          id="settings-output-template-reset"
          type="button"
          disabled={busy || outputTemplate === defaultOutputTemplate}
          onClick={() => settings.editTemplate(defaultOutputTemplate, defaultOutputTemplate.length)}
          className="h-6 rounded-sm px-1.5 text-meta font-medium whitespace-nowrap text-accent hover:bg-hover disabled:pointer-events-none disabled:text-disabled-text"
        >
          {text['settings.outputTemplate.reset']}
        </button>
      </div>
      <input
        ref={input}
        id="settings-output-template-input"
        type="text"
        dir="ltr"
        spellCheck={false}
        autoComplete="off"
        autoCapitalize="off"
        title={outputTemplate}
        aria-invalid={saveRefused || previewFailure?.refused === 'outputTemplate' || undefined}
        aria-describedby={
          shownFailure
            ? 'settings-output-template-error settings-output-template-help'
            : 'settings-output-template-help settings-output-template-preview'
        }
        value={outputTemplate}
        readOnly={busy}
        onFocus={() => {
          visit.current = 'focused'
        }}
        onClick={() => {
          visit.current = 'touched'
        }}
        onChange={(event) => settings.editTemplate(event.target.value)}
        onKeyDown={(event) => {
          if (event.key !== 'Tab' && event.key !== 'Shift') visit.current = 'touched'
          saveOnEnter(event, settings)
        }}
        className={`${pathInput} w-full`}
      />
      <p id="settings-output-template-help" className="mt-1.5 text-meta text-secondary">
        {text['settings.outputTemplate.help']}
      </p>
      <TokenBar disabled={busy} onPick={insert} />
      {/* 경로와 오류를 오갈 때 아래 항목이 움직이지 않게 높이를 지킨다. */}
      <div className="relative mt-2 grid min-h-[60px] grid-cols-1 [&>.callout]:pr-17">
        {shownFailure ? (
          <FailureCallout
            id="settings-output-template-error"
            failure={shownFailure}
            alertId={saveRefused ? settings.failureId : undefined}
          />
        ) : (
          <PathPreview preview={preview} hasRoot={hasRoot} />
        )}
        {/* 첫 답을 기다릴 때는 경로 자리에 나온다. 오류는 이 자리를 늘 비워 둔다. */}
        {settings.previewSlow && preview && (
          <span className="absolute top-[9px] right-2.5 text-meta text-muted">
            {text['settings.outputTemplate.previewCalculating']}
          </span>
        )}
      </div>
    </div>
  )
}

const tokens = [
  'artist',
  'title',
  'id',
  'group',
  'parody',
  'character',
  'language',
  'category',
] as const

/** Tab으로는 한 번만 멈추고, 안에서는 화살표로 옮겨 다닌다. */
function TokenBar({ disabled, onPick }: { disabled: boolean; onPick(token: string): void }) {
  const [current, setCurrent] = useState(0)

  function handleKey(event: KeyboardEvent<HTMLElement>) {
    const last = tokens.length - 1
    let next: number
    if (event.key === 'ArrowRight' || event.key === 'ArrowDown') {
      next = current === last ? 0 : current + 1
    } else if (event.key === 'ArrowLeft' || event.key === 'ArrowUp') {
      next = current === 0 ? last : current - 1
    } else if (event.key === 'Home') next = 0
    else if (event.key === 'End') next = last
    else return
    event.preventDefault()
    event.currentTarget.querySelectorAll('button')[next]!.focus()
  }

  return (
    <div
      role="toolbar"
      aria-label={text['settings.outputTemplate.tokensAria']}
      onKeyDown={handleKey}
      className="mt-2 flex flex-wrap gap-1.5"
    >
      {tokens.map((name, index) => (
        <button
          key={name}
          type="button"
          tabIndex={index === current ? 0 : -1}
          disabled={disabled}
          onFocus={() => setCurrent(index)}
          onClick={() => onPick(`{${name}}`)}
          className="inline-flex h-[26px] items-center gap-1 rounded-sm border border-control bg-subtle px-2 text-meta whitespace-nowrap text-secondary hover:bg-hover disabled:pointer-events-none disabled:border-divider disabled:bg-disabled disabled:text-disabled-text"
        >
          <code dir="ltr" className={`font-mono ${disabled ? '' : 'text-primary'}`}>
            {`{${name}}`}
          </code>{' '}
          <span>{text[`settings.outputTemplate.token.${name}`]}</span>
        </button>
      ))}
    </div>
  )
}

function PathPreview({
  preview,
  hasRoot,
}: {
  preview: SettingsEditor['preview']
  hasRoot: boolean
}) {
  const answer = hasRoot && preview && 'path' in preview ? preview : null
  const note = !hasRoot
    ? text['settings.outputTemplate.previewNeedsRoot']
    : preview
      ? text['settings.outputTemplate.previewInvalidRoot']
      : text['settings.outputTemplate.previewCalculating']

  return (
    <div
      id="settings-output-template-preview"
      className="rounded-sm border border-divider bg-subtle px-2.5 py-2 text-meta text-muted"
    >
      <p className="font-medium text-secondary">{text['settings.outputTemplate.previewLabel']}</p>
      {answer === null ? (
        <p className="mt-1">{note}</p>
      ) : (
        <code dir="ltr" className="path mt-1 block text-primary">
          {answer.path}
        </code>
      )}
      {answer?.outputMode === 'folderAndCbz' && (
        <p className="mt-1 text-secondary">{text['settings.outputTemplate.previewBothNote']}</p>
      )}
    </div>
  )
}

function Callout({ id, settings }: { id: string; settings: SettingsEditor }) {
  return (
    <FailureCallout id={id} failure={settings.failure!} alertId={settings.failureId} />
  )
}
