import { useCallback, useEffect, useReducer, useState } from 'react'
import { announceChanges, commandOutcome, holdNews, type ProgressLog } from './announcements'
import type {
  BackendAdapter,
  DownloadJob,
  EngineSnapshot,
  JobCommand,
  ProgressUpdate,
  QueueHold,
  SubmissionResult,
} from './backend'
import { describe } from './failure'
import { jobTitle, outputKind, visibleHold } from './job'
import { newer, withProgress } from './snapshot'
import { needsAnswer, summarize, tally } from './submission'
import { text } from './text'

/** 사용자가 한 일의 결과나 보류 소식을 읽은 뒤 진행률을 읽지 않는 시간. */
const QUIET_WINDOW = 3_000
/** 전체 상태를 다시 받지 못했을 때 또 물어보기까지의 시간. */
const RESYNC_RETRY = 1_000

type Phase = 'booting' | 'unreachable' | 'reconnecting' | 'ready'

interface State {
  phase: Phase
  /** Raw text of the last connection failure, when it had any. */
  failureDetail: string | null
  /** The newest snapshot received, whichever way it arrived. */
  snapshot: EngineSnapshot
  /** 앞의 것을 놓쳐 반영하지 못한 갱신 중 가장 새로운 `revision`. */
  missedRevision: number
  /** 작업을 추가한 마지막 제출이 만든 작업들. 제출마다 새 배열이다. */
  lastAdded: string[]
  /** What a screen reader should say next, and what it was last given. */
  unspoken: string[]
  /**
   * 대화상자가 닫히면 알릴 작업 소식. 열려 있지 않으면 `null`이다. `answered`는
   * 그중에 사용자가 보낸 명령의 결과가 있는지를, `hold`는 대화상자를 열 때 보이던
   * 보류를 뜻한다.
   */
  deferred: { messages: string[]; answered: boolean; hold: QueueHold | null } | null
  progressLog: ProgressLog
  /** 다시 시작하라고 했지만 아직 `failed`로만 보인 작업. 중간 스냅샷은 빠질 수 있다. */
  restarting: ReadonlySet<string>
  /** `QUIET_WINDOW`를 재기 시작한 때. */
  quietSince: number
  announcement: Announcement
}

export interface Announcement {
  /** Tells two announcements with the same text apart. */
  id: number
  text: string
}

type Action =
  | { type: 'snapshot'; snapshot: EngineSnapshot; now: number }
  | { type: 'progress'; update: ProgressUpdate; now: number }
  | { type: 'connected'; snapshot: EngineSnapshot }
  | { type: 'unreachable'; detail: string | null }
  | { type: 'reconnect' }
  /** `message`는 결과를 알릴 글. 아직 물어볼 것이 있으면 `null`이다. */
  | { type: 'submitted'; result: SubmissionResult; message: string | null; now: number }
  | { type: 'restarting'; jobId: string }
  | {
      type: 'controlled'
      command: JobCommand
      /** 명령을 보낼 때의 작업. */
      job: DownloadJob
      snapshot: EngineSnapshot
      now: number
    }
  | {
      type: 'cleared'
      /** 명령을 보낼 때 완료되어 있던 작업들. */
      completed: DownloadJob[]
      snapshot: EngineSnapshot
      now: number
    }
  | { type: 'told'; message: string; now: number }
  | { type: 'told_about_job'; message: string; now: number }
  | { type: 'pause_job_news' }
  | { type: 'resume_job_news'; now: number }
  | { type: 'speak' }

const initialState: State = {
  phase: 'booting',
  failureDetail: null,
  snapshot: { revision: -1, jobs: [], hold: null },
  missedRevision: -1,
  lastAdded: [],
  unspoken: [],
  deferred: null,
  progressLog: new Map(),
  restarting: new Set(),
  quietSince: -Infinity,
  announcement: { id: 0, text: '' },
}

function reduce(state: State, action: Action): State {
  switch (action.type) {
    case 'snapshot':
      return receive(state, action.snapshot, action.now)
    case 'progress': {
      const { baseRevision, revision } = action.update
      if (baseRevision > state.snapshot.revision) {
        return { ...state, missedRevision: Math.max(state.missedRevision, revision) }
      }
      return receive(state, withProgress(state.snapshot, action.update), action.now)
    }
    case 'connected':
      return { ...state, phase: 'ready', snapshot: newer(state.snapshot, action.snapshot) }
    case 'unreachable':
      return { ...state, phase: 'unreachable', failureDetail: action.detail }
    case 'reconnect':
      return { ...state, phase: 'reconnecting' }
    case 'submitted': {
      const added = action.result.added.map(({ jobId }) => jobId)
      return receive(
        {
          ...(action.message === null ? state : tellUser(state, action.message, action.now)),
          lastAdded: added.length > 0 ? added : state.lastAdded,
        },
        action.result.snapshot,
        action.now,
      )
    }
    case 'restarting':
      return { ...state, restarting: new Set(state.restarting).add(action.jobId) }
    case 'controlled': {
      const { jobs } = newer(state.snapshot, action.snapshot)
      const failedUnseen = state.restarting.has(action.job.id)
      const outcome = commandOutcome(action.command, action.job, jobs, failedUnseen)
      return receive(
        outcome ? tellAboutJob(state, outcome, action.now) : state,
        action.snapshot,
        action.now,
      )
    }
    case 'cleared': {
      const { jobs } = newer(state.snapshot, action.snapshot)
      const left = new Set(jobs.map(({ id }) => id))
      const count = action.completed.filter(({ id }) => !left.has(id)).length
      return receive(
        count > 0 ? tellAboutJob(state, text['sr.completedCleared'](count), action.now) : state,
        action.snapshot,
        action.now,
      )
    }
    case 'told':
      return tellUser(state, action.message, action.now)
    case 'told_about_job':
      return tellAboutJob(state, action.message, action.now)
    case 'pause_job_news':
      return {
        ...state,
        deferred: state.deferred ?? {
          messages: [],
          answered: false,
          hold: visibleHold(state.snapshot),
        },
      }
    case 'resume_job_news': {
      if (!state.deferred) return state
      const { messages, answered, hold } = state.deferred
      const news = holdNews(hold, state.snapshot)
      return {
        ...state,
        unspoken: [...state.unspoken, ...(news ? [news] : []), ...messages],
        deferred: null,
        quietSince: answered || news ? action.now : state.quietSince,
      }
    }
    case 'speak':
      return {
        ...state,
        unspoken: [],
        announcement: { id: state.announcement.id + 1, text: state.unspoken.join(' ') },
      }
  }
}

/** Queues the answer to something the user did, and keeps progress off it. */
function tellUser(state: State, message: string, now: number): State {
  return { ...state, unspoken: [...state.unspoken, message], quietSince: now }
}

/** `tellUser`와 같지만, 대화상자가 열려 있으면 다른 작업 소식과 함께 미룬다. */
function tellAboutJob(state: State, message: string, now: number): State {
  if (!state.deferred) return tellUser(state, message, now)
  const messages = [...state.deferred.messages, message]
  return { ...state, deferred: { ...state.deferred, messages, answered: true } }
}

function receive(state: State, incoming: EngineSnapshot, now: number): State {
  const snapshot = newer(state.snapshot, incoming)
  // What happened before the list was first shown is not news.
  if (snapshot === state.snapshot || state.phase !== 'ready') return { ...state, snapshot }
  // 대화상자가 열려 있으면 닫을 때 한꺼번에 비교한다.
  const news = state.deferred ? null : holdNews(visibleHold(state.snapshot), snapshot)
  const quietSince = news ? now : state.quietSince
  const { messages, log } = announceChanges(
    state.snapshot.jobs,
    snapshot.jobs,
    state.progressLog,
    now,
    state.deferred !== null || now - quietSince < QUIET_WINDOW,
  )
  return {
    ...state,
    snapshot,
    ...(state.deferred
      ? {
          deferred: {
            ...state.deferred,
            messages: [...state.deferred.messages, ...messages],
          },
        }
      : { unspoken: [...state.unspoken, ...(news ? [news] : []), ...messages] }),
    quietSince,
    progressLog: log,
    restarting: new Set(
      snapshot.jobs
        .filter(({ id, status }) => status === 'failed' && state.restarting.has(id))
        .map(({ id }) => id),
    ),
  }
}

export interface Downloader {
  phase: Phase
  failureDetail: string | null
  /** Submission order, oldest first. 바뀌지 않은 작업은 같은 객체로 남는다. */
  jobs: DownloadJob[]
  hold: QueueHold | null
  /** 작업을 추가한 마지막 제출이 만든 작업들. 제출마다 새 배열이다. */
  lastAdded: string[]
  announcement: Announcement
  reconnect(): void
  /**
   * Settles like `BackendAdapter.submitText`. 이미 받은 것이나 **Listing**이 있으면 결과를
   * 알리지 않으므로, 사용자가 고른 뒤에 알려야 한다.
   */
  submit(input: string): Promise<SubmissionResult>
  /** `BackendAdapter.forceRedownload`와 같이 끝난다. 결과는 알리지 않는다. */
  forceRedownload(articleIds: number[]): Promise<SubmissionResult>
  /** `BackendAdapter.addListingSelection`과 같이 끝난다. 결과는 알리지 않는다. */
  addListingSelection: BackendAdapter['addListingSelection']
  /** 다른 답에 함께 온 상태를, 지금 것보다 새로우면 반영한다. */
  applySnapshot(snapshot: EngineSnapshot): void
  /** 완료된 작업을 목록에서 비우고 건수를 알린다. `controlJob`과 같이 거부된다. */
  clearCompleted(): Promise<void>
  /** `BackendAdapter.controlJob`과 같이 끝난다. 뜻대로 되었으면 결과를 알린다. */
  control(command: JobCommand, job: DownloadJob): Promise<void>
  /** `BackendAdapter.openJobOutput`과 같이 끝난다. 열었으면 알린다. */
  openOutput(job: DownloadJob): Promise<void>
  /** 원본 URL을 복사하고 알린다. `BackendAdapter.copyText`와 같이 거부된다. */
  copyUrl(job: DownloadJob): Promise<void>
  /** 작업 목록에 관해 `message`를 알린다. 대화상자가 열려 있으면 닫힌 뒤에 알린다. */
  tellAboutJob(message: string): void
  /** Has a screen reader say `message`, an answer to something the user did. */
  tell(message: string): void
  /**
   * Keeps job announcements from talking over a dialog. Progress is dropped
   * until `resumeJobNews`, which then reports the endings and `tellAboutJob`.
   */
  pauseJobNews(): void
  resumeJobNews(): void
}

/** Keeps the interface in step with the engine behind `backend`. */
export function useDownloader(backend: BackendAdapter): Downloader {
  const [state, dispatch] = useReducer(reduce, initialState)
  const connecting = state.phase === 'booting' || state.phase === 'reconnecting'

  // Each attempt listens afresh, and listening outlives a successful attempt.
  const [attempt, nextAttempt] = useReducer((count: number) => count + 1, 0)
  useEffect(() => {
    let active = true
    const subscriptions: (() => void)[] = []
    const stopListening = () => subscriptions.splice(0).forEach((stop) => stop())

    async function connect() {
      try {
        // Events sent before this resolves are lost, so listen first.
        subscriptions.push(
          await backend.onJobsChanged((snapshot) => {
            if (active) dispatch({ type: 'snapshot', snapshot, now: performance.now() })
          }),
        )
        subscriptions.push(
          await backend.onJobsProgress((update) => {
            if (active) dispatch({ type: 'progress', update, now: performance.now() })
          }),
        )
        if (!active) return
        const snapshot = await backend.listJobs()
        if (active) dispatch({ type: 'connected', snapshot })
      } catch (reason) {
        if (active) dispatch({ type: 'unreachable', detail: describe(reason) })
      } finally {
        if (!active) stopListening()
      }
    }
    void connect()

    return () => {
      active = false
      stopListening()
    }
  }, [backend, attempt])

  const reconnect = useCallback(() => {
    if (connecting) return
    dispatch({ type: 'reconnect' })
    nextAttempt()
  }, [connecting])

  // 갱신이 여기서 멎어도 맞춰지도록, 따라잡을 때까지 한 번에 하나씩 물어본다.
  const [resyncing, setResyncing] = useState(false)
  const behind = state.phase === 'ready' && state.missedRevision > state.snapshot.revision
  const resync = behind && !resyncing
  useEffect(() => {
    if (!resync) return
    setResyncing(true)
    backend.listJobs().then(
      (snapshot) => {
        dispatch({ type: 'snapshot', snapshot, now: performance.now() })
        setResyncing(false)
      },
      () => setTimeout(() => setResyncing(false), RESYNC_RETRY),
    )
  }, [backend, resync])

  const submit = useCallback(
    async (input: string) => {
      const result = await backend.submitText(input)
      const counts = tally(result)
      const message = needsAnswer(counts) ? null : summarize(counts).text
      dispatch({ type: 'submitted', result, message, now: performance.now() })
      return result
    },
    [backend],
  )

  const forceRedownload = useCallback(
    async (articleIds: number[]) => {
      const result = await backend.forceRedownload(articleIds)
      dispatch({ type: 'submitted', result, message: null, now: performance.now() })
      return result
    },
    [backend],
  )

  const addListingSelection = useCallback<BackendAdapter['addListingSelection']>(
    async (articles) => {
      const result = await backend.addListingSelection(articles)
      dispatch({ type: 'submitted', result, message: null, now: performance.now() })
      return result
    },
    [backend],
  )

  const applySnapshot = useCallback((snapshot: EngineSnapshot) => {
    dispatch({ type: 'snapshot', snapshot, now: performance.now() })
  }, [])

  const { jobs } = state.snapshot
  const clearCompleted = useCallback(async () => {
    const completed = jobs.filter(({ status }) => status === 'completed')
    const snapshot = await backend.clearCompletedJobs()
    dispatch({ type: 'cleared', completed, snapshot, now: performance.now() })
  }, [backend, jobs])

  const control = useCallback(
    async (command: JobCommand, job: DownloadJob) => {
      if (command === 'retry_job' || command === 'start_over_job') {
        dispatch({ type: 'restarting', jobId: job.id })
      }
      const snapshot = await backend.controlJob(command, job.id)
      dispatch({ type: 'controlled', command, job, snapshot, now: performance.now() })
    },
    [backend],
  )

  const tellAboutJob = useCallback(
    (message: string) =>
      dispatch({ type: 'told_about_job', message, now: performance.now() }),
    [],
  )

  const openOutput = useCallback(
    async (job: DownloadJob) => {
      await backend.openJobOutput(job.id)
      const opened = text[outputKind(job) === 'folder' ? 'sr.folderOpened' : 'sr.fileOpened']
      tellAboutJob(opened(jobTitle(job)))
    },
    [backend, tellAboutJob],
  )

  const copyUrl = useCallback(
    async (job: DownloadJob) => {
      await backend.copyText(job.sourceUrl)
      tellAboutJob(text['sr.urlCopied'](jobTitle(job)))
    },
    [backend, tellAboutJob],
  )

  const tell = useCallback(
    (message: string) => dispatch({ type: 'told', message, now: performance.now() }),
    [],
  )

  const pauseJobNews = useCallback(() => dispatch({ type: 'pause_job_news' }), [])
  const resumeJobNews = useCallback(() => dispatch({ type: 'resume_job_news', now: performance.now() }), [])

  // Several changes can land in one render; they are spoken together so that
  // none of them replaces another unheard.
  const hasUnspoken = state.unspoken.length > 0
  useEffect(() => {
    if (hasUnspoken) dispatch({ type: 'speak' })
  }, [hasUnspoken])

  return {
    phase: state.phase,
    failureDetail: state.failureDetail,
    jobs,
    hold: state.snapshot.hold,
    lastAdded: state.lastAdded,
    announcement: state.announcement,
    reconnect,
    submit,
    forceRedownload,
    addListingSelection,
    applySnapshot,
    clearCompleted,
    control,
    openOutput,
    copyUrl,
    tellAboutJob,
    tell,
    pauseJobNews,
    resumeJobNews,
  }
}
