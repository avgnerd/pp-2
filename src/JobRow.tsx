import type { ArticleMetadata, DownloadJob, JobStatus, Language, TagRef } from './backend'
import { ProblemPath, TechnicalDetail } from './ErrorDetails'
import { jobTitle, knownProgress } from './job'
import { CancelConfirm, JobActions, RefusedAction } from './JobControls'
import { errorText, languageText, statusText, text } from './text'
import { type ControlSink, useJobControl } from './useJobControl'

/**
 * Download Job 하나: 작품, 상태, 할 수 있는 동작, 그리고 진행률이나 결과. 나중에
 * 썸네일이 옆에 놓일 수 있도록 글은 모두 flex 자식 하나에 담는다.
 */
export function JobRow({
  job,
  held,
  downloader,
  confirming,
  onConfirming,
  covered,
  popoverOpen,
}: {
  job: DownloadJob
  /** 대기열이 보류되어 기다린다. */
  held: boolean
  downloader: ControlSink
  /** 이 작업을 취소해도 되는지 묻는 중이다. */
  confirming: boolean
  onConfirming(confirming: boolean): void
  /** 대화상자가 메인 창을 덮고 있다. */
  covered: boolean
  popoverOpen: boolean
}) {
  const { metadata } = job
  const title = jobTitle(job)
  const asksFirst = job.progress.completed > 0
  const control = useJobControl(job, downloader, {
    covered,
    onSettled: () => onConfirming(false),
  })
  const stalled = held && job.status !== 'queued'
  const siteTitle = metadata?.title.trim() ? metadata.title : null

  return (
    <li
      ref={control.row}
      role="listitem"
      tabIndex={-1}
      className="flex px-4 py-3 -outline-offset-2"
    >
      <div className="min-w-0 flex-1">
        <div className="flex items-start gap-3">
          <p
            dir="auto"
            lang={metadata?.language.kind === 'mapped' ? metadata.language.code : undefined}
            title={siteTitle ?? job.sourceUrl}
            className={`site-text line-clamp-2 min-w-0 flex-1 text-row-title ${
              job.status === 'cancelled' ? 'text-secondary' : ''
            }`}
          >
            {title}
          </p>
          <span
            className={`pill mt-0.5 shrink-0 rounded-sm px-2 text-badge whitespace-nowrap ${badgeColors[stalled ? 'queued' : job.status]}`}
          >
            {stalled ? text['status.held'] : statusText[job.status]}
          </span>
        </div>
        <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1.5 text-meta text-secondary">
          <div className="min-w-0 flex-auto">
            {metadata ? (
              <MetadataLine metadata={metadata} articleId={job.articleId} />
            ) : (
              <PendingMetadata job={job} held={held} />
            )}
          </div>
          <JobActions
            title={title}
            control={control}
            confirming={asksFirst ? confirming : undefined}
            onMain={() => {
              onConfirming(false)
              control.run(control.main!)
            }}
            onCancel={() => {
              if (asksFirst) onConfirming(!confirming)
              else control.run('cancel_job')
            }}
          />
        </div>
        <div className="mt-2 text-meta">
          <Outcome job={job} held={held} />
        </div>
        {confirming && (
          <CancelConfirm
            title={title}
            control={control}
            popoverOpen={popoverOpen}
            onKeep={() => onConfirming(false)}
          />
        )}
        {control.refusal && <RefusedAction title={title} control={control} />}
      </div>
    </li>
  )
}

const badgeColors: Record<JobStatus, string> = {
  queued: 'bg-queued text-queued-text',
  resolving: 'bg-active text-active-text',
  downloading: 'bg-active text-active-text',
  paused: 'bg-warn text-warn-text',
  completed: 'bg-done text-done-text',
  failed: 'bg-failed text-failed-text',
  cancelled: 'border border-divider bg-subtle text-muted',
}

/** Stands in for the metadata line until the Article page has been read. */
function PendingMetadata({ job, held }: { job: DownloadJob; held: boolean }) {
  switch (job.status) {
    case 'queued':
    case 'resolving':
      if (held || job.status === 'queued') {
        return <p className="text-muted">{text['row.queuedMeta']}</p>
      }
      return <p>{text['row.resolvingMeta']}</p>
    case 'paused':
    case 'failed':
    case 'cancelled':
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

function Outcome({ job, held }: { job: DownloadJob; held: boolean }) {
  if (job.status === 'completed') {
    return (
      <div className="flex items-start gap-3 text-secondary">
        <div className="min-w-0 flex-1">
          <SavedLocation job={job} />
        </div>
        <span className="shrink-0 whitespace-nowrap">
          {text['completed.slideCount'](job.progress.completed)}
        </span>
      </div>
    )
  }
  if (job.status === 'failed') return <Failure job={job} />
  if (job.status === 'cancelled') {
    return <p className="text-muted">{text['cancelled.note']}</p>
  }
  return <Progress job={job} held={held} />
}

/** 실제로 만든 것의 위치. 둘 다 만들었으면 이름이 같으므로 폴더 뒤에 덧붙여 알린다. */
function SavedLocation({ job, onCallout }: { job: DownloadJob; onCallout?: boolean }) {
  const { outputFolder, outputArchive } = job
  const path = outputFolder ?? outputArchive
  if (!path) return null
  return (
    <p className="relative">
      {text['completed.savedLabel']}{' '}
      <code
        dir="ltr"
        className={`path box-decoration-clone rounded-sm text-primary ${
          onCallout ? 'bg-card px-[5px] py-px' : 'bg-subtle px-1.5 py-0.5'
        }`}
      >
        {path}
      </code>
      {outputFolder && outputArchive && (
        <>
          {' '}
          <span aria-hidden="true" title={outputArchive} className="whitespace-nowrap">
            {text['completed.bothSuffix']}
          </span>
          <span className="sr-only">{text['completed.bothSuffixSr']}</span>
        </>
      )}
    </p>
  )
}

/** 진행률이 멈춰 있을 때의 문구와 모양. */
const stops = {
  held: {
    bar: 'held',
    early: 'progress.held',
    known: 'progress.ariaHeldKnown',
    unknown: 'progress.ariaHeldUnknown',
  },
  paused: {
    bar: 'paused',
    early: 'progress.paused',
    known: 'progress.ariaPausedKnown',
    unknown: 'progress.ariaPausedUnknown',
  },
} as const

function Progress({ job, held }: { job: DownloadJob; held: boolean }) {
  const known = knownProgress(job)
  const saved = job.progress.completed
  const stop = held ? stops.held : job.status === 'paused' ? stops.paused : null
  // 재개하거나 재시도한 작업은 차례를 기다리는 동안에도 받아 둔 만큼을 보여 준다.
  const waitingEmpty = job.status === 'queued' && !(known && saved > 0)
  let readout: string
  let spoken: string
  /** `null` while there is nothing to measure against. */
  let measured: { completed: number; total: number; percent: number } | null
  let muted = false

  if (waitingEmpty) {
    readout = spoken = text['progress.queued']
    measured = { completed: 0, total: known?.total ?? 100, percent: 0 }
    muted = true
  } else if (stop && (job.status === 'resolving' || (!known && saved === 0))) {
    readout = spoken = text[stop.early]
    measured = job.status === 'resolving' ? null : { completed: 0, total: 100, percent: 0 }
    muted = true
  } else if (job.status === 'resolving') {
    readout = text['progress.resolving']
    spoken = text['progress.ariaResolving']
    measured = null
  } else if (known) {
    readout = text['progress.knownCount'](known.completed, known.total, known.percent)
    spoken = text[stop ? stop.known : 'progress.ariaKnown'](
      known.completed,
      known.total,
      known.percent,
    )
    measured = known
  } else {
    readout = saved > 0 ? text['progress.unknownCount'](saved) : text['progress.starting']
    spoken = text[stop ? stop.unknown : 'progress.ariaUnknown'](saved)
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
        className={`progress min-w-[160px] flex-1 ${stop?.bar ?? ''}`}
      >
        {measured ? (
          <div style={{ width: `${measured.percent}%` }} />
        ) : (
          <div className={stop ? 'striped' : 'indeterminate'} />
        )}
      </div>
      <span
        className={`min-w-[164px] text-right whitespace-nowrap ${
          muted ? 'text-muted' : 'text-secondary'
        }`}
      >
        {readout}
      </span>
    </div>
  )
}

function Failure({ job }: { job: DownloadJob }) {
  const { error, progress } = job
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
    <div className="callout space-y-0.5 rounded-sm py-2 pr-2.5 text-secondary">
      <p className="font-medium text-failed-text">
        {errorText(error, text['error.job.unknown'])}
      </p>
      {context.length > 0 && <p>{context.join(' · ')}</p>}
      {progress.completed > 0 && <SavedLocation job={job} onCallout />}
      {error?.path && <ProblemPath path={error.path} />}
      {error && <TechnicalDetail>{`${error.code} · ${error.message}`}</TechnicalDetail>}
    </div>
  )
}
