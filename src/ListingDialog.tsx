import {
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import {
  type BackendAdapter,
  type DownloadJob,
  isEngineError,
  type Listing,
} from './backend'
import { primaryButton, rowButton, secondaryButton } from './buttons'
import { ClearanceIcon, explainCheck, OpenWindowButton } from './ClearanceBadge'
import { Cover } from './Cover'
import type { Covers } from './covers'
import { Dialog } from './Dialog'
import { DismissButton, FailureCallout } from './ErrorDetails'
import { explain, type Failure } from './failure'
import { describeNotice } from './HoldBanner'
import type { Notice } from './job'
import { isComposing } from './keyboard'
import { LanguagePill } from './LanguagePill'
import { earliestResume, remainingText, useShownWait } from './rateLimit'
import { listingAddErrorText, listingLoadErrorText, text } from './text'
import type { Clearance } from './useClearance'
import type { Downloader } from './useDownloader'
import type { ListingTurn } from './useIntake'
import { type Item, useListingSelection } from './useListingSelection'

interface Props {
  backend: BackendAdapter
  covers: Covers
  turn: ListingTurn
  downloader: Pick<Downloader, 'jobs' | 'hold' | 'rateLimit' | 'tell' | 'applySnapshot'>
  clearance: Clearance
  /** 목록의 답을 기다리는지가 바뀌었다. */
  onReading(reading: boolean): void
}

/** **Listing** 하나를 읽어, 추가할 작품을 고르게 한다. */
export function ListingDialog(props: Props) {
  const { turn, downloader } = props
  /** 추가를 누른 때의 작업들. 답이 올 때까지 이것으로 그려, 고른 모습을 그대로 둔다. */
  const [jobsAtAdd, setJobsAtAdd] = useState<DownloadJob[] | null>(null)
  const adding = jobsAtAdd !== null
  return (
    <Dialog
      id="listing-dialog"
      title={
        turn.total > 1
          ? text['listing.titleProgress'](turn.current, turn.total)
          : text['listing.title']
      }
      subtitle={
        <p
          id="listing-dialog-source"
          className="mt-0.5 flex min-w-0 items-center gap-1.5 text-meta text-secondary"
        >
          <span className="shrink-0">{text[`listing.kind.${turn.kind}`]}</span>
          <span aria-hidden="true">·</span>
          <span dir="ltr" title={turn.url} className="min-w-0 truncate font-mono text-muted">
            {turn.url}
          </span>
        </p>
      }
      wide
      describedBy="listing-dialog-source"
      closeLabel={text['listing.closeAria']}
      closeDisabled={adding}
      onClose={() => {
        if (!adding) turn.skip()
      }}
    >
      {/* 다음 목록으로 넘어가면 선택과 스크롤과 오류가 모두 처음으로 돌아간다. */}
      <Contents
        key={turn.current}
        {...props}
        jobs={jobsAtAdd ?? downloader.jobs}
        adding={adding}
        onAdding={(adding) => setJobsAtAdd(adding ? downloader.jobs : null)}
      />
    </Dialog>
  )
}

type Page =
  | { phase: 'loading' }
  | { phase: 'loaded'; listing: Listing }
  | { phase: 'failed'; failure: Failure; layoutChanged: boolean }

function Contents({
  backend,
  covers,
  turn,
  downloader,
  clearance,
  onReading,
  jobs,
  adding,
  onAdding,
}: Props & { jobs: DownloadJob[]; adding: boolean; onAdding(adding: boolean): void }) {
  const { url } = turn
  const { hold, rateLimit, tell } = downloader
  const [page, setPage] = useState<Page>({ phase: 'loading' })
  const [attempt, setAttempt] = useState(0)
  /** 마지막으로 보낸 읽기 요청. */
  const [request, setRequest] = useState<string | null>(null)

  const receive = useEffectEvent((listing: Listing) => {
    const { candidates, snapshot } = listing
    downloader.applySnapshot(snapshot)
    setPage({ phase: 'loaded', listing })
    const selected = candidates.filter(({ completed, active }) => !completed && !active).length
    tell(
      candidates.length > 0
        ? text['sr.listingLoaded'](candidates.length, selected)
        : text['sr.listingEmpty'],
    )
  })
  useEffect(() => {
    const requestId = crypto.randomUUID()
    setRequest(requestId)
    let waiting = true
    function settle(show: () => void) {
      if (waiting) show()
      waiting = false
    }
    backend.loadListing(url, requestId).then(
      (listing) => settle(() => receive(listing)),
      (reason) =>
        settle(() =>
          setPage({
            phase: 'failed',
            failure: explain(reason, listingLoadErrorText),
            layoutChanged: isEngineError(reason) && reason.code === 'site_layout_changed',
          }),
        ),
    )
    return () => {
      // 취소에 실패해도 늦게 온 답은 버린다.
      if (waiting) backend.cancelListing(requestId).catch(() => {})
      waiting = false
    }
  }, [backend, url, attempt])

  const reading = page.phase === 'loading'
  const reportReading = useEffectEvent(onReading)
  useLayoutEffect(() => {
    reportReading(reading)
    return () => reportReading(false)
  }, [reading])
  const waits = rateLimit?.listings.filter(({ requestId }) => requestId === request) ?? []
  // 보류에 가려진 동안에는 보이지 않는 것이므로, 풀리면 보여 줄지 다시 따진다.
  const resumeAt = useShownWait(reading && !hold ? earliestResume(waits) : null)
  const notice: Notice | null = !reading
    ? null
    : (hold ?? (resumeAt === null ? null : { kind: 'rateLimit', resumeAt }))
  useNoticeNews(reading, notice, tell)

  const selection = useListingSelection(page.phase === 'loaded' ? page.listing : null, jobs)
  const { items, selected } = selection
  const redownloads = selected.filter(({ redownload }) => redownload).length
  const choosing = items.length > 0

  const [addFailure, setAddFailure] = useState<Failure | null>(null)
  const addFailureCount = useRef(0)

  async function add() {
    onAdding(true)
    setAddFailure(null)
    try {
      await turn.add(
        selected.map(({ articleId, redownload }) => ({ articleId, redownload })),
        items.filter(({ chosen, active }) => chosen && active).length,
      )
    } catch (reason) {
      addFailureCount.current += 1
      setAddFailure(explain(reason, listingAddErrorText))
    } finally {
      onAdding(false)
    }
  }

  function check(articleId: number, checked: boolean) {
    setAddFailure(null)
    selection.check(articleId, checked)
  }

  function checkAll(change: () => number) {
    setAddFailure(null)
    tell(text['sr.listingSelectionChanged'](items.length, change()))
  }

  const body = useRef<HTMLDivElement>(null)
  const action = useRef<HTMLButtonElement>(null)
  const closeButton = useRef<HTMLButtonElement>(null)
  const addButton = useRef<HTMLButtonElement>(null)
  const { stop } = selection
  const focusItems = () => (stop ? checkboxOf(stop.articleId) : closeButton.current)?.focus()

  const view =
    page.phase === 'loaded' ? (choosing ? 'ready' : 'empty') : (notice?.kind ?? page.phase)
  const focusFirst = useEffectEvent(() => {
    if (view === 'ready') focusItems()
    else if (view === 'empty') closeButton.current!.focus()
    else if (view === 'failed' || view === 'clearanceRequired') action.current!.focus()
    // 바깥의 `Dialog`는 아직 `ref`를 받지 못했을 수 있다.
    else body.current!.closest<HTMLElement>('[role="dialog"]')!.focus()
  })
  useLayoutEffect(() => focusFirst(), [view])

  // 초점을 가진 채 쓸 수 없게 된 작품이나 버튼은 초점을 잃는다.
  useLayoutEffect(() => {
    if (!adding && document.activeElement?.matches('#listing-dialog-contents :disabled')) {
      focusItems()
    }
  })

  return (
    <div id="listing-dialog-contents" className="flex min-h-0 flex-col">
      {choosing && (
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-divider bg-subtle px-4 py-2">
          <SelectionSummary
            total={items.length}
            selected={selected.length}
            redownloads={redownloads}
          />
          <div className="flex gap-2">
            <button
              type="button"
              title={text['listing.selectNewTooltip']}
              disabled={adding || !selection.canSelectNew}
              onClick={() => checkAll(selection.selectNew)}
              className={rowButton}
            >
              {text['listing.selectNew']}
            </button>
            <button
              type="button"
              title={text['listing.deselectAllTooltip']}
              disabled={adding || selected.length === 0}
              onClick={() => checkAll(selection.deselectAll)}
              className={rowButton}
            >
              {text['listing.deselectAll']}
            </button>
          </div>
        </div>
      )}
      <div ref={body} className="min-h-0 flex-1 overflow-y-auto">
        {choosing ? (
          <ItemList
            items={items}
            stop={stop}
            covers={covers}
            disabled={adding}
            onCheck={check}
            onReach={selection.reach}
          />
        ) : page.phase === 'failed' ? (
          <div className="space-y-3 p-4">
            <FailureCallout id="listing-load-error" failure={page.failure} alertId={0} />
            {page.layoutChanged && (
              <p className="text-meta text-secondary">{text['listing.error.layoutHint']}</p>
            )}
            <div className="flex justify-center">
              <button
                ref={action}
                type="button"
                onClick={() => {
                  setPage({ phase: 'loading' })
                  setAttempt(attempt + 1)
                }}
                className={secondaryButton}
              >
                {text['listing.retry']}
              </button>
            </div>
          </div>
        ) : page.phase === 'loaded' ? (
          <div className="px-4 py-10 text-center">
            <p className="text-row-title">{text['listing.empty.title']}</p>
            <p className="mt-1 text-balance text-secondary">{text['listing.empty.body']}</p>
          </div>
        ) : notice ? (
          <HoldBox notice={notice} clearance={clearance} action={action} />
        ) : (
          <p
            aria-busy="true"
            className="flex items-center justify-center gap-2 px-4 py-10 text-muted"
          >
            <span aria-hidden="true" className="spinner" />
            {text['listing.loading']}
          </p>
        )}
      </div>
      <footer className="shrink-0 border-t border-divider bg-subtle px-4 py-3">
        {redownloads > 0 && (
          <p
            id="listing-redownload-notice"
            className="listing-redownload-notice mb-2.5 rounded-sm border border-warn-border bg-warn px-2.5 py-1.5 text-meta text-warn-text"
          >
            {text['listing.redownloadNotice'](redownloads)}
          </p>
        )}
        {addFailure && (
          <div className="mb-2.5">
            <FailureCallout
              id="listing-add-error"
              failure={addFailure}
              alertId={addFailureCount.current}
            >
              <DismissButton
                label={text['action.errorDismissAria']}
                onDismiss={() => setAddFailure(null)}
                onFocusLost={() => addButton.current?.focus()}
              />
            </FailureCallout>
          </div>
        )}
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2">
          {turn.current < turn.total && (
            <button
              type="button"
              disabled={adding}
              onClick={turn.closeAll}
              className={secondaryButton}
            >
              {text['listing.closeAll']}
            </button>
          )}
          <div className="ml-auto flex items-center gap-2">
            <button
              ref={closeButton}
              type="button"
              disabled={adding}
              onClick={turn.skip}
              className={`${secondaryButton} min-w-[88px]`}
            >
              {text[turn.current < turn.total ? 'listing.skipCurrent' : 'listing.close']}
            </button>
            {choosing && (
              <button
                ref={addButton}
                type="button"
                disabled={!adding && selected.length === 0}
                aria-disabled={adding || undefined}
                aria-busy={adding || undefined}
                aria-describedby={redownloads > 0 ? 'listing-redownload-notice' : undefined}
                onClick={adding ? undefined : add}
                className={`${primaryButton} min-w-[120px]`}
              >
                {adding && <span aria-hidden="true" className="spinner" />}
                {adding
                  ? text['listing.adding']
                  : selected.length > 0
                    ? text['listing.addCount'](selected.length)
                    : text['listing.addEmpty']}
              </button>
            )}
          </div>
        </div>
      </footer>
    </div>
  )
}

/** 읽는 동안 기다리는 이유가 생기고 바뀌고 없어지는 것을 알린다. 남은 시간은 처음에만 읽는다. */
function useNoticeNews(reading: boolean, notice: Notice | null, tell: (message: string) => void) {
  const news = notice && newsOf(notice)
  const told = useRef<typeof news>(null)
  const report = useEffectEvent(() => {
    if (news === told.current) return
    if (notice?.kind === 'rateLimit') {
      const remaining = remainingText(notice.resumeAt, Date.now())
      if (remaining) tell(text['sr.listingHoldRateLimit'](remaining))
    } else if (news !== 'rateLimit' && (news || reading)) {
      // 읽기까지 끝났으면 그 결과가 대신 알린다.
      tell(text[news ?? 'sr.listingHoldCleared'])
    }
    told.current = news
  })
  useEffect(() => report(), [news])
}

function newsOf(notice: Notice) {
  if (notice.kind === 'rateLimit') return 'rateLimit'
  if (notice.kind === 'networkBlocked') return 'sr.listingHoldNetwork'
  return notice.rejected ? 'sr.listingHoldClearanceRejected' : 'sr.listingHoldClearance'
}

/** 목록을 읽지 못하고 기다리는 이유. 배너는 가려져 있으므로 할 수 있는 일도 여기에 둔다. */
function HoldBox({
  notice,
  clearance,
  action,
}: {
  notice: Notice
  clearance: Clearance
  action: RefObject<HTMLButtonElement | null>
}) {
  const { status, refusal } = clearance
  const { look, title, body, icon, tone } = describeNotice(notice, status.state, 'listing.hold')
  return (
    <div className="p-4">
      <div
        className={`listing-hold-box mx-auto max-w-[440px] rounded-md border p-5 text-meta ${tone.banner}`}
      >
        <div className="flex items-start gap-2">
          <span className={`mt-0.5 shrink-0 ${tone.title}`}>
            <ClearanceIcon name={icon} />
          </span>
          <div className="min-w-0 flex-1">
            <h3 className={`font-semibold ${tone.title}`}>{title}</h3>
            <p className="text-secondary">{body}</p>
          </div>
        </div>
        {look === 'clearanceFailed' && (
          // 공유 알림 영역이 이미 읽었으므로 `alert`가 아니다.
          <div className="mt-3">
            <FailureCallout failure={explainCheck(status.error)} />
          </div>
        )}
        {notice.kind === 'clearanceRequired' && (
          <div className="mt-3 flex justify-end">
            <OpenWindowButton
              ref={action}
              clearance={clearance}
              from="banner"
              rejected={notice.rejected}
            />
          </div>
        )}
        {refusal?.from === 'banner' && (
          <div className="mt-3">
            <FailureCallout
              id="listing-clearance-open-error"
              failure={refusal.failure}
              alertId={refusal.id}
            />
          </div>
        )}
      </div>
    </div>
  )
}

function SelectionSummary({
  total,
  selected,
  redownloads,
}: {
  total: number
  selected: number
  redownloads: number
}) {
  let summary: ReactNode = text['listing.selectionSummary'](total, selected)
  if (redownloads > 0) {
    const [before, highlighted, after] = text['listing.selectionSummaryWithRedownload'](
      total,
      selected,
      redownloads,
    )
    summary = (
      <>
        {before}
        <span className="font-medium text-warn-text">{highlighted}</span>
        {after}
      </>
    )
  }
  return <p className="text-meta text-secondary">{summary}</p>
}

const checkboxOf = (articleId: number) => document.getElementById(`listing-item-${articleId}`)

/** 고를 작품들. 전체가 `Tab` 정류장 하나이고, 안에서는 화살표로 옮긴다. */
function ItemList({
  items,
  stop,
  covers,
  disabled,
  onCheck,
  onReach,
}: {
  items: Item[]
  /** `Tab`으로 들어오면 초점을 받는 작품. */
  stop: Item | null
  covers: Covers
  disabled: boolean
  onCheck(articleId: number, checked: boolean): void
  /** 초점이 옮겨 왔다. */
  onReach(articleId: number): void
}) {
  function move(event: KeyboardEvent) {
    if (isComposing(event.nativeEvent)) return
    const open = items.filter(({ active }) => !active)
    const at = open.findIndex(({ articleId }) => articleId === stop?.articleId)
    const target = {
      ArrowDown: open[at + 1],
      ArrowUp: open[at - 1],
      Home: open[0],
      End: open.at(-1),
    }
    if (!Object.hasOwn(target, event.key)) return
    event.preventDefault()
    const next = target[event.key as keyof typeof target]
    const checkbox = next && checkboxOf(next.articleId)
    checkbox?.focus({ preventScroll: true })
    // 체크박스만이 아니라 행 전체가 보이게 한다.
    checkbox?.closest('li')!.scrollIntoView({ block: 'nearest' })
  }

  return (
    <ul
      role="list"
      aria-label={text['listing.listAriaLabel']}
      onKeyDown={move}
      className="divide-y divide-divider"
    >
      {items.map((item) => (
        <ItemRow
          key={item.articleId}
          item={item}
          isStop={item === stop}
          covers={covers}
          disabled={disabled || item.active}
          onCheck={onCheck}
          onReach={onReach}
        />
      ))}
    </ul>
  )
}

function ItemRow({
  item: { articleId, title, language, active, completed, selected, redownload },
  isStop,
  covers,
  disabled,
  onCheck,
  onReach,
}: {
  item: Item
  isStop: boolean
  covers: Covers
  disabled: boolean
  onCheck(articleId: number, checked: boolean): void
  onReach(articleId: number): void
}) {
  const badge = 'pill rounded-sm px-1.5 text-badge whitespace-nowrap'
  return (
    <li>
      <label
        className={`flex items-start gap-3 px-4 py-2.5 ${disabled ? 'cursor-default' : 'hover:bg-hover'}`}
      >
        <input
          id={`listing-item-${articleId}`}
          type="checkbox"
          aria-labelledby={`listing-item-title-${articleId}`}
          aria-describedby={`listing-item-meta-${articleId}`}
          tabIndex={isStop ? 0 : -1}
          checked={selected}
          disabled={disabled}
          onChange={(event) => onCheck(articleId, event.target.checked)}
          onFocus={() => onReach(articleId)}
          className="mt-[26px] size-4 shrink-0 accent-accent"
        />
        <Cover covers={covers} articleId={articleId} known faded={active} />
        <div className="flex min-w-0 flex-1 flex-col gap-1.5 pt-0.5">
          <p
            id={`listing-item-title-${articleId}`}
            dir="auto"
            lang={language.kind === 'mapped' ? language.code : undefined}
            title={title}
            className={`site-text line-clamp-2 text-row-title ${active ? 'text-secondary' : ''}`}
          >
            {title}
          </p>
          <div
            id={`listing-item-meta-${articleId}`}
            className="flex flex-wrap items-center gap-1.5 text-meta"
          >
            <LanguagePill language={language} />
            <span className="text-muted">#{articleId}</span>
            {active ? (
              <span
                title={text['listing.badge.inQueueTooltip']}
                className={`${badge} bg-queued text-queued-text`}
              >
                {text['listing.badge.inQueue']}
              </span>
            ) : (
              completed && (
                <span
                  title={text['listing.badge.completedTooltip']}
                  className={`${badge} bg-done text-done-text`}
                >
                  {text['listing.badge.completed']}
                </span>
              )
            )}
            {redownload && (
              <span className={`${badge} bg-warn text-warn-text`}>{text['row.replaceBadge']}</span>
            )}
          </div>
        </div>
      </label>
    </li>
  )
}
