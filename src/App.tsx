import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { BackendAdapter, JobStatus } from './backend'
import { headerButton, primaryButton } from './buttons'
import { ClearanceBadge } from './ClearanceBadge'
import { DropOverlay } from './DropOverlay'
import { HoldBanner } from './HoldBanner'
import { JobRow } from './JobRow'
import { isActive, isCancellable, visibleHold } from './job'
import { bar, column } from './layout'
import { SettingsDialog } from './SettingsDialog'
import { SubmitForm } from './SubmitForm'
import { text } from './text'
import { useClearance } from './useClearance'
import { type Downloader, useDownloader } from './useDownloader'
import { useIntake } from './useIntake'
import { useWindowDrop } from './useWindowDrop'

export function App({ backend }: { backend: BackendAdapter }) {
  const downloader = useDownloader(backend)
  const ready = downloader.phase === 'ready'
  const [inSettings, setInSettings] = useState(false)
  const intake = useIntake(downloader, inSettings)
  const hold = ready ? visibleHold(downloader) : null
  const clearance = useClearance(backend, {
    connected: ready,
    required: downloader.hold?.kind === 'clearanceRequired',
    held: hold?.kind === 'clearanceRequired',
    tell: downloader.tell,
  })
  const dragged = useWindowDrop({
    accepting: ready && !intake.pending && !inSettings,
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
  const wasInSettings = useRef(false)
  // The button can take the focus only once the main window is no longer inert.
  useLayoutEffect(() => {
    if (wasInSettings.current && !inSettings) settingsButton.current?.focus()
    wasInSettings.current = inSettings
  }, [inSettings])

  function openSettings() {
    setInSettings(true)
    clearance.pauseNews()
    downloader.pauseJobNews()
  }

  function closeSettings() {
    setInSettings(false)
    // 이 순서대로 이어서 읽힌다.
    clearance.resumeNews()
    downloader.resumeJobNews()
  }

  return (
    <div className="h-full font-sans text-body">
      <div inert={inSettings} aria-hidden={inSettings || undefined} className="flex h-full flex-col">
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
              <SubmitForm disabled={!ready} covered={inSettings} intake={intake} />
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
                    covered={inSettings}
                    popoverOpen={clearance.popover !== 'closed'}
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
          onSaved={() => {
            downloader.tell(text['sr.settingsSaved'])
            closeSettings()
          }}
        />
      )}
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
}: {
  downloader: Downloader
  /** 대기열이 보류되어 작업들이 기다린다. */
  held: boolean
  covered: boolean
  popoverOpen: boolean
}) {
  const { jobs } = downloader
  /** 취소해도 되는지 묻고 있는 작업. 한 번에 하나뿐이다. */
  const [confirmingId, setConfirmingId] = useState<string | null>(null)
  const stillAsking =
    !covered && jobs.some((job) => job.id === confirmingId && isCancellable(job))
  // 감추기만 하면, 끝난 작업을 재시도할 때 다시 나타난다.
  if (confirmingId !== null && !stillAsking) setConfirmingId(null)

  const count = (status: JobStatus) => jobs.filter((job) => job.status === status).length
  const active = jobs.filter((job) => isActive(job.status)).length
  const paused = count('paused')
  const completed = count('completed')
  const failed = count('failed')
  const cancelled = count('cancelled')
  const summary = [
    active > 0 && text[held ? 'queue.summaryHeld' : 'queue.summaryActive'](active),
    paused > 0 && text['queue.summaryPaused'](paused),
    completed > 0 && text['queue.summaryCompleted'](completed),
    failed > 0 && text['queue.summaryFailed'](failed),
    cancelled > 0 && text['queue.summaryCancelled'](cancelled),
  ].filter(Boolean)

  return (
    <>
      <div className="flex min-h-8 flex-wrap items-baseline gap-x-2 gap-y-1 pb-2 whitespace-nowrap">
        <h2 id="queue-heading" className="text-body font-semibold">
          {text['queue.heading']}
        </h2>
        <span className="text-meta text-secondary">{jobs.length}</span>
        <span className="ml-auto text-meta text-secondary">{summary.join(', ')}</span>
      </div>
      <ul
        role="list"
        className="divide-y divide-divider rounded-lg border border-divider bg-card"
      >
        {/* Never sort by id: ids are opaque, and the order is guaranteed. */}
        {[...jobs].reverse().map((job) => (
          <JobRow
            key={job.id}
            job={job}
            held={held && isActive(job.status)}
            downloader={downloader}
            confirming={job.id === confirmingId}
            onConfirming={(confirming) =>
              setConfirmingId((id) => (confirming ? job.id : id === job.id ? null : id))
            }
            covered={covered}
            popoverOpen={popoverOpen}
          />
        ))}
      </ul>
    </>
  )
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
