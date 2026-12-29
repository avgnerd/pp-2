import { type RefObject, useLayoutEffect, useRef, useState } from 'react'
import type { DownloadJob, JobCommand } from './backend'
import { describe, explain, type Failure } from './failure'
import { jobTitle, lastCommand, mainCommand, outputKind } from './job'
import { jobActionErrorText, openOutputErrorText, text } from './text'
import type { Downloader } from './useDownloader'
import { type Refusal, useRefusal } from './useRefusal'

export type ControlSink = Pick<Downloader, 'control' | 'openOutput' | 'copyUrl' | 'tellAboutJob'>

/** 응답을 기다리는 동안 그 행의 다른 동작을 막는 것. */
export type PendingAction = JobCommand | 'open_output'
/** 행에서 할 수 있는 모든 동작. */
type RowAction = PendingAction | 'copy_url'

/** 늦게 온 응답을 보여 주는 행. */
interface ShownRow {
  refused(action: RowAction, failure: Failure, spoken: string): void
  copied(): void
}
/**
 * 작업마다 지금 보이는 행. 응답을 기다리는 동안 행이 가려졌다 돌아오면 다른 행이므로,
 * 응답은 누른 행이 아니라 여기에 있는 행이 받는다.
 */
export type ShownRows = Map<string, ShownRow>

/** URL을 복사한 뒤 버튼이 그 사실을 보여 주는 시간. */
const COPIED_FOR = 2_000

export interface JobControl {
  /** 상태를 바꾸거나 파일을 지우는 동작. */
  main: JobCommand | null
  /** 맨 오른쪽에 놓이는 동작. */
  last: 'cancel_job' | 'remove_job'
  /** 응답을 기다리는 동작. 작업마다 하나뿐이다. */
  pending: PendingAction | null
  refusal: Refusal | null
  /** 방금 URL을 복사했다. */
  copied: boolean
  run(command: JobCommand): void
  openOutput(): void
  copyUrl(): void
  dismissRefusal(): void
  /** 거부 이유를 지우던 초점을, 거부된 동작의 버튼으로 되돌린다. */
  returnFromRefusal(): void
  row: RefObject<HTMLLIElement | null>
  mainButton: RefObject<HTMLButtonElement | null>
  lastButton: RefObject<HTMLButtonElement | null>
  openButton: RefObject<HTMLButtonElement | null>
  copyButton: RefObject<HTMLButtonElement | null>
  /**
   * 초점을 가진 것이 사라질 때 부른다. `next` 동작이 남아 있으면 그 버튼이, 아니면
   * 행 안의 다른 것이 초점을 받는다.
   */
  loseFocus(next: RowAction | null): void
}

/** 작업 하나에 명령을 보내고, 버튼이 바뀌어도 초점을 행 안에 둔다. */
export function useJobControl(
  job: DownloadJob,
  { control, openOutput, copyUrl, tellAboutJob }: ControlSink,
  {
    pending,
    onPending,
    shownRows,
    covered,
    onSettled,
  }: {
    pending: PendingAction | null
    /** 행이 가려져도 이어지도록 목록이 기억한다. */
    onPending(action: PendingAction | null): void
    shownRows: RefObject<ShownRows>
    /** 대화상자가 열려 있어, 이 행의 `alert`는 읽히지 않는다. */
    covered: boolean
    onSettled(): void
  },
): JobControl {
  const { refusal, refuse, dismissRefusal } = useRefusal(covered, tellAboutJob)
  /** `refusal`이 어느 동작의 것인지. */
  const [refused, setRefused] = useState<RowAction | null>(null)
  const main = mainCommand(job)
  const last = lastCommand(job)

  // 거부된 이유는 작업이 그 상태에 있는 동안만 맞다. URL은 상태와 관계없다.
  const [seenStatus, setSeenStatus] = useState(job.status)
  if (seenStatus !== job.status) {
    setSeenStatus(job.status)
    if (refused !== 'copy_url') dismissRefusal()
  }

  const row = useRef<HTMLLIElement>(null)
  const mainButton = useRef<HTMLButtonElement>(null)
  const lastButton = useRef<HTMLButtonElement>(null)
  const openButton = useRef<HTMLButtonElement>(null)
  const copyButton = useRef<HTMLButtonElement>(null)
  const nextFocus = useRef<{ action: RowAction | null } | null>(null)
  useLayoutEffect(() => {
    if (nextFocus.current && document.activeElement === document.body) {
      const next = elementFor(nextFocus.current.action)
      next?.focus()
      // 응답을 기다리느라 아직 누를 수 없는 버튼이면 다음 렌더에서 다시 옮긴다.
      if (document.activeElement !== next) return
    }
    nextFocus.current = null
  })

  function elementFor(action: RowAction | null): HTMLElement | null {
    if (action === 'copy_url') return copyButton.current
    if (action === 'open_output') return openButton.current ?? row.current
    if (action !== null && action === main) return mainButton.current
    // 파일을 지우고 나면 남는 명령은 `목록에서 제거`뿐이다.
    if (action === last || action === 'delete_job_files') return lastButton.current
    // 하던 일이 끝나 새로 생긴 `파일 삭제`나 `목록에서 제거`로는 옮기지 않는다.
    return main !== null && main !== 'delete_job_files' ? mainButton.current : row.current
  }

  const copiedTimer = useRef<number>(undefined)
  const [copied, setCopied] = useState(false)
  useLayoutEffect(() => () => clearTimeout(copiedTimer.current), [])
  // 겹친 복사는 마지막 결과만 남긴다.
  if (copied && refusal && refused === 'copy_url') dismissRefusal()

  useLayoutEffect(() => {
    const rows = shownRows.current
    rows.set(job.id, {
      refused(action, failure, spoken) {
        if (action === 'copy_url') setCopied(false)
        setRefused(action)
        refuse(failure, spoken)
      },
      copied() {
        setCopied(true)
        clearTimeout(copiedTimer.current)
        copiedTimer.current = window.setTimeout(() => setCopied(false), COPIED_FOR)
      },
    })
    return () => void rows.delete(job.id)
  })

  function explainRefusal(action: RowAction, failure: Failure, spoken: string) {
    const shown = shownRows.current.get(job.id)
    if (shown) shown.refused(action, failure, spoken)
    else tellAboutJob(spoken)
  }

  async function perform(
    action: PendingAction,
    work: () => Promise<void>,
    onRefused: (reason: unknown) => void,
  ) {
    if (pending) return
    onPending(action)
    dismissRefusal()
    try {
      await work()
    } catch (reason) {
      onRefused(reason)
    } finally {
      onPending(null)
      onSettled()
    }
  }

  return {
    main,
    last,
    pending,
    refusal,
    copied,
    run(command) {
      void perform(command, () => control(command, job), (reason) => {
        const failure = explain(reason, (error) => jobActionErrorText(command, error))
        const spoken =
          text[command === 'delete_job_files' ? 'sr.filesDeleteFailed' : 'sr.jobActionFailed']
        explainRefusal(command, failure, spoken(jobTitle(job), failure.message))
      })
    },
    openOutput() {
      const kind = outputKind(job)!
      void perform('open_output', () => openOutput(job), (reason) => {
        const failure = explain(reason, (error) => openOutputErrorText(kind, error))
        const spoken = text['sr.openOutputFailed'](jobTitle(job), failure.message)
        explainRefusal('open_output', failure, spoken)
      })
    },
    async copyUrl() {
      try {
        await copyUrl(job)
      } catch (reason) {
        const message = text['error.copyUrl.failed']
        const path = { label: text['copyUrl.sourceLabel'], value: job.sourceUrl }
        const failure = { message, technicalDetail: describe(reason), path }
        explainRefusal('copy_url', failure, text['sr.urlCopyFailed'](jobTitle(job), message))
        return
      }
      shownRows.current.get(job.id)?.copied()
    },
    dismissRefusal,
    returnFromRefusal() {
      const besides = refused === 'open_output' || refused === 'copy_url'
      nextFocus.current = { action: besides ? refused : (main ?? last) }
    },
    row,
    mainButton,
    lastButton,
    openButton,
    copyButton,
    loseFocus(action) {
      nextFocus.current = { action }
    },
  }
}
