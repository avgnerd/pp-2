import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from 'react'
import type { BackendAdapter } from './backend'
import { headerButton, primaryButton } from './buttons'
import { ClearanceBadge } from './ClearanceBadge'
import { createCovers } from './covers'
import { DropOverlay } from './DropOverlay'
import { DuplicateDialog } from './DuplicateDialog'
import { HoldBanner } from './HoldBanner'
import { bar, column } from './layout'
import { ListingDialog } from './ListingDialog'
import { Queue } from './Queue'
import { useRepeatGuard } from './repeats'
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
  const intake = useIntake(downloader, {
    covered: inSettings,
    onAsk: pauseNews,
    onAnswered: resumeNews,
  })
  // 설정이 열려 있으면 닫힐 때까지 묻지 않는다.
  const dialog = inSettings
    ? 'settings'
    : intake.question
      ? 'duplicates'
      : intake.listing
        ? 'listing'
        : null
  const covered = dialog !== null
  const notice = ready ? downloader.notice : null
  const required = downloader.hold?.kind === 'clearanceRequired'
  // 작업이 없어 배너가 보이지 않아도, 읽던 목록이 인증을 기다릴 수 있다.
  const [readingListing, setReadingListing] = useState(false)
  const heldInDialog = required && readingListing
  const clearance = useClearance(backend, {
    connected: ready,
    required,
    held: notice?.kind === 'clearanceRequired' || heldInDialog,
    heldInDialog,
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

  // 엔진이 동시에 받는 만큼만 요청하도록 앱 전체가 하나를 쓴다.
  const [covers] = useState(() => createCovers(backend))
  const queue = useRef<HTMLDivElement>(null)
  const settingsButton = useRef<HTMLButtonElement>(null)
  const input = useRef<HTMLTextAreaElement>(null)
  const lastDialog = useRef(dialog)
  // 메인 창의 `inert`가 풀린 뒤에야 초점을 받을 수 있다.
  useLayoutEffect(() => {
    if (!dialog && lastDialog.current) {
      const opener = lastDialog.current === 'settings' ? settingsButton : input
      opener.current?.focus()
    }
    lastDialog.current = dialog
  }, [dialog])

  function openSettings() {
    setInSettings(true)
    pauseNews()
  }

  function closeSettings() {
    setInSettings(false)
    // 기다리던 것이 있으면 바로 이어서 열린다.
    if (!intake.question && !intake.listing) resumeNews()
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
          {notice && (
            <HoldBanner
              key={notice.kind}
              notice={notice}
              clearance={clearance}
              onFocusLost={() => queue.current?.focus()}
            />
          )}
          {populated ? (
            <Queue
              covers={covers}
              downloader={downloader}
              scroller={queue}
              held={notice !== null && notice.kind !== 'rateLimit'}
              underBanner={notice !== null}
              covered={covered}
              popoverOpen={clearance.popover !== 'closed'}
              onEmptied={() => input.current?.focus()}
            />
          ) : (
            <section
              aria-labelledby="queue-heading"
              className="flex min-h-0 flex-1 flex-col overflow-y-auto [scrollbar-gutter:stable]"
            >
              <h2 id="queue-heading" className="sr-only">
                {text['queue.heading']}
              </h2>
              <div className="m-auto p-4">
                <QueuePlaceholder downloader={downloader} />
              </div>
            </section>
          )}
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
      {dialog === 'listing' && (
        <ListingDialog
          backend={backend}
          covers={covers}
          turn={intake.listing!}
          downloader={downloader}
          clearance={clearance}
          onReading={setReadingListing}
        />
      )}
      {/* Outside the main window, so that it is never inert. */}
      <div role="status" aria-live="polite" aria-atomic="true" className="sr-only">
        <p key={downloader.announcement.id}>{downloader.announcement.text}</p>
      </div>
    </div>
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
