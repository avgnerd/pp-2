import { type RefObject, useLayoutEffect, useRef, useState } from 'react'
import type { DownloadJob, JobCommand } from './backend'
import { explain } from './failure'
import { jobTitle, lastCommand, mainCommand } from './job'
import { jobActionErrorText, text } from './text'
import type { Downloader } from './useDownloader'
import { type Refusal, useRefusal } from './useRefusal'

export type ControlSink = Pick<Downloader, 'control' | 'tellAboutJob'>

export interface JobControl {
  /** 왼쪽에 놓이는 동작. */
  main: JobCommand | null
  /** 맨 오른쪽에 놓이는 동작. */
  last: 'cancel_job' | 'remove_job'
  /** 응답을 기다리는 명령. 작업마다 하나뿐이다. */
  pending: JobCommand | null
  refusal: Refusal | null
  run(command: JobCommand): void
  dismissRefusal(): void
  row: RefObject<HTMLLIElement | null>
  mainButton: RefObject<HTMLButtonElement | null>
  lastButton: RefObject<HTMLButtonElement | null>
  /**
   * 초점을 가진 것이 사라질 때 부른다. `next` 동작이 남아 있으면 그 버튼이, 아니면
   * 행 안의 다른 것이 초점을 받는다.
   */
  loseFocus(next: JobCommand | null): void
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
  const { refusal, refuse, dismissRefusal } = useRefusal(covered, tellAboutJob)
  const main = mainCommand(job)
  const last = lastCommand(job)

  // 거부된 이유는 작업이 그 상태에 있는 동안만 맞다.
  const [seenStatus, setSeenStatus] = useState(job.status)
  if (seenStatus !== job.status) {
    setSeenStatus(job.status)
    dismissRefusal()
  }

  const row = useRef<HTMLLIElement>(null)
  const mainButton = useRef<HTMLButtonElement>(null)
  const lastButton = useRef<HTMLButtonElement>(null)
  const nextFocus = useRef<{ command: JobCommand | null } | null>(null)
  useLayoutEffect(() => {
    if (nextFocus.current && document.activeElement === document.body) {
      const next = elementFor(nextFocus.current.command)
      next?.focus()
      // 응답을 기다리느라 아직 누를 수 없는 버튼이면 다음 렌더에서 다시 옮긴다.
      if (document.activeElement !== next) return
    }
    nextFocus.current = null
  })

  function elementFor(command: JobCommand | null): HTMLElement | null {
    if (command !== null && command === main) return mainButton.current
    // 파일을 지우고 나면 남는 동작은 `목록에서 제거`뿐이다.
    if (command === last || command === 'delete_job_files') return lastButton.current
    // 하던 일이 끝나 새로 생긴 `파일 삭제`나 `목록에서 제거`로는 옮기지 않는다.
    return main !== null && main !== 'delete_job_files' ? mainButton.current : row.current
  }

  async function run(command: JobCommand) {
    if (pending) return
    setPending(command)
    dismissRefusal()
    try {
      await control(command, job)
    } catch (reason) {
      const failure = explain(reason, (error) => jobActionErrorText(command, error))
      const spoken = text[command === 'delete_job_files' ? 'sr.filesDeleteFailed' : 'sr.jobActionFailed']
      refuse(failure, spoken(jobTitle(job), failure.message))
    } finally {
      setPending(null)
      onSettled()
    }
  }

  return {
    main,
    last,
    pending,
    refusal,
    run,
    dismissRefusal,
    row,
    mainButton,
    lastButton,
    loseFocus(command) {
      nextFocus.current = { command }
    },
  }
}
