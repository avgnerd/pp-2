import { useLayoutEffect, useRef, useState } from 'react'
import { explain, type Failure } from './failure'
import { isSettled, type Summary, summarize } from './submission'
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

export interface Intake {
  /** The text in the input. */
  draft: string
  edit(draft: string): void
  submitDraft(): void
  /** Submits dropped text and leaves the draft alone. */
  submitDropped(input: string): void
  /** A submission is on its way. There is never more than one. */
  pending: boolean
  feedback: Feedback | null
  dismissFeedback(): void
}

/** Takes text in, one submission at a time, and keeps track of what came of it. */
export function useIntake(
  { submit, tell }: Pick<Downloader, 'submit' | 'tell'>,
  /** A dialog is open, and an alert in the main window would go unheard. */
  covered: boolean,
): Intake {
  const [draft, setDraft] = useState('')
  const [pending, setPending] = useState(false)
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
      setFeedback({ kind: 'summary', ...summarize(result) })
      if (ofDraft && isSettled(result)) setDraft('')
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
    feedback,
    dismissFeedback: () => setFeedback(null),
  }
}
