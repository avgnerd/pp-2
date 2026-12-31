import {
  type KeyboardEvent,
  type ReactNode,
  type RefObject,
  memo,
  useCallback,
  useEffect,
  useEffectEvent,
  useLayoutEffect,
  useRef,
  useState,
} from 'react'
import { flushSync } from 'react-dom'
import type { BackendAdapter, DownloadJob } from './backend'
import { chipButton, chipOnButton, primaryButton, rowButton, secondaryButton } from './buttons'
import { ClearanceIcon, explainCheck, OpenWindowButton } from './ClearanceBadge'
import { Cover } from './Cover'
import type { Covers } from './covers'
import { Dialog } from './Dialog'
import { DismissButton, FailureCallout, ProblemPath, TechnicalDetail } from './ErrorDetails'
import { explain, type Failure } from './failure'
import { useFocusLoss } from './focus'
import { describeNotice } from './HoldBanner'
import type { Notice } from './job'
import { isComposing } from './keyboard'
import { LanguagePill } from './LanguagePill'
import { ListingRangeForm } from './ListingRangeForm'
import { earliestResume, remainingText, useShownWait } from './rateLimit'
import { listingAddErrorText, text } from './text'
import type { Clearance } from './useClearance'
import type { Downloader } from './useDownloader'
import type { ListingTurn } from './useIntake'
import { type PageRange, useListingPages } from './useListingPages'
import { type Lookup, useLanguageLookups } from './useLanguageLookups'
import { type Item, useListingSelection } from './useListingSelection'

interface Props {
  backend: BackendAdapter
  covers: Covers
  turn: ListingTurn
  downloader: Pick<Downloader, 'jobs' | 'hold' | 'rateLimit' | 'tell' | 'applySnapshot'>
  clearance: Clearance
  /** 목록이나 작품의 언어를 읽고 있는지가 바뀌었다. */
  onReading(reading: boolean): void
}

/** **Listing** 하나를 읽어, 추가할 작품을 고르게 한다. */
export function ListingDialog(props: Props) {
  const { turn, downloader } = props
  /** 추가를 누른 때의 작업들. 답이 올 때까지 이것으로 그려, 고른 모습을 그대로 둔다. */
  const [jobsAtAdd, setJobsAtAdd] = useState<DownloadJob[] | null>(null)
  const adding = jobsAtAdd !== null
  /** 쪽 범위 입력이 열려 있으면 그것만 닫는다. */
  const closeRange = useRef<(() => void) | null>(null)
  const close = () => {
    if (!adding) turn.skip()
  }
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
      onClose={close}
      onEscape={() => {
        if (closeRange.current) closeRange.current()
        else close()
      }}
    >
      {/* 다음 목록으로 넘어가면 선택과 스크롤과 오류가 모두 처음으로 돌아간다. */}
      <Contents
        key={turn.current}
        {...props}
        jobs={jobsAtAdd ?? downloader.jobs}
        adding={adding}
        onAdding={(adding) => setJobsAtAdd(adding ? downloader.jobs : null)}
        closeRange={closeRange}
      />
    </Dialog>
  )
}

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
  closeRange,
}: Props & {
  jobs: DownloadJob[]
  adding: boolean
  onAdding(adding: boolean): void
  closeRange: RefObject<(() => void) | null>
}) {
  const { hold, rateLimit, tell } = downloader
  const body = useRef<HTMLDivElement>(null)
  const place = useRef<Place | null>(null)
  const collection = useListingPages(backend, turn.url, (listing, show) => {
    const update = () => {
      downloader.applySnapshot(listing.snapshot)
      show()
    }
    const isInserted = collection.shown.some((page) => page > (listing.page ?? 0))
    if (isInserted) {
      const moving = listing.candidates.map(({ articleId }) => articleId)
      place.current = keepPlace(body.current!, visible, moving, place.current, update)
    } else update()
  })
  const { phase, reading, news, hasUnread } = collection
  const languages = useLanguageLookups(backend, {
    onAnswered(articleId, lookup, show) {
      // 그 작품이 숨거나, 새 언어의 버튼 때문에 도구 줄이 높아질 수 있다.
      keepPlace(body.current!, visible, [articleId], null, () => {
        if (lookup.kind === 'found') selection.keepIfChosen(articleId, lookup.language)
        show()
      })
    },
    onFinished: (found, missed) => tell(text['sr.listingResolveCompleted'](found, missed)),
  })
  const { resolving } = languages

  const reportReading = useEffectEvent(onReading)
  const busy = reading || resolving
  useLayoutEffect(() => {
    reportReading(busy)
    return () => reportReading(false)
  }, [busy])
  const pageWait = reading
    ? earliestResume(
        rateLimit?.listings.filter(({ requestId }) => requestId === collection.request) ?? [],
      )
    : null
  const languageWait = resolving
    ? earliestResume(
        rateLimit?.resolves.filter(({ requestId }) => languages.requests.has(requestId)) ?? [],
      )
    : null
  // 보류에 가려진 동안에는 보이지 않는 것이므로, 풀리면 보여 줄지 다시 따진다. 한쪽을 멈춰도
  // 이미 보이던 이유가 사라지지 않도록 둘을 함께 따진다.
  const showsWait = useShownWait(hold ? null : (pageWait ?? languageWait)) !== null
  const noticeOf = (isBusy: boolean, resumeAt: number | null): Notice | null => {
    if (!isBusy) return null
    return hold ?? (showsWait && resumeAt !== null ? { kind: 'rateLimit', resumeAt } : null)
  }
  const notice = noticeOf(reading, pageWait)
  const languageNotice = noticeOf(resolving, languageWait)
  useNoticeNews({ reading, resolving, notice, languageNotice, tell })

  const selection = useListingSelection(collection.pages, jobs, languages.lookups)
  const { items, visible, selected, filtering } = selection
  const redownloads = selected.filter(({ redownload }) => redownload).length
  const choosing = items.length > 0

  const pages = pagesText(collection.shown)
  const report = useEffectEvent(() => {
    if (!news) return
    const { kind } = news
    if (!choosing) tell(text['sr.listingEmpty'])
    else if (kind === 'loaded') tell(text['sr.listingLoaded'](items.length, selected.length))
    else if (kind === 'collecting') {
      tell(text['sr.listingCollectingStarted'](items.length, selected.length))
    } else tell(text[newsOfPages[kind]](pages, items.length, selected.length))
  })
  useEffect(() => report(), [news])

  /** 사용자가 언어로 거르는 방법을 바꿀 때마다 새 객체다. */
  const [filterNews, setFilterNews] = useState<{ kind: 'filter' | 'selection' } | null>(null)
  const reportFilter = useEffectEvent(() => {
    if (!filterNews) return
    const hidden = items.length - visible.length
    if (filterNews.kind === 'selection') {
      tell(text['sr.listingFilteredSelectionChanged'](visible.length, selected.length))
    } else if (!filtering) tell(text['sr.listingFilterCleared'](items.length, selected.length))
    else tell(text['sr.listingFilterApplied'](visible.length, selected.length, hidden))
  })
  useEffect(() => reportFilter(), [filterNews])

  function stopReading() {
    collection.stop()
    tell(text['sr.listingStopped'](pages, items.length, selected.length))
  }

  /** `isReading`이 거짓이면 모두 읽은 쪽이라 바로 끝난 것이고, 그 결과를 대신 알린다. */
  function tellStarted(isReading: boolean) {
    if (isReading) tell(text['sr.listingMoreStarted'])
  }

  /** 사용자가 언어 확인을 막 시작하거나 취소했다. */
  const askedLanguages = useRef(false)

  function resolveLanguages(articleIds: number[]) {
    setAddFailure(null)
    languages.start(articleIds)
    askedLanguages.current = true
    tell(text['sr.listingResolveStarted'](articleIds.length))
  }

  function cancelLanguages() {
    const { found, left } = languages.cancel()
    askedLanguages.current = true
    tell(text['sr.listingResolveCancelled'](found, left))
  }

  const [rangeOpen, setRangeOpen] = useState(false)

  function hideRange() {
    setRangeOpen(false)
    barFocus.current = 'range'
  }

  function readRange(range: PageRange) {
    hideRange()
    tellStarted(collection.collectRange(range))
  }
  useLayoutEffect(() => {
    closeRange.current = rangeOpen ? () => !adding && hideRange() : null
  })

  const [addFailure, setAddFailure] = useState<Failure | null>(null)
  const addFailureCount = useRef(0)

  async function add() {
    if (reading) collection.stop()
    if (resolving) languages.cancel()
    onAdding(true)
    setAddFailure(null)
    try {
      await turn.add(
        selected.map(({ articleId, redownload }) => ({ articleId, redownload })),
        visible.filter(({ chosen, active }) => chosen && active).length,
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

  function selectNew() {
    setAddFailure(null)
    const news = filtering ? 'sr.listingFilteredSelectionChanged' : 'sr.listingSelectionChanged'
    tell(text[news](visible.length, selection.selectNew()))
  }

  function deselectAll() {
    setAddFailure(null)
    selection.deselectAll()
    if (filtering) {
      tell(
        text[
          hasUnread ? 'sr.listingFilteredDeselectedAllMore' : 'sr.listingFilteredDeselectedAll'
        ],
      )
    } else {
      tell(
        hasUnread
          ? text['sr.listingDeselectedAllMore'](items.length)
          : text['sr.listingSelectionChanged'](items.length, 0),
      )
    }
  }

  function toggleLanguage(key: string) {
    setAddFailure(null)
    selection.toggleLanguage(key)
    setFilterNews({ kind: 'filter' })
  }

  function clearFilter() {
    if (!filtering) return
    setAddFailure(null)
    selection.clearFilter()
    setFilterNews({ kind: 'filter' })
  }

  function includeUnknown(included: boolean) {
    setAddFailure(null)
    selection.includeUnknown(included)
    setFilterNews({ kind: 'selection' })
  }

  const bars = useRef<HTMLDivElement>(null)
  const barsHeight = useRef(0)
  /** 고정이 풀린 동안의 스크롤 위치. 도구 줄이 바뀐 뒤에 재면 브라우저가 이미 옮겼을 수 있다. */
  const flowingTop = useRef(0)
  /**
   * 목록에 남는 높이가 모자라면 도구 줄의 고정을 풀어 목록과 함께 스크롤한다. 고정을 풀거나
   * 다시 고정해도, `keepsRows`이면 고정한 채 도구 줄의 높이가 바뀌어도, 보던 작품을 화면의
   * 같은 자리에 둔다. 고정이 풀려 있는 동안에는 브라우저가 스스로 그렇게 한다.
   */
  function fitBars(keepsRows: boolean) {
    const list = body.current!
    const outer = list.parentElement!
    const wasFlowing = outer.hasAttribute('data-flowing')
    const scrollTop = wasFlowing ? flowingTop.current : list.scrollTop
    const room = outer.clientHeight - bars.current!.offsetHeight
    // 작품이 적으면 다 보일 만큼만 있으면 된다. 높이는 1px까지 반올림되어 있다.
    const needed = Math.min(leastListHeight, list.firstElementChild!.scrollHeight)
    const isFlowing = room + 1 < needed
    outer.toggleAttribute('data-flowing', isFlowing)
    // 고정을 풀면 스크롤바만큼 좁아져 높이가 또 바뀔 수 있다.
    const height = bars.current!.offsetHeight
    const growth = height - barsHeight.current
    barsHeight.current = height
    if (isFlowing !== wasFlowing || (keepsRows && !isFlowing)) {
      const scroller = isFlowing ? outer : list
      // 브라우저처럼, 맨 위에 있으면 그대로 둔다.
      scroller.scrollTop = scrollTop > 0 ? scrollTop + growth : 0
    }
    flowingTop.current = outer.scrollTop
  }

  // 언어를 확인하는 동안 기다리는 이유가 도구 줄에 나타나거나 사라져도 보던 작품을 지킨다.
  // 아래에서 초점을 옮기며 스크롤하기 전에 맞춘다.
  const waitBefore = useRef({ resolving, waiting: '' })
  useLayoutEffect(() => {
    const waiting = [notice?.kind, languageNotice?.kind, clearance.status.state].join()
    const last = waitBefore.current
    waitBefore.current = { resolving, waiting }
    fitBars(resolving && last.resolving && waiting !== last.waiting)
  })
  // 창의 크기나 남은 시간의 글은 이 컴포넌트를 다시 그리지 않고도 바뀐다.
  const refit = useEffectEvent(() => fitBars(false))
  useLayoutEffect(() => {
    const observer = new ResizeObserver(() => refit())
    observer.observe(bars.current!)
    // 스크롤바가 생기고 없어져도 폭이 그대로인 바깥 요소를 본다.
    observer.observe(bars.current!.parentElement!.parentElement!)
    return () => observer.disconnect()
  }, [])

  const action = useRef<HTMLButtonElement>(null)
  const closeButton = useRef<HTMLButtonElement>(null)
  const addButton = useRef<HTMLButtonElement>(null)
  const everyLanguage = useRef<HTMLButtonElement>(null)
  const { stop } = selection
  const focusItems = (options?: FocusOptions) =>
    (stop ? checkboxOf(stop.articleId) : closeButton.current)?.focus(options)

  /** 작품이 하나라도 있으면 그 뒤의 일은 도구 줄에서만 알린다. */
  const view = choosing
    ? 'ready'
    : reading
      ? (notice?.kind ?? 'loading')
      : phase === 'failed'
        ? 'failed'
        : 'empty'
  const focusFirst = useEffectEvent((options?: FocusOptions) => {
    if (view === 'ready') focusItems(options)
    else if (view === 'empty') closeButton.current!.focus()
    else if (view === 'failed' || view === 'clearanceRequired') action.current!.focus()
    // 바깥의 `Dialog`는 아직 `ref`를 받지 못했을 수 있다.
    else body.current!.closest<HTMLElement>('[role="dialog"]')!.focus()
  })
  useLayoutEffect(() => focusFirst(), [view])

  /** 바로 앞에 그린 때의 상태. 초점이 사용자의 조작 때문에 옮겨 가는지 가린다. */
  const before = useRef({ reading, pages: collection.pages })

  const barAction = useRef<HTMLButtonElement>(null)
  const rangeButton = useRef<HTMLButtonElement>(null)
  /** 도구 줄이 바뀌면 초점을 받을 버튼. `range`가 없으면 `action`이 받는다. */
  const barFocus = useRef<'action' | 'range' | null>(null)
  // 도구 줄이 초점을 가진 채 바뀌었으면 새 도구 줄의 버튼이 이어받는다.
  useLayoutEffect(() => {
    if (!barFocus.current) return
    const range = barFocus.current === 'range' ? rangeButton.current : null
    barFocus.current = null
    if (range) return range.focus()
    // 읽는 동안 사용자가 도구 줄을 바꾸는 방법은 멈추기뿐이다. 나머지는 쪽이 오거나, 읽지
    // 못했거나, 보류가 바뀐 것이다.
    const isUnasked = before.current.reading && phase !== 'stopped'
    // 그때나 앞쪽이 끼어들어도 자리를 지켜 왔으면, 초점을 옮기느라 스크롤하지 않는다.
    const options = { preventScroll: isUnasked || place.current !== null }
    if (barAction.current) barAction.current.focus(options)
    else focusFirst(options)
  })

  const languageAction = useRef<HTMLButtonElement>(null)
  /** 초점을 가진 채 사라진 것. 언어 줄에 있던 것이거나, 다른 언어로 밝혀진 작품이다. */
  const lostFocus = useRef<'language' | 'item' | null>(null)
  useLayoutEffect(() => {
    const lost = lostFocus.current
    // 확인한 결과 때문에 옮기는 것이면 보던 위치를 그대로 둔다.
    const options = { preventScroll: !askedLanguages.current }
    lostFocus.current = null
    askedLanguages.current = false
    if (!lost) return
    const next =
      lost === 'language' ? languageAction.current : stop && checkboxOf(stop.articleId)
    const target = next ?? everyLanguage.current
    if (target) target.focus(options)
    else focusItems(options)
  })

  // 초점을 가진 채 쓸 수 없게 된 작품이나 버튼은 초점을 잃는다.
  useLayoutEffect(() => {
    if (!adding && document.activeElement?.matches('#listing-dialog-contents :disabled')) {
      // 쪽이 오면서 그 작품이 대기열에 있다는 것을 알았으면, 보던 위치를 그대로 둔다.
      focusItems({ preventScroll: before.current.pages !== collection.pages })
    }
  })

  useLayoutEffect(() => {
    before.current = { reading, pages: collection.pages }
  })

  // 스크롤바 자리를 정해 두지 않으면, 고른 수가 바뀔 때마다 모든 행을 다시 배치한다.
  const gutter = choosing ? '[scrollbar-gutter:stable]' : ''

  return (
    <div id="listing-dialog-contents" className="flex min-h-0 flex-col">
      <div
        onScroll={({ currentTarget }) => {
          flowingTop.current = currentTarget.scrollTop
        }}
        className={`listing-scroll flex min-h-0 flex-1 flex-col ${gutter}`}
      >
        <div ref={bars} className="shrink-0">
          {choosing && (
            <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-divider bg-subtle px-4 py-2">
              <SelectionSummary
                shown={visible.length}
                selected={selected.length}
                redownloads={redownloads}
                hidden={filtering ? items.length - visible.length : null}
              />
              <div className="flex gap-2">
                <button
                  type="button"
                  title={text[filtering ? 'listing.selectNewFilteredTooltip' : 'listing.selectNewTooltip']}
                  disabled={adding || !selection.canSelectNew}
                  onClick={selectNew}
                  className={rowButton}
                >
                  {text['listing.selectNew']}
                </button>
                <button
                  type="button"
                  title={
                    text[filtering ? 'listing.deselectAllFilteredTooltip' : 'listing.deselectAllTooltip']
                  }
                  disabled={adding || !selection.canDeselect}
                  onClick={deselectAll}
                  className={rowButton}
                >
                  {text['listing.deselectAll']}
                </button>
              </div>
            </div>
          )}
          {(choosing ? phase !== 'single' || hasUnread : view === 'empty' && hasUnread) && (
            <CollectionBar
              key={notice?.kind ?? phase}
              collection={collection}
              pages={pages}
              notice={notice}
              clearance={clearance}
              action={barAction}
              rangeButton={rangeButton}
              rangeOpen={rangeOpen}
              disabled={adding}
              onStop={stopReading}
              onReadOn={() => tellStarted(collection.readOn())}
              onReadAll={() => tellStarted(collection.collectAll())}
              onOpenRange={() => setRangeOpen(true)}
              onReadRange={readRange}
              onCloseRange={hideRange}
              onFocusLost={() => {
                barFocus.current ??= 'action'
              }}
            />
          )}
          {choosing && (
            <LanguageBar
              selection={selection}
              all={everyLanguage}
              disabled={adding}
              onToggle={toggleLanguage}
              onClear={clearFilter}
              onIncludeUnknown={includeUnknown}
              resolving={resolving}
              waiting={languageNotice !== null}
              notice={notice ? null : languageNotice}
              clearance={clearance}
              action={languageAction}
              onResolve={resolveLanguages}
              onCancel={cancelLanguages}
              onFocusLost={() => {
                lostFocus.current = 'language'
              }}
            />
          )}
        </div>
        <div ref={body} className={`listing-body min-h-0 flex-1 overflow-y-auto ${gutter}`}>
          {choosing ? (
            <ItemList
              items={visible}
              stop={stop}
              covers={covers}
              disabled={adding}
              onCheck={check}
              onReach={selection.reach}
              onFocusLost={() => {
                lostFocus.current = 'item'
              }}
            />
          ) : collection.failure ? (
            <div className="space-y-3 p-4">
              <FailureCallout id="listing-load-error" failure={collection.failure.failure} alertId={0} />
              {collection.failure.layoutChanged && (
                <p className="text-meta text-secondary">{text['listing.error.layoutHint']}</p>
              )}
              <div className="flex justify-center">
                <button
                  ref={action}
                  type="button"
                  onClick={collection.readOn}
                  className={secondaryButton}
                >
                  {text['listing.retry']}
                </button>
              </div>
            </div>
          ) : !reading ? (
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
                title={
                  busy && selected.length > 0
                    ? text[
                        !resolving
                          ? 'listing.addWhileCollectingTooltip'
                          : reading
                            ? 'listing.addWhileBusyTooltip'
                            : 'listing.addWhileResolvingTooltip'
                      ]
                    : undefined
                }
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

const newsOfPages = {
  single: 'sr.listingSinglePageLoaded',
  batchPaused: 'sr.listingBatchPaused',
  completed: 'sr.listingCompleted',
  rangeCompleted: 'sr.listingRangeCompleted',
} as const

/** 작은 것부터 늘어놓은 쪽들. 이어진 것끼리 묶어 `1~2, 5`처럼 쓴다. */
function pagesText(pages: number[]): string {
  const runs: { from: number; to: number }[] = []
  for (const page of pages) {
    const run = runs.at(-1)
    if (run?.to === page - 1) run.to = page
    else runs.push({ from: page, to: page })
  }
  return runs.map(({ from, to }) => (from === to ? `${from}` : `${from}~${to}`)).join(', ')
}

/** 도구 줄을 고정해 두는 가장 낮은 목록 높이. 두 줄 제목의 작품이 하나 반 넘게 보인다. */
const leastListHeight = 160

/** 화면의 같은 자리에 둔 작품과 그 자리. */
interface Place {
  articleId: number
  top: number
}

/**
 * `update`가 앞에 작품을 끼워 넣거나 숨겨도, 맨 위에 보이던 작품을 화면의 같은 자리에 둔다.
 * `movingIds`의 작품은 앞쪽으로 옮겨 가거나 숨으므로 되도록 기준으로 삼지 않는다.
 *
 * `last`는 지난번에 돌려준 것이다. 그 뒤로 스크롤하지 않았으면 계속 그 작품을 기준으로 한다.
 * 그 위로 막 끼어든 작품이 보일 수 있는데, 그것은 사용자가 보고 있던 작품이 아니다.
 */
function keepPlace(
  body: HTMLElement,
  items: Item[],
  movingIds: number[],
  last: Place | null,
  update: () => void,
): Place | null {
  // 도구 줄의 고정이 풀리면 `body` 대신 도구 줄까지 담은 바깥 요소가 스크롤된다.
  const scrollers = [body, body.parentElement!]
  const edges = scrollers.map((element) => element.getBoundingClientRect())
  const top = Math.max(...edges.map((edge) => edge.top))
  const bottom = Math.min(...edges.map((edge) => edge.bottom))
  const visible = items
    .map(({ articleId }) => {
      const row = checkboxOf(articleId)!.closest('li')!
      return { articleId, row, edge: row.getBoundingClientRect() }
    })
    .filter(({ edge }) => edge.bottom > top && edge.top < bottom)
  const kept = visible.findIndex(
    ({ articleId, edge }) => articleId === last?.articleId && Math.abs(edge.top - last.top) < 1,
  )
  const watched = visible.slice(Math.max(0, kept))
  const moving = new Set(movingIds)
  const anchor = watched.find(({ articleId }) => !moving.has(articleId)) ?? watched[0]
  // 잰 뒤에 스크롤되기 전에 바로 그려야 한다.
  flushSync(update)
  // 보이던 작품이 하나뿐이었고 그것이 숨었으면, 다음 작품이 그 자리로 온다.
  if (!anchor?.row.isConnected) return null
  const topNow = () => anchor.row.getBoundingClientRect().top
  const moved = topNow() - anchor.edge.top
  // 스크롤되지 않는 쪽에는 아무 일도 없다.
  for (const element of scrollers) element.scrollTop += moved
  return { articleId: anchor.articleId, top: topNow() }
}

/**
 * 어디까지 모았는지와, 멈추거나 이어서 모으는 버튼. 읽지 못했거나 기다리는 이유도 작품을
 * 가리지 않도록 여기에 나온다. 버튼이 달라지면 `key`를 바꿔 새로 그려야, 더블 클릭의 두
 * 번째 클릭이 다음 버튼을 누르지 않는다.
 */
function CollectionBar({
  collection: {
    phase,
    failure,
    next,
    batch,
    range,
    shown,
    last,
    submittedPage,
    hasUnread,
    upcoming,
  },
  pages,
  notice,
  clearance,
  action,
  rangeButton,
  rangeOpen,
  disabled,
  onStop,
  onReadOn,
  onReadAll,
  onOpenRange,
  onReadRange,
  onCloseRange,
  onFocusLost,
}: {
  collection: ReturnType<typeof useListingPages>
  pages: string
  notice: Notice | null
  clearance: Clearance
  /** 멈추거나 이어서 모으는 버튼. 없으면 첫 쪽부터 모으는 버튼이다. */
  action: RefObject<HTMLButtonElement | null>
  rangeButton: RefObject<HTMLButtonElement | null>
  /** 쪽 범위 입력이 이 자리에 열려 있다. */
  rangeOpen: boolean
  disabled: boolean
  onStop(): void
  onReadOn(): void
  onReadAll(): void
  onOpenRange(): void
  onReadRange(range: PageRange): void
  onCloseRange(): void
  /** 초점을 안에 둔 채 사라진다. */
  onFocusLost(): void
}) {
  const bar = useRef<HTMLDivElement>(null)
  useFocusLoss(bar, onFocusLost)
  const described = notice && describeNotice(notice, clearance.status.state, 'listing.hold')
  const isPaused = phase === 'stopped' || phase === 'batchPaused'
  const canReadOn = phase === 'reading' || phase === 'failed' || isPaused
  const canChoosePages =
    phase === 'single' ||
    phase === 'rangeComplete' ||
    (phase === 'complete' && hasUnread) ||
    (isPaused && range !== null)

  function progress(): string {
    // 작품이 하나도 없으면 `last` 다음이 빈 쪽이다.
    if (shown.length === 0) return text['listing.pages.singlePageEmpty'](last + 1)
    switch (phase) {
      case 'reading':
        return range
          ? text['listing.pages.collectingRange'](pages, range.from, range.to, next!)
          : text['listing.pages.collecting'](pages, next!)
      case 'stopped':
      case 'batchPaused':
        return range
          ? text[`listing.pages.${phase}Range`](pages, range.from, range.to)
          : text[`listing.pages.${phase}`](pages)
      case 'single':
        return text['listing.pages.singlePage'](pages)
      case 'rangeComplete':
        return text['listing.pages.rangeComplete'](pages)
      default:
        return text['listing.pages.complete'](pages)
    }
  }

  if (rangeOpen) {
    return (
      <div
        ref={bar}
        className="listing-collection-bar shrink-0 border-b border-divider bg-subtle px-4 py-1.5 text-meta"
      >
        <ListingRangeForm
          initialStart={submittedPage!}
          disabled={disabled}
          onSubmit={onReadRange}
          onCancel={onCloseRange}
        />
      </div>
    )
  }

  return (
    <div
      ref={bar}
      id={failure ? 'listing-page-error' : described ? 'listing-page-hold' : undefined}
      className={`flex shrink-0 flex-wrap justify-between gap-x-3 gap-y-2 border-b px-4 text-meta ${
        failure
          ? 'listing-page-error items-start border-l-3 border-b-divider border-l-failed-border bg-failed py-2 pl-[13px]'
          : described
            ? `listing-page-hold items-center py-2 ${described.tone.banner}`
            : 'listing-collection-bar items-center border-divider bg-subtle py-1.5'
      }`}
    >
      {/* 버튼이 둘 이상이면 문구가 짧을 때 줄이 바뀌지 않도록 문구의 폭만 차지한다. */}
      <div className={`min-w-0 text-secondary ${canChoosePages ? 'flex-auto' : 'flex-[1_1_260px]'}`}>
        {failure ? (
          <div className="space-y-0.5">
            <p role="alert" className="font-medium text-failed-text">
              {text['listing.pages.errorSummary'](next!, failure.failure.message)}
            </p>
            {failure.layoutChanged && <p>{text['listing.error.layoutHint']}</p>}
            {failure.failure.path && <ProblemPath path={failure.failure.path} />}
            {failure.failure.technicalDetail && (
              <TechnicalDetail>{failure.failure.technicalDetail}</TechnicalDetail>
            )}
          </div>
        ) : described ? (
          <BarHold
            described={described}
            progress={text['listing.pages.holdProgress'](pages, next!)}
            clearance={clearance}
          />
        ) : (
          <p className="flex items-center gap-2 tabular-nums">
            {phase === 'reading' && <span aria-hidden="true" className="spinner shrink-0" />}
            {progress()}
          </p>
        )}
      </div>
      {(canReadOn || canChoosePages) && (
        <div className="ml-auto flex shrink-0 flex-wrap items-center gap-2">
          {notice?.kind === 'clearanceRequired' && (
            <OpenWindowButton clearance={clearance} from="banner" rejected={notice.rejected} />
          )}
          {canReadOn && (
            <button
              ref={action}
              type="button"
              disabled={disabled}
              title={
                phase === 'reading'
                  ? text['listing.pages.stopTooltip']
                  : failure
                    ? undefined
                    : text['listing.pages.loadMoreTooltip'](upcoming)
              }
              onClick={phase === 'reading' ? onStop : onReadOn}
              className={rowButton}
            >
              {phase === 'reading'
                ? text['listing.pages.stop']
                : failure
                  ? text['listing.pages.retryFrom'](next!)
                  : text['listing.pages.loadMore'](upcoming)}
            </button>
          )}
          {canChoosePages && (
            <>
              <button
                ref={canReadOn ? undefined : action}
                type="button"
                disabled={disabled}
                title={text['listing.pages.loadAllTooltip'](batch)}
                onClick={onReadAll}
                className={rowButton}
              >
                {text['listing.pages.loadAll']}
              </button>
              <button
                ref={rangeButton}
                type="button"
                aria-expanded={false}
                disabled={disabled}
                onClick={onOpenRange}
                className={rowButton}
              >
                {text['listing.pages.rangeToggle']}
              </button>
            </>
          )}
        </div>
      )}
    </div>
  )
}

/** 도구 줄에 나오는, 기다리는 이유와 그때까지 한 일. */
function BarHold({
  described: { look, title, body, icon, tone },
  progress,
  clearance,
}: {
  described: ReturnType<typeof describeNotice>
  progress: string
  clearance: Clearance
}) {
  return (
    <>
      <div className="flex items-start gap-2">
        <span className={`mt-0.5 shrink-0 ${tone.title}`}>
          <ClearanceIcon name={icon} />
        </span>
        <div className="min-w-0 flex-1">
          <h3 className={`inline font-semibold ${tone.title}`}>{title}</h3>
          <span> · {progress}</span>
          <p>{body}</p>
        </div>
      </div>
      {look === 'clearanceFailed' && <CheckFailure clearance={clearance} spacing="mt-2" />}
      <OpenFailure clearance={clearance} spacing="mt-2" />
    </>
  )
}

/**
 * 읽는 동안 기다리는 이유가 생기고 바뀌고 없어지는 것을 알린다. 남은 시간은 처음에만 읽는다.
 * 목록과 언어가 함께 기다리면 목록의 것으로 한 번만 알리고, 이미 알린 이유는 그 뒤에 한쪽을
 * 시작하거나 멈춰도 다시 알리지 않는다.
 */
function useNoticeNews({
  reading,
  resolving,
  notice,
  languageNotice,
  tell,
}: {
  reading: boolean
  resolving: boolean
  /** 목록이 기다리는 이유. */
  notice: Notice | null
  /** 언어 확인이 기다리는 이유. */
  languageNotice: Notice | null
  tell(message: string): void
}) {
  const shown = notice ?? languageNotice
  const reason = shown && reasonOf(shown)
  /** 바로 앞에 그린 때에 기다리던 것. 함께 기다렸으면 목록이다. */
  const waited = useRef<'pages' | 'languages' | null>(null)
  const report = useEffectEvent(() => {
    const words = newsOf[notice ? 'pages' : 'languages']
    if (shown?.kind === 'rateLimit') {
      const remaining = remainingText(shown.resumeAt, Date.now())
      if (remaining) tell(text[words.rateLimit](remaining))
    } else if (reason && reason !== 'rateLimit') tell(text[words[reason]])
    // 읽기까지 끝났으면 그 결과가 대신 알린다.
    else if (waited.current === 'pages' && reading) tell(text['sr.listingHoldCleared'])
    else if (waited.current === 'languages' && resolving) {
      tell(text['sr.listingResolveHoldCleared'])
    }
  })
  useEffect(() => report(), [reason])
  useEffect(() => {
    waited.current = notice ? 'pages' : languageNotice ? 'languages' : null
  })
}

function reasonOf(notice: Notice) {
  if (notice.kind === 'clearanceRequired' && notice.rejected) return 'clearanceRejected'
  return notice.kind
}

const newsOf = {
  pages: {
    clearanceRequired: 'sr.listingHoldClearance',
    clearanceRejected: 'sr.listingHoldClearanceRejected',
    networkBlocked: 'sr.listingHoldNetwork',
    rateLimit: 'sr.listingHoldRateLimit',
  },
  languages: {
    clearanceRequired: 'sr.listingResolveHoldClearance',
    clearanceRejected: 'sr.listingHoldClearanceRejected',
    networkBlocked: 'sr.listingResolveHoldNetwork',
    rateLimit: 'sr.listingResolveHoldRateLimit',
  },
} as const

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
  const { look, title, body, icon, tone } = describeNotice(
    notice,
    clearance.status.state,
    'listing.hold',
  )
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
        {look === 'clearanceFailed' && <CheckFailure clearance={clearance} spacing="mt-3" />}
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
        <OpenFailure clearance={clearance} spacing="mt-3" />
      </div>
    </div>
  )
}

/** 인증을 확인하지 못한 이유. 공유 알림 영역이 이미 읽었으므로 `alert`가 아니다. */
function CheckFailure({ clearance, spacing }: { clearance: Clearance; spacing: string }) {
  return (
    <div className={spacing}>
      <FailureCallout failure={explainCheck(clearance.status.error)} />
    </div>
  )
}

/** 인증 창을 열지 못했으면 그 이유. */
function OpenFailure({
  clearance: { refusal },
  spacing,
}: {
  clearance: Clearance
  spacing: string
}) {
  return (
    refusal?.from === 'banner' && (
      <div className={spacing}>
        <FailureCallout
          id="listing-clearance-open-error"
          failure={refusal.failure}
          alertId={refusal.id}
        />
      </div>
    )
  )
}

/**
 * 언어로 거르는 버튼들. 언어를 모르는 작품이 있거나 언어를 확인해 보았으면, 상태마다의
 * 건수와 언어를 확인하는 버튼을 아래에 더한다. 언어 확인만 기다리면 그 사이에 이유가 나오고,
 * 확인을 취소하는 버튼도 그리로 옮겨 간다.
 */
function LanguageBar({
  selection: { items, languages, filter, filtering, includesUnknown },
  all,
  disabled,
  onToggle,
  onClear,
  onIncludeUnknown,
  resolving,
  waiting,
  notice,
  clearance,
  action,
  onResolve,
  onCancel,
  onFocusLost,
}: {
  selection: ReturnType<typeof useListingSelection>
  /** 필터를 푸는 버튼. */
  all: RefObject<HTMLButtonElement | null>
  disabled: boolean
  onToggle(key: string): void
  onClear(): void
  onIncludeUnknown(included: boolean): void
  /** 언어를 확인하고 있다. */
  resolving: boolean
  /** 언어 확인이 보류되었거나 요청 제한을 기다린다. */
  waiting: boolean
  /** 여기에서 보여 줄, 언어 확인이 기다리는 이유. 위의 줄에 이미 나왔으면 `null`이다. */
  notice: Notice | null
  clearance: Clearance
  /** 확인을 취소하는 버튼. 확인하고 있지 않으면 시작하는 첫 버튼이다. */
  action: RefObject<HTMLButtonElement | null>
  onResolve(articleIds: number[]): void
  onCancel(): void
  /** 언어 필터 아래에서 초점을 가진 것이 사라진다. */
  onFocusLost(): void
}) {
  const missing = items.filter(({ languageKey }) => languageKey === null)
  const known = items.length - missing.length
  const idsOf = (kind?: Lookup['kind']) =>
    missing.filter(({ lookup }) => lookup?.kind === kind).map(({ articleId }) => articleId)
  const unknown = idsOf()
  const failed = idsOf('failed')
  const unavailable = failed.length + idsOf('none').length
  const states = [
    waiting && !notice && text['listing.resolveHold.waiting'],
    known > 0 && text['listing.lang.stateKnown'](known),
    unknown.length > 0 && text['listing.lang.stateUnknown'](unknown.length),
    resolving && text['listing.lang.stateResolving'](idsOf('resolving').length),
    unavailable > 0 && text['listing.lang.stateUnavailable'](unavailable),
  ]
  const looked = items.some(({ lookup }) => lookup)
  const cancel = (
    <button
      ref={action}
      type="button"
      title={text['listing.lang.cancelResolveTooltip']}
      disabled={disabled}
      onClick={onCancel}
      className={rowButton}
    >
      {text['listing.lang.cancelResolve']}
    </button>
  )
  const chip = (isOn: boolean) => `listing-lang-chip ${isOn ? chipOnButton : chipButton}`
  return (
    <div className="listing-language-bar shrink-0 border-b border-divider bg-subtle text-meta text-secondary">
      {known > 0 && (
        <div className="flex items-start gap-2 px-4 py-1.5">
          <span className="shrink-0 leading-[26px] font-medium">{text['listing.lang.label']}</span>
          <div
            role="group"
            aria-label={text['listing.lang.groupAria']}
            className="flex min-w-0 flex-wrap items-center gap-1.5"
          >
            <button
              ref={all}
              type="button"
              aria-pressed={!filtering}
              disabled={disabled}
              onClick={onClear}
              className={chip(!filtering)}
            >
              {text['listing.lang.all']}
            </button>
            {languages.map(({ key, name, count }) => {
              const isOn = filter.has(key)
              return (
                <button
                  key={key}
                  type="button"
                  aria-pressed={isOn}
                  title={text['listing.lang.chipTooltip']}
                  disabled={disabled}
                  onClick={() => onToggle(key)}
                  className={chip(isOn)}
                >
                  <span className="flex gap-1">
                    <span title={name} className="max-w-[140px] truncate">
                      {name}
                    </span>{' '}
                    <span className={`tabular-nums ${isOn || disabled ? '' : 'text-muted'}`}>
                      {count}
                      <span className="sr-only">{text['listing.lang.countSr']}</span>
                    </span>
                  </span>
                </button>
              )
            })}
          </div>
        </div>
      )}
      {notice && (
        <LanguageHold
          key={notice.kind}
          notice={notice}
          clearance={clearance}
          cancel={cancel}
          below={known > 0}
          onFocusLost={onFocusLost}
        />
      )}
      {(missing.length > 0 || looked) && (
        <div
          className={`flex flex-wrap items-center justify-between gap-x-3 gap-y-1.5 px-4 py-1.5 ${known > 0 && !notice ? 'border-t border-divider' : ''}`}
        >
          <div className="flex min-w-0 flex-wrap items-center gap-x-3 gap-y-1.5">
            <p className="flex items-center gap-2 tabular-nums">
              {resolving && !waiting && (
                <span aria-hidden="true" className="spinner shrink-0" />
              )}
              {states.filter(Boolean).join(' · ')}
            </p>
            {filtering && missing.length > 0 && (
              <Leaving onFocusLost={onFocusLost} className="flex">
                <label
                  title={text['listing.lang.includeUnknownTooltip']}
                  className="flex items-center gap-1.5"
                >
                  <input
                    id="listing-include-unknown"
                    type="checkbox"
                    checked={includesUnknown}
                    disabled={disabled}
                    onChange={(event) => onIncludeUnknown(event.target.checked)}
                    className="size-4 shrink-0 accent-accent"
                  />
                  {text['listing.lang.includeUnknown']}
                </label>
              </Leaving>
            )}
          </div>
          {!notice && (
            <Leaving
              key={resolving ? 'cancel' : 'start'}
              onFocusLost={onFocusLost}
              className="ml-auto flex flex-wrap items-center gap-2"
            >
              {resolving ? (
                cancel
              ) : (
                <>
                  {unknown.length > 0 && (
                    <button
                      ref={action}
                      type="button"
                      title={text['listing.lang.resolveTooltip'](unknown.length)}
                      disabled={disabled}
                      onClick={() => onResolve(unknown)}
                      className={rowButton}
                    >
                      {text['listing.lang.resolve'](unknown.length)}
                    </button>
                  )}
                  {failed.length > 0 && (
                    <button
                      ref={unknown.length > 0 ? undefined : action}
                      type="button"
                      title={text['listing.lang.retryFailedTooltip'](failed.length)}
                      disabled={disabled}
                      onClick={() => onResolve(failed)}
                      className={rowButton}
                    >
                      {text['listing.lang.retryFailed'](failed.length)}
                    </button>
                  )}
                </>
              )}
            </Leaving>
          )}
        </div>
      )}
    </div>
  )
}

/** 안에 초점을 둔 채 사라지면 알린다. */
function Leaving({
  onFocusLost,
  className,
  children,
}: {
  onFocusLost(): void
  className: string
  children: ReactNode
}) {
  const element = useRef<HTMLDivElement>(null)
  useFocusLoss(element, onFocusLost)
  return (
    <div ref={element} className={className}>
      {children}
    </div>
  )
}

/** 언어 확인만 기다리는 이유. 모양은 쪽을 모으다 기다릴 때와 같다. */
function LanguageHold({
  notice,
  clearance,
  cancel,
  below,
  onFocusLost,
}: {
  notice: Notice
  clearance: Clearance
  /** 확인을 취소하는 버튼. */
  cancel: ReactNode
  /** 언어 버튼들의 아래에 있다. */
  below: boolean
  onFocusLost(): void
}) {
  const described = describeNotice(notice, clearance.status.state, 'listing.resolveHold')
  return (
    <Leaving
      onFocusLost={onFocusLost}
      className={`listing-resolve-hold flex flex-wrap items-center justify-between gap-x-3 gap-y-2 border-b px-4 py-2 ${below ? 'border-t' : ''} ${described.tone.banner}`}
    >
      <div className="min-w-0 flex-[1_1_260px]">
        <BarHold
          described={described}
          progress={text['listing.resolveHold.waiting']}
          clearance={clearance}
        />
      </div>
      <div className="ml-auto flex shrink-0 flex-wrap items-center gap-2">
        {notice.kind === 'clearanceRequired' && (
          <OpenWindowButton clearance={clearance} from="banner" rejected={notice.rejected} />
        )}
        {cancel}
      </div>
    </Leaving>
  )
}

function SelectionSummary({
  shown,
  selected,
  redownloads,
  hidden,
}: {
  shown: number
  selected: number
  redownloads: number
  /** 필터가 숨긴 작품 수. 거르지 않으면 `null`이다. */
  hidden: number | null
}) {
  let summary: ReactNode =
    hidden === null
      ? text['listing.selectionSummary'](shown, selected)
      : text['listing.selectionFiltered'](shown, selected, hidden)
  if (redownloads > 0) {
    const [before, highlighted, after] =
      hidden === null
        ? text['listing.selectionSummaryWithRedownload'](shown, selected, redownloads)
        : text['listing.selectionFilteredWithRedownload'](shown, selected, redownloads, hidden)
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
  onFocusLost,
}: {
  items: Item[]
  /** `Tab`으로 들어오면 초점을 받는 작품. */
  stop: Item | null
  covers: Covers
  disabled: boolean
  onCheck(articleId: number, checked: boolean): void
  /** 초점이 옮겨 왔다. */
  onReach(articleId: number): void
  /** 초점을 가진 작품이 사라진다. */
  onFocusLost(): void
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

  const latest = useRef({ onCheck, onReach, onFocusLost })
  useLayoutEffect(() => {
    latest.current = { onCheck, onReach, onFocusLost }
  })
  const check = useCallback((id: number, on: boolean) => latest.current.onCheck(id, on), [])
  const reach = useCallback((id: number) => latest.current.onReach(id), [])
  const loseFocus = useCallback(() => latest.current.onFocusLost(), [])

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
          {...item}
          isStop={item === stop}
          covers={covers}
          disabled={disabled || item.active}
          onCheck={check}
          onReach={reach}
          onFocusLost={loseFocus}
        />
      ))}
    </ul>
  )
}

/** 언어를 하나 알아낼 때마다 작품 수백 개를 다시 그리지 않도록, 바뀐 작품만 그린다. */
const ItemRow = memo(function ItemRow({
  articleId,
  title,
  language,
  languageKey,
  lookup,
  kept,
  active,
  completed,
  selected,
  redownload,
  isStop,
  covers,
  disabled,
  onCheck,
  onReach,
  onFocusLost,
}: Item & {
  isStop: boolean
  covers: Covers
  disabled: boolean
  onCheck(articleId: number, checked: boolean): void
  onReach(articleId: number): void
  onFocusLost(): void
}) {
  const row = useRef<HTMLLIElement>(null)
  useFocusLoss(row, onFocusLost)
  return (
    <li ref={row}>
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
            {languageKey === null ? (
              <MissingLanguage lookup={lookup} />
            ) : (
              <LanguagePill language={language} />
            )}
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
            {kept && (
              <span
                title={text['listing.badge.otherLanguageTooltip']}
                className={`${badge} bg-warn text-warn-text`}
              >
                {text['listing.badge.otherLanguage']}
              </span>
            )}
          </div>
        </div>
      </label>
    </li>
  )
})

const badge = 'pill rounded-sm px-1.5 text-badge whitespace-nowrap'

/** 작품의 언어를 왜 모르는지. */
function MissingLanguage({ lookup }: { lookup?: Lookup }) {
  switch (lookup?.kind) {
    case 'resolving':
      return (
        <span
          title={text['listing.badge.langResolvingTooltip']}
          aria-label={text['listing.badge.langResolvingAria']}
          className={`${badge} inline-flex items-center gap-1 border border-accent bg-active text-active-text`}
        >
          {/* 수백 개가 함께 돌면 화면이 느려지므로, 보이는 행의 것만 돌린다. */}
          <span aria-hidden="true" className="size-3 [content-visibility:auto]">
            <span className="spinner block" />
          </span>
          {text['listing.badge.langResolving']}
        </span>
      )
    case 'none':
      return (
        <span
          title={text['listing.badge.langNoneTooltip']}
          aria-label={text['listing.badge.langNoneAria']}
          className={`${badge} border border-divider bg-subtle text-muted`}
        >
          {text['listing.badge.langNone']}
        </span>
      )
    case 'failed':
      return (
        <span
          title={
            lookup.message
              ? text['listing.badge.langFailedReasonTooltip'](lookup.message)
              : text['listing.badge.langFailedTooltip']
          }
          aria-label={text['listing.badge.langFailedAria']}
          className={`${badge} border border-failed-border bg-failed text-failed-text`}
        >
          {text['listing.badge.langFailed']}
        </span>
      )
    default:
      return (
        <span
          title={text['listing.badge.langUnknownTooltip']}
          aria-label={text['listing.badge.langUnknownAria']}
          className={`${badge} border border-control bg-subtle text-secondary`}
        >
          {text['listing.badge.langUnknown']}
        </span>
      )
  }
}
