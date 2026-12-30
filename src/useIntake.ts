import { useLayoutEffect, useRef, useState } from 'react'
import type { BackendAdapter, DownloadedArticle, ListingKind, SubmissionResult } from './backend'
import { explain, type Failure } from './failure'
import {
  foundAnything,
  needsAnswer,
  plus,
  type Summary,
  summarize,
  type Tally,
  tally,
} from './submission'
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

/** 제출한 **Listing** 가운데 지금 고를 차례인 것. */
export interface ListingTurn {
  kind: ListingKind
  url: string
  /** 1부터 센 차례. */
  current: number
  total: number
  /**
   * 고른 것을 추가하고 다음으로 넘어간다. 거부되면 이 차례에 머문다. `dropped`는 고른 뒤
   * 대기열에 들어가 `articles`에서 빠진 작품의 수이며, 중복으로 센다.
   */
  add(
    articles: Parameters<BackendAdapter['addListingSelection']>[0],
    dropped: number,
  ): Promise<void>
  /** 추가하지 않고 다음으로 넘어간다. */
  skip(): void
  /** 남은 것까지 모두 그만둔다. */
  closeAll(): void
}

/** 사용자가 마저 골라야 하는 제출. */
interface Unfinished {
  result: SubmissionResult
  /** 지금까지의 결과. */
  counts: Tally
  /** 0이면 이미 받은 작품을 묻고, 그 뒤로는 몇 번째 **Listing**인지다. */
  step: number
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
  /** 고르기를 기다리는 **Listing**. `question`에 답한 뒤에 차례로 나온다. */
  listing: ListingTurn | null
  feedback: Feedback | null
  dismissFeedback(): void
}

/** Takes text in, one submission at a time, and keeps track of what came of it. */
export function useIntake(
  {
    submit,
    forceRedownload,
    addListingSelection,
    tell,
  }: Pick<Downloader, 'submit' | 'forceRedownload' | 'addListingSelection' | 'tell'>,
  {
    covered,
    onAsk,
    onAnswered,
  }: {
    /** A dialog is open, and an alert in the main window would go unheard. */
    covered: boolean
    /** `question`이나 `listing`이 생겼다. */
    onAsk(): void
    /** 모두 답했고, 그 결과를 알렸다. */
    onAnswered(): void
  },
): Intake {
  const [draft, setDraft] = useState('')
  const [pending, setPending] = useState(false)
  const [unfinished, setUnfinished] = useState<Unfinished | null>(null)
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
      if (ofDraft && foundAnything(counts)) setDraft('')
      if (needsAnswer(counts)) {
        setUnfinished({ result, counts, step: counts.downloaded > 0 ? 0 : 1 })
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

  /** `at`까지 답해 결과가 `counts`가 되었다. 남은 **Listing**이 있으면 이어서 고른다. */
  function proceed(at: Unfinished, counts: Tally) {
    const step = at.step + 1
    const total = at.result.listings.length
    if (step > total) return finish(counts)
    setUnfinished({ result: at.result, counts, step })
    if (at.step === 0) return
    const added = counts.added - at.counts.added
    tell(
      added > 0
        ? text['sr.listingAddedAndNext'](added, step, total)
        : text['sr.listingNext'](step, total),
    )
  }

  function finish(counts: Tally) {
    const summary = summarize(counts)
    setUnfinished(null)
    setFeedback({ kind: 'summary', ...summary })
    tell(summary.text)
    onAnswered()
  }

  function questionOf(at: Unfinished): DuplicateQuestion {
    const { alreadyDownloaded, added } = at.result
    return {
      articles: alreadyDownloaded,
      added: added.length,
      skip: () => proceed(at, at.counts),
      async redownload() {
        const forced = await forceRedownload(alreadyDownloaded.map(({ articleId }) => articleId))
        proceed(at, plus({ ...at.counts, downloaded: 0 }, tally(forced)))
      },
    }
  }

  function turnOf(at: Unfinished): ListingTurn {
    const { listings } = at.result
    return {
      ...listings[at.step - 1]!,
      current: at.step,
      total: listings.length,
      async add(articles, dropped) {
        const counts = tally(await addListingSelection(articles))
        proceed(at, plus(at.counts, { ...counts, duplicates: counts.duplicates + dropped }))
      },
      skip: () => proceed(at, at.counts),
      closeAll: () => finish(at.counts),
    }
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
    question: unfinished?.step === 0 ? questionOf(unfinished) : null,
    listing: unfinished && unfinished.step > 0 ? turnOf(unfinished) : null,
    feedback,
    dismissFeedback: () => setFeedback(null),
  }
}
