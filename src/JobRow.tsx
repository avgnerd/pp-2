import { memo, type RefObject } from 'react'
import type { ArticleMetadata, DownloadJob, JobCommand, JobStatus, Language } from './backend'
import { Cover } from './Cover'
import type { Covers } from './covers'
import { ProblemPath, TechnicalDetail } from './ErrorDetails'
import { problemPath } from './failure'
import { useFocusLoss } from './focus'
import {
  asksFirst,
  creditedNames,
  isUnfinished,
  jobTitle,
  knownProgress,
  namesOf,
} from './job'
import { JobActions, JobConfirm, RefusedAction } from './JobControls'
import { SavedLocation } from './SavedLocation'
import { errorText, languageText, speedText, statusText, text } from './text'
import {
  type ControlSink,
  type PendingAction,
  type ShownRows,
  useJobControl,
} from './useJobControl'

/**
 * Download Job 하나: 표지, 작품, 상태, 할 수 있는 동작, 그리고 진행률이나 결과.
 * 목록이 길어도 바뀐 행만 다시 그리도록, 받는 함수와 `covers`는 모두 렌더마다 같아야
 * 한다.
 */
export const JobRow = memo(function JobRow({
  job,
  held,
  downloader,
  covers,
  confirming,
  onConfirming,
  pending,
  onPending,
  shownRows,
  blocked,
  covered,
  popoverOpen,
  onFocusLost,
}: {
  job: DownloadJob
  /** 대기열이 보류되어 기다린다. */
  held: boolean
  downloader: ControlSink
  covers: Covers
  /** 이 작업에 실행해도 되는지 묻고 있는 명령. */
  confirming: JobCommand | null
  onConfirming(jobId: string, command: JobCommand | null): void
  /** 이 작업에서 응답을 기다리는 동작. */
  pending: PendingAction | null
  onPending(jobId: string, action: PendingAction | null): void
  shownRows: RefObject<ShownRows>
  /** 목록 전체를 다루는 명령이 이 작업도 다루는 중이다. */
  blocked: boolean
  /** 대화상자가 메인 창을 덮고 있다. */
  covered: boolean
  popoverOpen: boolean
  /** 행이 초점을 가진 채 목록에서 사라진다. */
  onFocusLost(jobId: string): void
}) {
  const { metadata } = job
  const title = jobTitle(job)
  const control = useJobControl(job, downloader, {
    pending,
    onPending: (action) => onPending(job.id, action),
    shownRows,
    covered,
    onSettled: () => onConfirming(job.id, null),
  })
  useFocusLoss(control.row, () => onFocusLost(job.id))
  const stalled = held && job.status !== 'queued'
  const siteTitle = metadata?.title.trim() ? metadata.title : null

  return (
    <li
      ref={control.row}
      role="listitem"
      tabIndex={-1}
      className="job-row flex items-start gap-3 px-4 py-3 -outline-offset-2"
    >
      <Cover
        covers={covers}
        articleId={job.articleId}
        known={metadata !== null}
        faded={job.status === 'cancelled'}
      />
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
          <div className="flex min-w-0 flex-auto flex-wrap items-center gap-x-2 gap-y-1.5">
            {metadata ? (
              <MetadataLine metadata={metadata} articleId={job.articleId} />
            ) : (
              <PendingMetadata job={job} held={held} />
            )}
            {job.isReplacement && (isUnfinished(job) || job.status === 'failed') && (
              <>
                <Separator />
                <span
                  title={text['row.replaceBadgeTitle']}
                  className="pill rounded-sm border border-divider bg-subtle px-1.5 text-badge whitespace-nowrap text-secondary"
                >
                  {text['row.replaceBadge']}
                </span>
              </>
            )}
          </div>
          <JobActions
            title={title}
            job={job}
            control={control}
            confirming={confirming}
            blocked={blocked}
            onPress={(command) => {
              const asks = asksFirst(command, job)
              onConfirming(job.id, asks && confirming !== command ? command : null)
              if (!asks) control.run(command)
            }}
            onOpen={() => {
              onConfirming(job.id, null)
              control.openOutput()
            }}
            onCopy={() => {
              onConfirming(job.id, null)
              control.copyUrl()
            }}
          />
        </div>
        <div className="mt-2 text-meta">
          <Outcome job={job} held={held} />
        </div>
        {confirming && (
          <JobConfirm
            // 묻는 것이 바뀌면 안전한 버튼으로 초점을 다시 옮긴다.
            key={confirming}
            title={title}
            job={job}
            command={confirming}
            control={control}
            popoverOpen={popoverOpen}
            onKeep={() => onConfirming(job.id, null)}
          />
        )}
        {control.refusal && <RefusedAction title={title} control={control} />}
      </div>
    </li>
  )
})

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
  const credited = creditedNames(metadata)
  const [first, second] = credited
  const everyone = credited.join(', ')
  const tooltip =
    artists.length > 2
      ? everyone
      : artists.length === 0 && everyone
        ? text['row.groupTooltip'](everyone)
        : undefined

  return (
    <>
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
    </>
  )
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
          {job.outputFolder || job.outputArchive ? (
            <SavedLocation output={job} />
          ) : (
            <p className="text-muted">{text['completed.noLocation']}</p>
          )}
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
  const speed = job.status === 'downloading' && !held ? (job.progress.bytesPerSecond ?? 0) : 0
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
        className={`progress min-w-[120px] flex-1 ${stop?.bar ?? ''}`}
      >
        {measured ? (
          <div style={{ width: `${measured.percent}%` }} />
        ) : (
          <div className={stop ? 'striped' : 'indeterminate'} />
        )}
      </div>
      <div className="ml-auto flex items-center justify-end gap-3 text-right whitespace-nowrap">
        {speed > 0 && (
          // 초당 여러 번 바뀌므로 읽지 않는다.
          <span aria-hidden="true" className="w-[72px] text-muted">
            {speedText(speed)}
          </span>
        )}
        <span className={`min-w-[164px] ${muted ? 'text-muted' : 'text-secondary'}`}>
          {readout}
        </span>
      </div>
    </div>
  )
}

function Failure({ job }: { job: DownloadJob }) {
  const { error, progress } = job
  const known = knownProgress(job)
  const path = error && problemPath(error)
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
      {progress.completed > 0 && <SavedLocation output={job} tinted />}
      {path && <ProblemPath path={path} />}
      {error && <TechnicalDetail>{`${error.code} · ${error.message}`}</TechnicalDetail>}
    </div>
  )
}
