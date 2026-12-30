import {
  type ReactNode,
  type RefObject,
  useCallback,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react'
import type { BackendAdapter, JobCommand } from './backend'
import { rowButton } from './buttons'
import { createCovers } from './covers'
import { DismissButton, FailureCallout } from './ErrorDetails'
import { explain } from './failure'
import { useFocusLoss } from './focus'
import { JobRow } from './JobRow'
import { isActive, lastCommand, mainCommand } from './job'
import { column } from './layout'
import { QueueToolbar } from './QueueToolbar'
import { isInTab, search, searchNews, type Tab } from './filter'
import { clearCompletedErrorText, text } from './text'
import type { Downloader } from './useDownloader'
import type { PendingAction, ShownRows } from './useJobControl'
import { useRefusal } from './useRefusal'

/** 마지막 입력 뒤 검색 결과를 읽기까지의 시간. */
const SEARCH_NEWS_DELAY = 500
/** 한 프레임에 배치할 화면 밖 행의 수. */
const ROWS_PER_FRAME = 25

/**
 * 작업이 하나라도 있을 때의 목록. 탭과 검색어는 여기에 있으므로, 목록이 비면 처음으로
 * 돌아간다.
 */
export function Queue({
  backend,
  downloader,
  scroller,
  held,
  covered,
  popoverOpen,
  onEmptied,
}: {
  backend: BackendAdapter
  downloader: Downloader
  /** 목록의 스크롤 영역. 초점을 가진 버튼을 더는 쓸 수 없으면 대신 받는다. */
  scroller: RefObject<HTMLDivElement | null>
  /** 대기열이 보류되어 작업들이 기다린다. */
  held: boolean
  covered: boolean
  popoverOpen: boolean
  /** 초점을 가진 채 마지막 작업까지 사라진다. */
  onEmptied(): void
}) {
  const { jobs, lastAdded, control, openOutput, copyUrl, tellAboutJob } = downloader
  const [tab, setTab] = useState<Tab>('all')
  const [query, setQuery] = useState('')
  const matches = search(jobs, query)
  // Never sort by id: ids are opaque, and the order is guaranteed.
  const visible = matches.filter((job) => isInTab(tab, job)).reverse()
  const searching = query.trim() !== ''

  const whole = useRef<HTMLElement>(null)
  useFocusLoss(whole, onEmptied)
  const panel = useRef<HTMLDivElement>(null)
  const loseRowFocus = useRowFocus(panel, visible.map(({ id }) => id))
  useSettledRows(panel)
  const loseButtonFocus = () => scroller.current?.focus()

  // Bring added jobs into view. Nothing else moves the scroll position.
  const showAdded = useEffectEvent(() => {
    const added = new Set(lastAdded)
    if (!visible.some(({ id }) => added.has(id))) return
    // 짧은 창에서 보류 중이면 바깥이 대신 스크롤된다.
    for (const element of [scroller.current, whole.current]) if (element) element.scrollTop = 0
  })
  useLayoutEffect(() => showAdded(), [lastAdded])

  /** 실행해도 되는지 묻고 있는 명령과 그 작업. 한 번에 하나뿐이다. */
  const [asked, setAsked] = useState<{ jobId: string; command: JobCommand } | null>(null)
  const stillAsking =
    !covered &&
    visible.some(
      (job) =>
        job.id === asked?.jobId &&
        (mainCommand(job) === asked.command || lastCommand(job) === asked.command),
    )
  // 감추기만 하면, 끝난 작업을 재시도하거나 가려진 행이 돌아올 때 다시 나타난다.
  if (asked !== null && !stillAsking) setAsked(null)
  const ask = useCallback(
    (jobId: string, command: JobCommand | null) =>
      setAsked((now) => (command ? { jobId, command } : now?.jobId === jobId ? null : now)),
    [],
  )

  /** 작업마다 응답을 기다리는 동작. 행이 가려졌다 돌아와도 기다리고 있어야 한다. */
  const [pending, setPending] = useState<ReadonlyMap<string, PendingAction>>(new Map())
  const wait = useCallback((jobId: string, action: PendingAction | null) => {
    setPending((now) => {
      const next = new Map(now)
      if (action) next.set(jobId, action)
      else next.delete(jobId)
      return next
    })
  }, [])

  const shownRows = useRef<ShownRows>(new Map())
  const [covers] = useState(() => createCovers(backend))

  const [clearing, setClearing] = useState(false)
  const { refusal, refuse, dismissRefusal } = useRefusal(covered, tellAboutJob)
  const clearButton = useRef<HTMLButtonElement>(null)

  async function clearCompleted() {
    setAsked(null)
    setClearing(true)
    dismissRefusal()
    try {
      await downloader.clearCompleted()
    } catch (reason) {
      const failure = explain(reason, clearCompletedErrorText)
      refuse(failure, text['sr.clearCompletedFailed'](failure.message))
    } finally {
      setClearing(false)
    }
  }

  const searchInput = useRef<HTMLInputElement>(null)
  const allTab = useRef<HTMLButtonElement>(null)
  /** 아직 결과를 읽지 않은 마지막 입력. 입력할 때마다 새 객체다. */
  const [unread, setUnread] = useState<object | null>(null)
  const readResults = useEffectEvent(() => {
    if (searching) tellAboutJob(searchNews(jobs, tab, query))
  })
  useEffect(() => {
    if (!unread) return
    const timer = setTimeout(() => readResults(), SEARCH_NEWS_DELAY)
    return () => clearTimeout(timer)
  }, [unread])

  function selectTab(next: Tab) {
    if (next === tab) return
    setTab(next)
    setUnread(null)
    if (searching) tellAboutJob(searchNews(jobs, next, query))
  }

  function clearSearch() {
    setQuery('')
    setUnread(null)
    searchInput.current?.focus()
    tellAboutJob(text['sr.searchCleared'](jobs.filter((job) => isInTab(tab, job)).length))
  }

  const showAllTab = (
    <CardButton
      key="all"
      onPress={() => {
        selectTab('all')
        allTab.current?.focus()
      }}
      onFocusLost={loseButtonFocus}
    >
      {text['queue.showAllTab']}
    </CardButton>
  )
  const clearSearchButton = (
    <CardButton key="clear" onPress={clearSearch} onFocusLost={loseButtonFocus}>
      {text['queue.searchClear']}
    </CardButton>
  )

  const sink = useMemo(
    () => ({ control, openOutput, copyUrl, tellAboutJob }),
    [control, openOutput, copyUrl, tellAboutJob],
  )

  return (
    <section
      ref={whole}
      aria-labelledby="queue-heading"
      className={`queue flex min-h-0 flex-1 flex-col ${held ? 'held' : ''}`}
    >
      <h2 id="queue-heading" className="sr-only">
        {text['queue.heading']}
      </h2>
      <QueueToolbar
        jobs={jobs}
        tab={tab}
        onTab={selectTab}
        query={query}
        onQuery={(next, settled) => {
          setQuery(next)
          setUnread(settled ? {} : null)
        }}
        onClearSearch={clearSearch}
        popoverOpen={popoverOpen}
        clearing={clearing}
        onClearCompleted={clearCompleted}
        onFocusLost={loseButtonFocus}
        allTab={allTab}
        searchInput={searchInput}
        clearButton={clearButton}
      />
      <div
        ref={scroller}
        role="group"
        tabIndex={0}
        aria-label={text['queue.listAriaLabel']}
        className="queue-list min-h-0 flex-1 -outline-offset-2 overflow-y-auto [scrollbar-gutter:stable]"
      >
        <div className={`${column} px-4 py-3`}>
          {refusal && (
            <div className="mb-2">
              <FailureCallout failure={refusal.failure} alertId={refusal.alertId}>
                <DismissButton
                  label={text['action.errorDismissAria']}
                  onDismiss={dismissRefusal}
                  onFocusLost={() => clearButton.current?.focus()}
                />
              </FailureCallout>
            </div>
          )}
          {searching && visible.length > 0 && (
            <p className="pb-2 text-meta text-secondary">
              {text['queue.searchResultCount'](visible.length)}
            </p>
          )}
          <div
            ref={panel}
            id="queue-tabpanel"
            role="tabpanel"
            aria-labelledby={`queue-tab-${tab}`}
          >
            {visible.length > 0 ? (
              <ul
                role="list"
                className="divide-y divide-divider rounded-lg border border-divider bg-card"
              >
                {visible.map((job) => {
                  const confirming = job.id === asked?.jobId ? asked.command : null
                  return (
                    <JobRow
                      key={job.id}
                      job={job}
                      held={held && isActive(job.status)}
                      downloader={sink}
                      covers={covers}
                      confirming={confirming}
                      onConfirming={ask}
                      pending={pending.get(job.id) ?? null}
                      onPending={wait}
                      shownRows={shownRows}
                      blocked={clearing && job.status === 'completed'}
                      covered={covered}
                      popoverOpen={confirming !== null && popoverOpen}
                      onFocusLost={loseRowFocus}
                    />
                  )
                })}
              </ul>
            ) : searching && matches.length > 0 ? (
              <NothingShown
                title={text['queue.emptySearch.inTabTitle'](text[`queue.tab.${tab}`])}
                help={text['queue.emptySearch.otherTabHint'](matches.length)}
              >
                {showAllTab}
                {clearSearchButton}
              </NothingShown>
            ) : searching ? (
              <NothingShown
                title={text['queue.emptySearch.title']}
                help={text['queue.emptySearch.help']}
              >
                {clearSearchButton}
              </NothingShown>
            ) : (
              // 작업이 있으므로 `전체` 탭은 비지 않는다.
              <NothingShown title={text[`queue.emptyTab.${tab as Exclude<Tab, 'all'>}`]}>
                {showAllTab}
              </NothingShown>
            )}
          </div>
        </div>
      </div>
    </section>
  )
}

/** 작업은 있지만 탭과 검색에 맞는 것이 없다. */
function NothingShown({
  title,
  help,
  children,
}: {
  title: string
  help?: string
  children: ReactNode
}) {
  return (
    <div className="rounded-lg border border-divider bg-card px-4 py-8 text-center">
      <p>{title}</p>
      {help && <p className="mt-1 text-meta text-secondary">{help}</p>}
      <div className="mt-3 flex flex-wrap justify-center gap-2">{children}</div>
    </div>
  )
}

function CardButton({
  onPress,
  onFocusLost,
  children,
}: {
  onPress(): void
  /** 초점을 가진 채 사라진다. */
  onFocusLost(): void
  children: string
}) {
  const button = useRef<HTMLButtonElement>(null)
  useFocusLoss(button, onFocusLost)
  return (
    <button ref={button} type="button" onClick={onPress} className={rowButton}>
      {children}
    </button>
  )
}

/**
 * 수백 행을 한꺼번에 배치하면 탭을 바꿀 때마다 화면이 멈춘다. 새로 나온 행은 CSS가
 * 화면에 보이는 것만 먼저 그리게 하고, 나머지는 프레임마다 조금씩 푼다.
 */
function useSettledRows(panel: RefObject<HTMLElement | null>) {
  useEffect(() => {
    let frame = requestAnimationFrame(settle)
    function settle() {
      const waiting = panel.current!.querySelectorAll<HTMLElement>('.job-row:not([data-settled])')
      if (waiting.length === 0) return
      for (const row of [...waiting].slice(0, ROWS_PER_FRAME)) row.dataset.settled = ''
      frame = requestAnimationFrame(settle)
    }
    return () => cancelAnimationFrame(frame)
  })
}

/**
 * 초점을 가진 행이 사라지면 바로 아래에 남은 행으로, 없으면 위의 행으로 옮긴다.
 * 버튼이 아니라 행이 받으므로, 키를 연달아 눌러도 다음 작업에는 아무 일도 없다.
 * 보이는 행이 없으면 빈 결과 카드의 첫 버튼이 받는다. 행이 사라지기 직전에 부를
 * 함수를 돌려준다.
 */
function useRowFocus(panel: RefObject<HTMLElement | null>, ids: string[]) {
  const shown = useRef(ids)
  const lost = useRef<string | null>(null)
  useLayoutEffect(() => {
    if (lost.current !== null) {
      const at = shown.current.indexOf(lost.current)
      const nearest = [...shown.current.slice(at), ...shown.current.slice(0, at).reverse()]
      const next = nearest.find((id) => ids.includes(id))
      const target = next
        ? panel.current!.querySelectorAll<HTMLElement>('li')[ids.indexOf(next)]
        : panel.current!.querySelector<HTMLElement>('button')
      target?.focus()
      lost.current = null
    }
    shown.current = ids
  })
  return useCallback((id: string) => {
    lost.current = id
  }, [])
}
