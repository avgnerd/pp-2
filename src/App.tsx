import { type ReactNode, useEffect, useRef } from 'react'
import type { BackendAdapter } from './backend'
import { JobRow } from './JobRow'
import { primaryButton, SubmitForm } from './SubmitForm'
import { text } from './text'
import { type Downloader, useDownloader } from './useDownloader'

export function App({ backend }: { backend: BackendAdapter }) {
  const downloader = useDownloader(backend)
  const ready = downloader.phase === 'ready'
  const populated = ready && downloader.jobs.length > 0

  return (
    <div className="flex h-full flex-col font-sans text-body">
      <header className="h-11 shrink-0 border-b border-divider bg-card">
        <div className={`${column} flex h-full items-center px-4`}>
          <h1 className="text-title">{text['app.title']}</h1>
        </div>
      </header>
      <main className="flex min-h-0 flex-1 flex-col">
        <section
          aria-label={text['input.sectionAriaLabel']}
          className="shrink-0 border-b border-divider"
        >
          <div className={`${column} px-4 py-3`}>
            <SubmitForm disabled={!ready} />
          </div>
        </section>
        <section aria-labelledby="queue-heading" className="flex min-h-0 flex-1 flex-col">
          <div
            className="min-h-0 flex-1 overflow-y-auto [scrollbar-gutter:stable]"
          >
            <div className={`${column} min-h-full p-4 ${populated ? '' : 'flex flex-col'}`}>
              {populated ? (
                <Queue downloader={downloader} />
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
    </div>
  )
}

/** Keeps titles and badges close enough to scan on very wide windows. */
const column = 'mx-auto w-full max-w-[1120px]'

function Queue({ downloader: { jobs } }: { downloader: Downloader }) {
  return (
    <>
      <h2 id="queue-heading">{text['queue.heading']}</h2>
      <ul role="list">
        {[...jobs].reverse().map((job) => (
          <JobRow key={job.id} job={job} />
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
          <p className="mt-2 text-secondary">{text['empty.body']}</p>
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
