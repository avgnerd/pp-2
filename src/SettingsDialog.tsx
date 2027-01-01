import {
  type KeyboardEvent,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import { type BackendAdapter, type ConcurrencyLimit, defaultOutputTemplate } from './backend'
import { dangerButton, primaryButton, secondaryButton } from './buttons'
import { ConfirmBar } from './ConfirmBar'
import { Dialog } from './Dialog'
import { FailureCallout } from './ErrorDetails'
import { isComposing } from './keyboard'
import { text } from './text'
import { type FocusTarget, type SettingsEditor, useSettings, usesProxyAddress } from './useSettings'

/** 설정. 호출하는 쪽이 `inert`로 만든 메인 창 위에 연다. */
export function SettingsDialog({
  backend,
  onClose,
  onSaved,
  onHistoryReset,
}: {
  backend: BackendAdapter
  onClose(): void
  /** Closes as well, after a successful save. */
  onSaved(): void
  /** **Completed History**를 지웠다. */
  onHistoryReset(): void
}) {
  const settings = useSettings(backend, { onClose, onSaved, onHistoryReset })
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

  return (
    <Dialog
      element={dialog}
      id="settings-dialog"
      title={text['settings.title']}
      closeLabel={text['settings.closeAria']}
      closeDisabled={busy}
      onClose={settings.dismiss}
      onEscape={() => {
        if (confirming) settings.keepEditing()
        else if (settings.history === 'confirming') settings.keepHistory()
        else settings.dismiss()
      }}
      onBackdropPress={() => {
        // The second click of a double-click is no answer to the question.
        if (!confirming) settings.dismiss()
      }}
    >
      <div className="min-h-0 flex-1 overflow-y-auto p-4">
        {phase === 'loading' ? (
          <p aria-busy="true" className="py-6 text-center text-muted">
            {text['settings.loading']}
          </p>
        ) : phase === 'load_error' || phase === 'retrying' ? (
          <LoadError settings={settings} />
        ) : (
          <>
            <SettingsForm settings={settings} />
            <HistoryGroup settings={settings} />
          </>
        )}
      </div>
      {confirming ? <DiscardPrompt settings={settings} /> : <Actions settings={settings} />}
    </Dialog>
  )
}

const focusIds: Record<Exclude<FocusTarget, 'dialog'>, string> = {
  retry: 'settings-retry',
  downloadRoot: 'settings-download-root-input',
  outputTemplate: 'settings-output-template-input',
  browse: 'settings-download-root-browse',
  save: 'settings-save',
  keepEditing: 'settings-keep-editing',
  resetHistory: 'settings-history-reset',
  maxConcurrentJobs: 'settings-concurrency-jobs-input',
  maxConcurrentSlidesPerJob: 'settings-concurrency-slides-input',
  maxConcurrentRequests: 'settings-concurrency-requests-input',
  listingBatchPages: 'settings-listing-batch-pages-input',
  proxyAddress: 'settings-proxy-address-input',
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

/** `저장` 버튼으로 함께 저장하는 묶음들. */
function SettingsForm({ settings }: { settings: SettingsEditor }) {
  return (
    <form
      id="settings-form"
      noValidate
      aria-busy={settings.busy}
      onSubmit={(event) => {
        event.preventDefault()
        settings.save()
      }}
    >
      <StorageGroup settings={settings} />
      <ConcurrencyGroup settings={settings} />
      <ListingGroup settings={settings} />
      <ProxyGroup settings={settings} />
      {settings.failure?.source === 'save' && (
        <div className="mt-4">
          <Callout id="settings-save-error" settings={settings} />
        </div>
      )}
    </form>
  )
}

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
      <div className="flex flex-col gap-4">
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
      </div>
    </section>
  )
}

const limits: { name: ConcurrencyLimit; key: 'jobs' | 'slides' | 'requests'; values: number[] }[] = [
  { name: 'maxConcurrentJobs', key: 'jobs', values: [1, 2, 3, 4, 5] },
  { name: 'maxConcurrentSlidesPerJob', key: 'slides', values: [1, 2, 3, 4, 5, 6, 7, 8, 9, 10] },
  { name: 'maxConcurrentRequests', key: 'requests', values: [8, 9, 10, 11, 12] },
]

function ConcurrencyGroup({ settings }: { settings: SettingsEditor }) {
  const { busy, failure } = settings

  return (
    <section
      aria-labelledby="settings-group-concurrency"
      className="mt-5 border-t border-divider pt-5"
    >
      <h3 id="settings-group-concurrency" className="mb-1 text-row-title">
        {text['settings.group.concurrency']}
      </h3>
      <p id="settings-concurrency-scope-help" className="mb-4 text-meta text-secondary">
        {text['settings.concurrency.scopeHelp']}
      </p>
      <div className="flex flex-col gap-4">
        {limits.map(({ name, key, values }) => {
          const id = `settings-concurrency-${key}`
          const refused = failure?.source === name
          // 묶음 안내는 묶음에 들어올 때 한 번만 읽는다.
          const help = key === 'jobs' ? `${id}-help settings-concurrency-scope-help` : `${id}-help`
          return (
            <SelectRow
              key={key}
              id={id}
              label={text[`settings.concurrency.${key}.label`]}
              help={text[`settings.concurrency.${key}.help`]}
              values={values}
              value={settings.limits[name]}
              refused={refused}
              describedBy={refused ? `settings-concurrency-error ${help}` : help}
              disabled={busy}
              onChange={(value) => settings.setLimit(name, value)}
            />
          )
        })}
      </div>
      {limits.some(({ name }) => name === failure?.source) && (
        <div className="mt-2">
          <Callout id="settings-concurrency-error" settings={settings} />
        </div>
      )}
    </section>
  )
}

const batchPages = Array.from({ length: 50 }, (_, index) => index + 1)

function ListingGroup({ settings }: { settings: SettingsEditor }) {
  const id = 'settings-listing-batch-pages'
  const refused = settings.failure?.source === 'listingBatchPages'

  return (
    <section aria-labelledby="settings-group-listing" className="mt-5 border-t border-divider pt-5">
      <h3 id="settings-group-listing" className="mb-3 text-row-title">
        {text['settings.group.listing']}
      </h3>
      <SelectRow
        id={id}
        label={text['settings.listing.batchPages.label']}
        help={text['settings.listing.batchPages.help']}
        values={batchPages}
        value={settings.listingBatchPages}
        refused={refused}
        describedBy={refused ? `${id}-error ${id}-help` : `${id}-help`}
        disabled={settings.busy}
        onChange={settings.setListingBatchPages}
      />
      {refused && (
        <div className="mt-2">
          <Callout id={`${id}-error`} settings={settings} />
        </div>
      )}
    </section>
  )
}

const proxyModes = ['system', 'direct', 'http', 'socks5'] as const

function ProxyGroup({ settings }: { settings: SettingsEditor }) {
  return (
    <section aria-labelledby="settings-group-proxy" className="mt-5 border-t border-divider pt-5">
      <h3 id="settings-group-proxy" className="mb-1 text-row-title">
        {text['settings.group.proxy']}
      </h3>
      <p id="settings-proxy-scope-help" className="mb-4 text-meta text-secondary">
        {text['settings.proxy.scopeHelp']}
      </p>
      <fieldset aria-describedby="settings-proxy-scope-help" className="min-w-0">
        <legend className="mb-1.5 text-meta font-medium text-secondary">
          {text['settings.proxy.mode.label']}
        </legend>
        <div className="flex flex-col gap-2">
          {proxyModes.map((mode) => (
            <Choice
              key={mode}
              type="radio"
              name="proxy-mode"
              value={mode}
              id={`settings-proxy-mode-${mode}`}
              label={text[`settings.proxy.mode.${mode}.label`]}
              help={
                mode === 'system' || mode === 'direct'
                  ? text[`settings.proxy.mode.${mode}.help`]
                  : undefined
              }
              checked={settings.proxyMode === mode}
              disabled={settings.busy}
              onChange={() => settings.setProxyMode(mode)}
            />
          ))}
        </div>
      </fieldset>
      {usesProxyAddress(settings.proxyMode) && <ProxyAddressField settings={settings} />}
    </section>
  )
}

function ProxyAddressField({ settings }: { settings: SettingsEditor }) {
  const { proxyAddress, busy, failure } = settings
  const id = 'settings-proxy-address'
  const refused = failure?.source === 'proxyAddress'

  return (
    <div className="mt-4">
      <label
        htmlFor={`${id}-input`}
        className="mb-1.5 block w-fit text-meta font-medium text-secondary"
      >
        {text['settings.proxy.address.label']}
      </label>
      <input
        id={`${id}-input`}
        type="text"
        dir="ltr"
        spellCheck={false}
        autoComplete="off"
        autoCapitalize="off"
        placeholder={text['settings.proxy.address.placeholder']}
        title={proxyAddress}
        aria-invalid={refused || undefined}
        aria-describedby={refused ? `${id}-error ${id}-help` : `${id}-help`}
        value={proxyAddress}
        readOnly={busy}
        onChange={(event) => settings.editProxyAddress(event.target.value)}
        onKeyDown={(event) => saveOnEnter(event, settings)}
        className={`${pathInput} w-full placeholder:text-muted`}
      />
      <p id={`${id}-help`} className="mt-1.5 text-meta text-secondary">
        {text['settings.proxy.address.help']}
      </p>
      {refused && (
        <div className="mt-2">
          <Callout id={`${id}-error`} settings={settings} />
        </div>
      )}
    </div>
  )
}

/** 왼쪽에 레이블과 설명, 오른쪽에 숫자를 고르는 선택 상자가 있는 행. */
function SelectRow({
  id,
  label,
  help,
  values,
  value,
  refused,
  describedBy,
  disabled,
  onChange,
}: {
  id: string
  label: string
  help: string
  values: number[]
  value: number
  refused: boolean
  describedBy: string
  disabled: boolean
  onChange(value: number): void
}) {
  return (
    <div className="flex items-start justify-between gap-3">
      <div className="min-w-0 flex-1">
        <label htmlFor={`${id}-input`} className={controlLabel(disabled)}>
          {label}
        </label>
        <p id={`${id}-help`} className="mt-0.5 text-meta text-secondary">
          {help}
        </p>
      </div>
      <select
        id={`${id}-input`}
        aria-invalid={refused || undefined}
        aria-describedby={describedBy}
        value={value}
        disabled={disabled}
        onChange={(event) => onChange(Number(event.target.value))}
        onKeyDown={ignoreEnter}
        className="h-9 min-w-[84px] shrink-0 rounded-md border border-control bg-card px-2.5 text-body text-primary hover:bg-hover disabled:border-divider disabled:bg-disabled disabled:text-disabled-text aria-invalid:border-2 aria-invalid:border-failed-border aria-invalid:px-[9px]"
      >
        {values.map((choice) => (
          <option key={choice} value={choice}>
            {choice}
          </option>
        ))}
      </select>
    </div>
  )
}

/** 저장하는 설정이 아니므로 폼 밖에 둔다. */
function HistoryGroup({ settings }: { settings: SettingsEditor }) {
  const { history, historyFailure, busy } = settings
  const resetting = history === 'resetting'
  const confirming = resetting || history === 'confirming'

  return (
    <section
      aria-labelledby="settings-group-history"
      className="mt-5 border-t border-divider pt-5"
    >
      <h3 id="settings-group-history" className="mb-1 text-row-title">
        {text['settings.group.history']}
      </h3>
      <p id="settings-history-help" className="mb-3 text-meta text-secondary">
        {text['settings.history.help']}
      </p>
      <button
        id="settings-history-reset"
        type="button"
        aria-describedby="settings-history-help"
        aria-expanded={confirming}
        disabled={busy}
        onClick={history === 'confirming' ? settings.keepHistory : settings.askToResetHistory}
        className={secondaryButton}
      >
        {text['settings.history.reset']}
      </button>
      {confirming && (
        <ConfirmBar
          prompt={text['settings.history.confirmPrompt']}
          keep={text['settings.history.keep']}
          confirm={text[resetting ? 'settings.history.resetting' : 'settings.history.confirm']}
          busy={resetting}
          spacing="mt-2.5 px-3 py-2.5"
          onKeep={settings.keepHistory}
          onConfirm={settings.resetHistory}
        />
      )}
      {history === 'done' && (
        // 공유 알림 영역이 읽으므로 여기서는 읽지 않는다.
        <p className="summary mt-2 rounded-sm bg-done px-2.5 py-2 text-meta font-medium text-done-text">
          {text['settings.history.done']}
        </p>
      )}
      {historyFailure && (
        <div className="mt-2">
          <FailureCallout
            id="settings-history-error"
            failure={historyFailure.failure}
            alertId={historyFailure.id}
          />
        </div>
      )}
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

/** 체크 상자나 라디오. 설명이 딸릴 수 있다. */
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
  help?: string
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
        aria-describedby={help && `${id}-help`}
        checked={checked}
        disabled={disabled}
        onChange={(event) => onChange(event.target.checked)}
        onKeyDown={ignoreEnter}
        className="mt-0.5 size-4 shrink-0 accent-accent"
      />
      <div className="min-w-0 flex-1">
        <label
          htmlFor={`${id}-input`}
          className={controlLabel(disabled)}
        >
          {label}
        </label>
        {help && (
          <p id={`${id}-help`} className="mt-0.5 text-meta text-secondary">
            {help}
          </p>
        )}
      </div>
    </div>
  )
}

const controlLabel = (disabled: boolean) =>
  `block w-fit text-body font-medium ${disabled ? 'text-secondary' : 'cursor-pointer text-primary'}`

/** 막지 않으면 브라우저가 폼을 제출한다. */
function ignoreEnter(event: KeyboardEvent) {
  if (event.key === 'Enter') event.preventDefault()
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
