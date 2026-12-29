import { type KeyboardEvent, type RefObject, useLayoutEffect, useRef } from 'react'
import type { DownloadJob } from './backend'
import { compactSecondaryButton } from './buttons'
import { CloseIcon } from './CloseIcon'
import { isComposing } from './keyboard'
import { bar, column } from './layout'
import { isInTab, type Tab, tabs } from './filter'
import { text } from './text'

/** 목록 위에 고정되는 탭, 검색란, `완료 항목 비우기`. 건수는 검색과 관계없다. */
export function QueueToolbar({
  jobs,
  tab,
  onTab,
  query,
  onQuery,
  onClearSearch,
  popoverOpen,
  clearing,
  onClearCompleted,
  onFocusLost,
  allTab,
  searchInput,
  clearButton,
}: {
  jobs: DownloadJob[]
  tab: Tab
  onTab(tab: Tab): void
  query: string
  /** `settled`가 아니면 아직 글자를 조합하는 중이다. */
  onQuery(query: string, settled: boolean): void
  onClearSearch(): void
  /** `Escape`는 먼저 팝오버를 닫는다. */
  popoverOpen: boolean
  clearing: boolean
  onClearCompleted(): void
  /** 초점을 가진 `완료 항목 비우기`를 더는 누를 수 없다. */
  onFocusLost(): void
  allTab: RefObject<HTMLButtonElement | null>
  searchInput: RefObject<HTMLInputElement | null>
  clearButton: RefObject<HTMLButtonElement | null>
}) {
  const tabList = useRef<HTMLDivElement>(null)
  const completed = jobs.filter((job) => isInTab('completed', job)).length
  const nothingToClear = completed === 0 && !clearing
  useLayoutEffect(() => {
    if (nothingToClear && document.activeElement === clearButton.current) onFocusLost()
  })

  function handleTabKey(event: KeyboardEvent) {
    if (isComposing(event.nativeEvent)) return
    const at = tabs.indexOf(tab)
    const targets: Record<string, number> = {
      ArrowRight: (at + 1) % tabs.length,
      ArrowLeft: (at + tabs.length - 1) % tabs.length,
      Home: 0,
      End: tabs.length - 1,
    }
    const target = targets[event.key]
    if (target === undefined) return
    event.preventDefault()
    onTab(tabs[target]!)
    ;(tabList.current!.children[target] as HTMLElement).focus()
  }

  function handleSearchKey(event: KeyboardEvent) {
    if (event.key !== 'Escape' || isComposing(event.nativeEvent)) return
    if (popoverOpen || query === '') return
    event.preventDefault()
    onClearSearch()
  }

  return (
    <div className={`queue-toolbar ${bar} border-divider bg-window`}>
      <div className={`${column} flex flex-wrap items-center gap-2 px-4 py-2`}>
        <div
          ref={tabList}
          role="tablist"
          aria-label={text['queue.tabsAriaLabel']}
          onKeyDown={handleTabKey}
          className="queue-tabs flex h-8 shrink-0 rounded-md border border-divider bg-subtle p-0.5"
        >
          {tabs.map((id) => {
            const selected = id === tab
            return (
              <button
                key={id}
                ref={id === 'all' ? allTab : undefined}
                type="button"
                role="tab"
                id={`queue-tab-${id}`}
                aria-selected={selected}
                aria-controls="queue-tabpanel"
                tabIndex={selected ? 0 : -1}
                onClick={() => onTab(id)}
                className={`flex items-center gap-1 rounded-sm border px-2.5 text-meta whitespace-nowrap transition-colors duration-(--duration-fast) ${
                  selected
                    ? 'border-divider bg-card font-semibold text-primary'
                    : // 테두리가 투명에서 바뀌면 앱을 연 뒤 처음에 GPU 셰이더를 컴파일하느라
                      // 화면이 멈춘다. 바탕과 같은 색으로 숨긴다.
                      'border-subtle text-secondary hover:border-hover hover:bg-hover hover:text-primary'
                }`}
              >
                {text[`queue.tab.${id}`]}{' '}
                <span className={selected ? 'text-secondary' : 'text-muted'}>
                  {jobs.filter((job) => isInTab(id, job)).length}
                  <span className="sr-only">{text['queue.tabCountSr']}</span>
                </span>
              </button>
            )
          })}
        </div>
        <div className="ml-auto flex min-w-0 flex-[1_1_286px] items-center justify-end gap-2">
          <div className="relative max-w-[385px] min-w-[160px] flex-[1_1_160px]">
            <svg
              aria-hidden="true"
              width="14"
              height="14"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.3"
              strokeLinecap="round"
              className="pointer-events-none absolute top-[9px] left-2.5 text-muted"
            >
              <path d="M10 6a4 4 0 1 1-8 0 4 4 0 0 1 8 0zM9 9l3.5 3.5" />
            </svg>
            <input
              ref={searchInput}
              id="queue-search-input"
              type="text"
              role="searchbox"
              aria-label={text['queue.searchAriaLabel']}
              placeholder={text['queue.searchPlaceholder']}
              spellCheck={false}
              autoComplete="off"
              value={query}
              onChange={({ target, nativeEvent }) =>
                onQuery(target.value, !(nativeEvent as InputEvent).isComposing)
              }
              onCompositionEnd={({ currentTarget }) => onQuery(currentTarget.value, true)}
              onKeyDown={handleSearchKey}
              className="block h-8 w-full rounded-md border border-control bg-card pr-8 pl-[30px] text-meta text-primary placeholder:text-muted"
            />
            {query !== '' && (
              <button
                type="button"
                aria-label={text['queue.searchClear']}
                title={text['queue.searchClear']}
                onClick={onClearSearch}
                className="absolute top-1 right-1 flex size-6 items-center justify-center rounded-sm text-secondary hover:bg-hover"
              >
                <CloseIcon />
              </button>
            )}
          </div>
          <button
            ref={clearButton}
            type="button"
            title={text['queue.clearCompletedTooltip']}
            aria-label={
              completed > 0 && !clearing ? text['queue.clearCompletedAria'](completed) : undefined
            }
            disabled={nothingToClear}
            aria-disabled={clearing || undefined}
            aria-busy={clearing || undefined}
            onClick={clearing ? undefined : onClearCompleted}
            className={compactSecondaryButton}
          >
            {clearing && <span aria-hidden="true" className="spinner" />}
            {clearing
              ? text['queue.clearingCompleted']
              : completed > 0
                ? text['queue.clearCompletedCount'](completed)
                : text['queue.clearCompleted']}
          </button>
        </div>
      </div>
    </div>
  )
}
