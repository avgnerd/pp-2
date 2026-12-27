import { type RefObject, useLayoutEffect, useRef, useState } from 'react'
import type { DownloadJob, JobCommand } from './backend'
import { explain, type Failure } from './failure'
import { isActive, isCancellable, jobTitle } from './job'
import { jobActionErrorText, text } from './text'
import type { Downloader } from './useDownloader'

export type ControlSink = Pick<Downloader, 'control' | 'tellAboutJob'>

/** 거부된 명령. `alertId`는 `FailureCallout`에 넘기는 값이다. */
interface Refusal {
  failure: Failure
  alertId: number | undefined
}

export interface JobControl {
  /** `취소` 왼쪽에 놓이는 동작. */
  main: JobCommand | null
  cancellable: boolean
  /** 응답을 기다리는 명령. 작업마다 하나뿐이다. */
  pending: JobCommand | null
  refusal: Refusal | null
  run(command: JobCommand): void
  dismissRefusal(): void
  row: RefObject<HTMLLIElement | null>
  mainButton: RefObject<HTMLButtonElement | null>
  cancelButton: RefObject<HTMLButtonElement | null>
  /** 초점을 가진 것이 사라질 때 부른다. 남은 것 중 `next`나 그다음 것이 초점을 받는다. */
  loseFocus(next: 'main' | 'cancel'): void
}

/** 작업 하나에 명령을 보내고, 버튼이 바뀌어도 초점을 행 안에 둔다. */
export function useJobControl(
  job: DownloadJob,
  { control, tellAboutJob }: ControlSink,
  {
    covered,
    onSettled,
  }: {
    /** 대화상자가 열려 있어, 이 행의 `alert`는 읽히지 않는다. */
    covered: boolean
    onSettled(): void
  },
): JobControl {
  const [pending, setPending] = useState<JobCommand | null>(null)
  const [refusal, setRefusal] = useState<Refusal | null>(null)
  const refusalCount = useRef(0)
  // 응답이 왔을 때 무엇이 열려 있는지 알아야 한다.
  const isCovered = useRef(covered)
  useLayoutEffect(() => {
    isCovered.current = covered
  }, [covered])

  // 거부된 이유는 작업이 그 상태에 있는 동안만 맞다.
  const [seenStatus, setSeenStatus] = useState(job.status)
  if (seenStatus !== job.status) {
    setSeenStatus(job.status)
    setRefusal(null)
  }

  const row = useRef<HTMLLIElement>(null)
  const mainButton = useRef<HTMLButtonElement>(null)
  const cancelButton = useRef<HTMLButtonElement>(null)
  const nextFocus = useRef<'main' | 'cancel' | null>(null)
  useLayoutEffect(() => {
    if (nextFocus.current && document.activeElement === document.body) {
      const preferred = nextFocus.current === 'cancel' ? cancelButton.current : null
      const next = preferred ?? mainButton.current ?? row.current
      next?.focus()
    }
    nextFocus.current = null
  })

  async function run(command: JobCommand) {
    if (pending) return
    setPending(command)
    setRefusal(null)
    try {
      await control(command, job)
    } catch (reason) {
      const failure = explain(reason, jobActionErrorText)
      refusalCount.current += 1
      if (isCovered.current) {
        tellAboutJob(text['sr.jobActionFailed'](jobTitle(job), failure.message))
      }
      setRefusal({ failure, alertId: isCovered.current ? undefined : refusalCount.current })
    } finally {
      setPending(null)
      onSettled()
    }
  }

  return {
    main: mainCommand(job),
    cancellable: isCancellable(job),
    pending,
    refusal,
    run,
    dismissRefusal: () => setRefusal(null),
    row,
    mainButton,
    cancelButton,
    loseFocus(next) {
      nextFocus.current = next
    },
  }
}

function mainCommand({ status, error }: DownloadJob): JobCommand | null {
  if (isActive(status)) return 'pause_job'
  if (status === 'paused') return 'resume_job'
  if (status !== 'failed') return null
  return error?.code === 'article_changed' ? 'start_over_job' : 'retry_job'
}
