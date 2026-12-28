import { type ReactNode, type RefObject, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { BackendAdapter, JobCommand, JobStatus } from './backend'
import { headerButton, primaryButton, rowButton } from './buttons'
import { ClearanceBadge } from './ClearanceBadge'
import { DropOverlay } from './DropOverlay'
import { DuplicateDialog } from './DuplicateDialog'
import { DismissButton, FailureCallout } from './ErrorDetails'
import { explain } from './failure'
import { useFocusLoss } from './focus'
import { HoldBanner } from './HoldBanner'
import { JobRow } from './JobRow'
import { isActive, lastCommand, mainCommand, visibleHold } from './job'
import { bar, column } from './layout'
import { useRepeatGuard } from './repeats'
import { SettingsDialog } from './SettingsDialog'
import { SubmitForm } from './SubmitForm'
import { storageErrorText, text } from './text'
import { useClearance } from './useClearance'
import { type Downloader, useDownloader } from './useDownloader'
import { useIntake } from './useIntake'
import { useRefusal } from './useRefusal'
import { useWindowDrop } from './useWindowDrop'

export function App({ backend }: { backend: BackendAdapter }) {
  const downloader = useDownloader(backend)
  const ready = downloader.phase === 'ready'
  const [inSettings, setInSettings] = useState(false)
  const intake = useIntake(downloader, {
    covered: inSettings,
    onAsk: pauseNews,
    onAnswered: resumeNews,
  })
  // 설정이 열려 있으면 닫힐 때까지 묻지 않는다.
  const dialog = inSettings ? 'settings' : intake.question ? 'duplicates' : null
  const covered = dialog !== null
  const hold = ready ? visibleHold(downloader) : null
  const clearance = useClearance(backend, {
    connected: ready,
    required: downloader.hold?.kind === 'clearanceRequired',
    held: hold?.kind === 'clearanceRequired',
    tell: downloader.tell,
  })
  const dragged = useWindowDrop({
    accepting: ready && !intake.pending && !covered,
    ownField: '#article-url-input',
    onDrop: (dropped) => {
      clearance.close()
      intake.submitDropped(dropped)
    },
  })
  const dragging = dragged !== null
  const { close: closeClearance } = clearance
  useLayoutEffect(() => {
    if (dragging) closeClearance()
  }, [dragging, closeClearance])
  const populated = ready && downloader.jobs.length > 0

  // Bring added jobs into view. Nothing else moves the scroll position.
  const queue = useRef<HTMLDivElement>(null)
  useLayoutEffect(() => {
    if (queue.current) queue.current.scrollTop = 0
  }, [downloader.additionCount])

  const settingsButton = useRef<HTMLButtonElement>(null)
  const input = useRef<HTMLTextAreaElement>(null)
  const lastDialog = useRef(dialog)
  // They can take the focus only once the main window is no longer inert.
  useLayoutEffect(() => {
    if (!dialog && lastDialog.current === 'settings') settingsButton.current?.focus()
    if (!dialog && lastDialog.current === 'duplicates') input.current?.focus()
    lastDialog.current = dialog
  }, [dialog])

  function openSettings() {
    setInSettings(true)
    pauseNews()
  }

  function closeSettings() {
    setInSettings(false)
    // 기다리던 물음이 있으면 바로 이어서 열린다.
    if (!intake.question) resumeNews()
  }

  function pauseNews() {
    clearance.pauseNews()
    downloader.pauseJobNews()
  }

  function resumeNews() {
    // 이 순서대로 이어서 읽힌다.
    clearance.resumeNews()
    downloader.resumeJobNews()
  }

  const repeatGuard = useRepeatGuard()

  return (
    <div {...repeatGuard} className="h-full font-sans text-body">
      <div inert={covered} aria-hidden={covered || undefined} className="flex h-full flex-col">
        {/* `bar`와 달리 넘치는 것을 자르지 않는다. 팝오버가 아래로 나온다. */}
        <header className="flex h-11 shrink-0 border-b border-divider bg-card">
          <div className={`${column} relative flex h-full min-w-0 items-center gap-4 px-4`}>
            <h1 className="shrink-0 text-title whitespace-nowrap">{text['app.title']}</h1>
            <div className="ml-auto flex min-w-0 items-center gap-2">
              <ClearanceBadge clearance={clearance} disabled={!ready} />
              <button
                ref={settingsButton}
                type="button"
                aria-haspopup="dialog"
                disabled={!ready}
                onClick={openSettings}
                className={headerButton}
              >
                {text['header.settings']}
              </button>
            </div>
          </div>
          {/* 스크롤 영역만 스크롤바 자리를 남길 수 있으므로, 자리만 차지하게 둔다. */}
          <div aria-hidden="true" className="shrink-0 overflow-hidden [scrollbar-gutter:stable]" />
        </header>
        <main className="flex min-h-0 flex-1 flex-col">
          <section
            aria-label={text['input.sectionAriaLabel']}
            className={`${bar} border-divider`}
          >
            <div className={`${column} px-4 py-3`}>
              <SubmitForm input={input} disabled={!ready} covered={covered} intake={intake} />
            </div>
          </section>
          {hold && (
            <HoldBanner
              key={hold.kind}
              hold={hold}
              clearance={clearance}
              onFocusLost={() => queue.current?.focus()}
            />
          )}
          <section aria-labelledby="queue-heading" className="flex min-h-0 flex-1 flex-col">
            <div
              ref={queue}
              {...(populated && {
                role: 'group',
                tabIndex: 0,
                'aria-label': text['queue.listAriaLabel'],
              })}
              className="min-h-0 flex-1 -outline-offset-2 overflow-y-auto [scrollbar-gutter:stable]"
            >
              <div className={`${column} min-h-full p-4 ${populated ? '' : 'flex flex-col'}`}>
                {populated ? (
                  <Queue
                    downloader={downloader}
                    held={hold !== null}
                    covered={covered}
                    popoverOpen={clearance.popover !== 'closed'}
                    onFocusLost={() => queue.current?.focus()}
                    onEmptied={() => input.current?.focus()}
                  />
                ) : (
                  <>
                    <h2 id="queue-heading" className="sr-only">
                      {text['queue.heading']}
                    </h2>
                    <div className="m-auto">
                      <QueuePlaceholder downloader={downloader} />
                    </div>
                  </>
                )}
              </div>
            </div>
          </section>
        </main>
        {dragged && <DropOverlay content={dragged} />}
      </div>
      {inSettings && (
        <SettingsDialog
          backend={backend}
          onClose={closeSettings}
          onHistoryReset={() => downloader.tell(text['sr.historyReset'])}
          onSaved={() => {
            downloader.tell(text['sr.settingsSaved'])
            closeSettings()
          }}
        />
      )}
      {dialog === 'duplicates' && <DuplicateDialog question={intake.question!} />}
      {/* Outside the main window, so that it is never inert. */}
      <div role="status" aria-live="polite" aria-atomic="true" className="sr-only">
        <p key={downloader.announcement.id}>{downloader.announcement.text}</p>
      </div>
    </div>
  )
}

function Queue({
  downloader,
  held,
  covered,
  popoverOpen,
  onFocusLost,
  onEmptied,
}: {
  downloader: Downloader
  /** 대기열이 보류되어 작업들이 기다린다. */
  held: boolean
  covered: boolean
  popoverOpen: boolean
  /** 초점을 가진 버튼을 더는 쓸 수 없는데, 작업은 남아 있다. */
  onFocusLost(): void
  /** 초점을 가진 채 마지막 작업까지 사라진다. */
  onEmptied(): void
}) {
  const { jobs } = downloader
  // Never sort by id: ids are opaque, and the order is guaranteed.
  const newestFirst = [...jobs].reverse()
  /** 실행해도 되는지 묻고 있는 명령과 그 작업. 한 번에 하나뿐이다. */
  const [asked, setAsked] = useState<{ jobId: string; command: JobCommand } | null>(null)
  const stillAsking =
    !covered &&
    jobs.some(
      (job) =>
        job.id === asked?.jobId &&
        (mainCommand(job) === asked.command || lastCommand(job) === asked.command),
    )
  // 감추기만 하면, 끝난 작업을 재시도할 때 다시 나타난다.
  if (asked !== null && !stillAsking) setAsked(null)

  const whole = useRef<HTMLDivElement>(null)
  useFocusLoss(whole, onEmptied)
  const list = useRef<HTMLUListElement>(null)
  const loseRowFocus = useRowFocus(list, newestFirst.map(({ id }) => id))

  const [clearing, setClearing] = useState(false)
  const { refusal, refuse, dismissRefusal } = useRefusal(covered, downloader.tellAboutJob)
  const clearButton = useRef<HTMLButtonElement>(null)

  async function clearCompleted() {
    setAsked(null)
    setClearing(true)
    dismissRefusal()
    try {
      await downloader.clearCompleted()
    } catch (reason) {
      const failure = explain(reason, (error) => storageErrorText('clearCompleted', error))
      refuse(failure, text['sr.clearCompletedFailed'](failure.message))
    } finally {
      setClearing(false)
    }
  }

  const count = (status: JobStatus) => jobs.filter((job) => job.status === status).length
  const active = jobs.filter((job) => isActive(job.status)).length
  const paused = count('paused')
  const completed = count('completed')
  const failed = count('failed')
  const cancelled = count('cancelled')
  const nothingToClear = completed === 0 && !clearing
  useLayoutEffect(() => {
    if (nothingToClear && document.activeElement === clearButton.current) onFocusLost()
  })
  const summary = [
    active > 0 && text[held ? 'queue.summaryHeld' : 'queue.summaryActive'](active),
    paused > 0 && text['queue.summaryPaused'](paused),
    completed > 0 && text['queue.summaryCompleted'](completed),
    failed > 0 && text['queue.summaryFailed'](failed),
    cancelled > 0 && text['queue.summaryCancelled'](cancelled),
  ].filter(Boolean)

  return (
    <div ref={whole}>
      <div className="flex min-h-8 flex-wrap items-baseline gap-x-2 gap-y-1 pb-2 whitespace-nowrap">
        <h2 id="queue-heading" className="text-body font-semibold">
          {text['queue.heading']}
        </h2>
        <span className="text-meta text-secondary">{jobs.length}</span>
        <span className="ml-auto text-meta text-secondary">{summary.join(', ')}</span>
        <button
          ref={clearButton}
          type="button"
          title={text['queue.clearCompletedTooltip']}
          disabled={nothingToClear}
          aria-disabled={clearing || undefined}
          aria-busy={clearing || undefined}
          onClick={clearing ? undefined : clearCompleted}
          className={rowButton}
        >
          {clearing && <span aria-hidden="true" className="spinner" />}
          {text[clearing ? 'queue.clearingCompleted' : 'queue.clearCompleted']}
        </button>
      </div>
      {refusal && (
        <div className="mb-2">
          <FailureCallout failure={refusal.failure} alertId={refusal.alertId}>
            <DismissButton
              label={text['action.errorDismissAria']}
              onDismiss={dismissRefusal}
              onFocusLost={() => clearButton.current?.focus()}
            />
          </FailureCallout>
        </div>
      )}
      <ul
        ref={list}
        role="list"
        className="divide-y divide-divider rounded-lg border border-divider bg-card"
      >
        {newestFirst.map((job) => (
          <JobRow
            key={job.id}
            job={job}
            held={held && isActive(job.status)}
            downloader={downloader}
            confirming={job.id === asked?.jobId ? asked.command : null}
            onConfirming={(command) =>
              setAsked((now) =>
                command ? { jobId: job.id, command } : now?.jobId === job.id ? null : now,
              )
            }
            blocked={clearing && job.status === 'completed'}
            covered={covered}
            popoverOpen={popoverOpen}
            onFocusLost={() => loseRowFocus(job.id)}
          />
        ))}
      </ul>
    </div>
  )
}

/**
 * 초점을 가진 행이 사라지면 바로 아래에 남은 행으로, 없으면 위의 행으로 옮긴다.
 * 버튼이 아니라 행이 받으므로, 키를 연달아 눌러도 다음 작업에는 아무 일도 없다.
 * 행이 사라지기 직전에 부를 함수를 돌려준다.
 */
function useRowFocus(list: RefObject<HTMLUListElement | null>, ids: string[]) {
  const shown = useRef(ids)
  const lost = useRef<string | null>(null)
  useLayoutEffect(() => {
    if (lost.current !== null) {
      const at = shown.current.indexOf(lost.current)
      const nearest = [...shown.current.slice(at), ...shown.current.slice(0, at).reverse()]
      const next = nearest.find((id) => ids.includes(id))
      if (next) (list.current!.children[ids.indexOf(next)] as HTMLElement).focus()
      lost.current = null
    }
    shown.current = ids
  })
  return (id: string) => {
    lost.current = id
  }
}

/** What stands in for the list while there is nothing to list. */
function QueuePlaceholder({ downloader }: { downloader: Downloader }) {
  switch (downloader.phase) {
    case 'booting':
      return (
        <p aria-busy="true" className="text-muted">
          {text['boot.loading']}
        </p>
      )
    case 'ready':
      return (
        <Card title={text['empty.title']}>
          <p className="mt-2 text-balance text-secondary">{text['empty.body']}</p>
        </Card>
      )
    case 'unreachable':
    case 'reconnecting':
      return <Unreachable downloader={downloader} />
  }
}

function Unreachable({ downloader }: { downloader: Downloader }) {
  const button = useRef<HTMLButtonElement>(null)
  const reconnecting = downloader.phase === 'reconnecting'

  useEffect(() => {
    if (!reconnecting) button.current?.focus()
  }, [reconnecting])

  return (
    <Card title={text['boot.error.title']} role="alert">
      <p className="mt-2 text-secondary">{text['boot.error.body']}</p>
      {downloader.failureDetail && (
        <p
          lang="en"
          className="mt-3 w-full rounded-sm bg-subtle px-2 py-1.5 font-mono text-tech wrap-anywhere text-muted"
        >
          {downloader.failureDetail}
        </p>
      )}
      <button
        ref={button}
        type="button"
        disabled={reconnecting}
        onClick={downloader.reconnect}
        className={`${primaryButton} mt-4 min-w-[112px]`}
      >
        {reconnecting ? text['boot.error.retrying'] : text['boot.error.retry']}
      </button>
    </Card>
  )
}

function Card({ title, role, children }: { title: string; role?: 'alert'; children: ReactNode }) {
  return (
    <div
      role={role}
      className="flex max-w-[440px] flex-col items-center rounded-lg border border-divider bg-card p-6 text-center"
    >
      <h3 className="text-row-title">{title}</h3>
      {children}
    </div>
  )
}
