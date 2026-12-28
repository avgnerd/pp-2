import { useLayoutEffect, useRef, useState } from 'react'
import type { DownloadedArticle, SubmissionResult } from './backend'
import { explain, type Failure } from './failure'
import { isSettled, type Summary, summarize, type Tally, tally } from './submission'
import { errorText, text } from './text'
import type { Downloader } from './useDownloader'

/** What the user is told about the last submission, until they move on. */
export type Feedback =
  | ({ kind: 'summary' } & Summary)
  | ({
      kind: 'error'
      /** The draft failed, rather than something dropped on the window. */
      ofDraft: boolean
      /** Counts failures, so that repeating one is announced again. */
      id: number
      /** The live region has said it already, so it must not be an alert too. */
      announced: boolean
    } & Failure)

/** 제출한 것 중 이미 받은 작품을 어떻게 할지 묻는 물음. */
export interface DuplicateQuestion {
  articles: DownloadedArticle[]
  /** 같은 제출에서 이미 추가한 새 작품의 수. */
  added: number
  skip(): void
  /** 모두 다시 받는다. `BackendAdapter.forceRedownload`와 같이 거부되고, 그러면 계속 묻는다. */
  redownload(): Promise<void>
}

export interface Intake {
  /** The text in the input. */
  draft: string
  edit(draft: string): void
  submitDraft(): void
  /** Submits dropped text and leaves the draft alone. */
  submitDropped(input: string): void
  /** A submission is on its way. There is never more than one. */
  pending: boolean
  /** 답을 기다리는 물음. 답하면 `feedback`이 정해진다. */
  question: DuplicateQuestion | null
  feedback: Feedback | null
  dismissFeedback(): void
}

/** Takes text in, one submission at a time, and keeps track of what came of it. */
export function useIntake(
  { submit, forceRedownload, tell }: Pick<Downloader, 'submit' | 'forceRedownload' | 'tell'>,
  {
    covered,
    onAsk,
    onAnswered,
  }: {
    /** A dialog is open, and an alert in the main window would go unheard. */
    covered: boolean
    /** `question`이 생겼다. */
    onAsk(): void
    /** `question`에 답했고, 그 결과를 알렸다. */
    onAnswered(): void
  },
): Intake {
  const [draft, setDraft] = useState('')
  const [pending, setPending] = useState(false)
  const [asked, setAsked] = useState<SubmissionResult | null>(null)
  const [feedback, setFeedback] = useState<Feedback | null>(null)
  const failureCount = useRef(0)
  // An answer has to know what is open when it arrives, not when it was asked for.
  const isCovered = useRef(covered)
  useLayoutEffect(() => {
    isCovered.current = covered
  }, [covered])

  async function send(input: string, ofDraft: boolean) {
    setPending(true)
    setFeedback(null)
    try {
      const result = await submit(input)
      const counts = tally(result)
      if (ofDraft && isSettled(counts)) setDraft('')
      if (counts.downloaded > 0) {
        setAsked(result)
        onAsk()
      } else setFeedback({ kind: 'summary', ...summarize(counts) })
    } catch (reason) {
      failureCount.current += 1
      const failure = explain(reason, (error) => errorText(error, text['error.submit.unknown']))
      const announced = isCovered.current
      if (announced) tell(text['sr.submitFailed'](failure.message))
      setFeedback({ kind: 'error', ofDraft, id: failureCount.current, announced, ...failure })
    } finally {
      setPending(false)
    }
  }

  function answer(counts: Tally) {
    const summary = summarize(counts)
    setAsked(null)
    setFeedback({ kind: 'summary', ...summary })
    tell(summary.text)
    onAnswered()
  }

  return {
    draft,
    edit(next) {
      setDraft(next)
      setFeedback(null)
    },
    submitDraft() {
      const input = draft.trim()
      if (input && !pending) void send(input, true)
    },
    submitDropped(input) {
      if (pending) return
      if (input) return void send(input, false)
      const notice = text['drop.notice.empty']
      setFeedback({ kind: 'summary', text: notice, tone: 'warn' })
      tell(notice)
    },
    pending,
    question: asked && {
      articles: asked.alreadyDownloaded,
      added: asked.added.length,
      skip: () => answer(tally(asked)),
      async redownload() {
        const forced = tally(
          await forceRedownload(asked.alreadyDownloaded.map(({ articleId }) => articleId)),
        )
        const before = tally(asked)
        answer({
          added: before.added + forced.added,
          duplicates: before.duplicates + forced.duplicates,
          downloaded: 0,
          listings: before.listings,
        })
      },
    },
    feedback,
    dismissFeedback: () => setFeedback(null),
  }
}
