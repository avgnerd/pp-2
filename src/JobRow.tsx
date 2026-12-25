import type { ArticleMetadata, DownloadJob, JobStatus, Language, TagRef } from './backend'
import { jobTitle, knownProgress } from './job'
import { errorText, languageText, statusText, text } from './text'

/**
 * One Download Job: its Article, its status, and either its progress or how it
 * ended. The text column is one flex child so that a thumbnail and row actions
 * can later sit beside it.
 */
export function JobRow({ job }: { job: DownloadJob }) {
  const { metadata } = job
  const siteTitle = metadata?.title.trim() ? metadata.title : null

  return (
    <li role="listitem" className="flex px-4 py-3">
      <div className="min-w-0 flex-1">
        <div className="flex items-start gap-3">
          <p
            dir="auto"
            lang={metadata?.language.kind === 'mapped' ? metadata.language.code : undefined}
            title={siteTitle ?? job.sourceUrl}
            className="site-text line-clamp-2 min-w-0 flex-1 text-row-title"
          >
            {jobTitle(job)}
          </p>
          <span
            className={`pill mt-0.5 shrink-0 rounded-sm px-2 text-badge whitespace-nowrap ${badgeColors[job.status]}`}
          >
            {statusText[job.status]}
          </span>
        </div>
        <div className="mt-1 text-meta text-secondary">
          {metadata ? (
            <MetadataLine metadata={metadata} articleId={job.articleId} />
          ) : (
            <PendingMetadata job={job} />
          )}
        </div>
        <div className="mt-2 text-meta">
          <Outcome job={job} />
        </div>
      </div>
    </li>
  )
}

const badgeColors: Record<JobStatus, string> = {
  queued: 'bg-queued text-queued-text',
  resolving: 'bg-active text-active-text',
  downloading: 'bg-active text-active-text',
  completed: 'bg-done text-done-text',
  failed: 'bg-failed text-failed-text',
}

/** Stands in for the metadata line until the Article page has been read. */
function PendingMetadata({ job }: { job: DownloadJob }) {
  switch (job.status) {
    case 'queued':
      return <p className="text-muted">{text['row.queuedMeta']}</p>
    case 'resolving':
      return <p>{text['row.resolvingMeta']}</p>
    case 'failed':
      return <p className="font-mono break-all text-muted">{job.sourceUrl}</p>
    case 'downloading':
    case 'completed':
      return null
  }
}

function MetadataLine({
  metadata,
  articleId,
}: {
  metadata: ArticleMetadata
  articleId: number
}) {
  const artists = namesOf(metadata.artists)
  const credited = artists.length > 0 ? artists : namesOf(metadata.groups)
  const [first, second] = credited
  const everyone = credited.join(', ')
  const tooltip =
    artists.length > 2
      ? everyone
      : artists.length === 0 && everyone
        ? text['row.groupTooltip'](everyone)
        : undefined

  return (
    <div className="flex flex-wrap items-center gap-x-2 gap-y-1.5">
      {first === undefined ? (
        <span className="text-muted">{text['row.artistUnknown']}</span>
      ) : (
        <span dir="auto" title={tooltip} className="site-text min-w-0">
          {second !== undefined && credited.length > 2
            ? text['row.artistOverflow'](first, second, credited.length - 2)
            : everyone}
        </span>
      )}
      <Separator />
      <LanguagePill language={metadata.language} />
      <Separator />
      <span className="text-muted">#{articleId}</span>
    </div>
  )
}

function namesOf(tags: TagRef[]): string[] {
  return tags.map((tag) => tag.name).filter((name) => name.trim())
}

function Separator() {
  return (
    <span aria-hidden="true" className="text-muted">
      ·
    </span>
  )
}

function LanguagePill({ language }: { language: Language }) {
  const pill =
    'pill max-w-[140px] truncate rounded-sm border border-divider bg-subtle px-1.5 text-badge text-secondary'

  if (language.kind === 'mapped') {
    return <span className={pill}>{languageText(language.code, language.name)}</span>
  }
  if (language.kind === 'unrecognized' && language.name.trim()) {
    return (
      <span
        className={pill}
        title={language.name}
        aria-label={text['row.languageUnrecognizedAria'](language.name)}
      >
        {language.name}
      </span>
    )
  }
  return (
    <span className={pill} aria-label={text['row.languageMissingAria']}>
      {text['row.languageMissing']}
    </span>
  )
}

function Outcome({ job }: { job: DownloadJob }) {
  if (job.status === 'completed') {
    return (
      <div className="flex items-start gap-3 text-secondary">
        <div className="min-w-0 flex-1">
          {job.outputFolder && <SavedLocation folder={job.outputFolder} />}
        </div>
        <span className="shrink-0 whitespace-nowrap">
          {text['completed.slideCount'](job.progress.completed)}
        </span>
      </div>
    )
  }
  if (job.status === 'failed') return <Failure job={job} />
  return <Progress job={job} />
}

function SavedLocation({ folder, onCallout }: { folder: string; onCallout?: boolean }) {
  return (
    <p>
      {text['completed.savedLabel']}{' '}
      <code
        className={`path box-decoration-clone rounded-sm text-primary ${
          onCallout ? 'bg-card px-[5px] py-px' : 'bg-subtle px-1.5 py-0.5'
        }`}
      >
        {folder}
      </code>
    </p>
  )
}

function Progress({ job }: { job: DownloadJob }) {
  const known = knownProgress(job)
  const saved = job.progress.completed
  let readout: string
  let spoken: string
  /** `null` while there is nothing to measure against. */
  let measured: { completed: number; total: number; percent: number } | null

  if (job.status === 'queued') {
    readout = spoken = text['progress.queued']
    measured = { completed: 0, total: known?.total ?? 100, percent: 0 }
  } else if (job.status === 'resolving') {
    readout = text['progress.resolving']
    spoken = text['progress.ariaResolving']
    measured = null
  } else if (known) {
    readout = text['progress.knownCount'](known.completed, known.total, known.percent)
    spoken = text['progress.ariaKnown'](known.completed, known.total, known.percent)
    measured = known
  } else {
    readout = saved > 0 ? text['progress.unknownCount'](saved) : text['progress.starting']
    spoken = text['progress.ariaUnknown'](saved)
    measured = null
  }

  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
      <div
        role="progressbar"
        aria-label={text['progress.ariaLabel'](jobTitle(job))}
        aria-valuetext={spoken}
        {...(measured && {
          'aria-valuemin': 0,
          'aria-valuemax': measured.total,
          'aria-valuenow': measured.completed,
        })}
        className="progress min-w-[160px] flex-1"
      >
        {measured ? (
          <div style={{ width: `${measured.percent}%` }} />
        ) : (
          <div className="indeterminate" />
        )}
      </div>
      <span
        className={`min-w-[164px] text-right whitespace-nowrap ${
          job.status === 'queued' ? 'text-muted' : 'text-secondary'
        }`}
      >
        {readout}
      </span>
    </div>
  )
}

function Failure({ job }: { job: DownloadJob }) {
  const { error, progress, outputFolder } = job
  const known = knownProgress(job)
  const context: string[] = []
  if (error?.slideIndex) context.push(text['failed.slideContext'](error.slideIndex))
  if (progress.completed > 0) {
    context.push(
      known
        ? text['failed.stoppedKnown'](known.completed, known.total)
        : text['failed.stoppedUnknown'](progress.completed),
    )
  }

  return (
    <div className="space-y-0.5 rounded-md border-l-[3px] border-failed-border bg-failed px-2.5 py-2 text-secondary">
      <p className="font-medium text-failed-text">
        {errorText(error, text['error.job.unknown'])}
      </p>
      {context.length > 0 && <p>{context.join(' · ')}</p>}
      {progress.completed > 0 && outputFolder && (
        <SavedLocation folder={outputFolder} onCallout />
      )}
      {error?.path && (
        <p>
          {text['failed.pathLabel']} <code className="path text-primary">{error.path}</code>
        </p>
      )}
      {error && (
        <p lang="en" className="font-mono text-tech wrap-anywhere text-muted">
          {error.code} · {error.message}
        </p>
      )}
    </div>
  )
}
