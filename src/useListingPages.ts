import { useEffect, useEffectEvent, useReducer, useState } from 'react'
import { type BackendAdapter, isEngineError, type Listing } from './backend'
import { explain, type Failure } from './failure'
import { listingLoadErrorText } from './text'

/** 설정을 읽지 못했을 때 한 번에 불러올 쪽 수. 엔진의 기본값과 같다. */
const defaultBatch = 10

/** 모을 쪽들. 끝을 정하지 않았으면 `to`는 `Infinity`다. */
export interface PageRange {
  from: number
  to: number
}

const everyPage: PageRange = { from: 1, to: Infinity }

/** `single`은 첫 쪽이 아닌 주소라 그 쪽만 읽은 것이다. */
type Phase =
  | 'reading'
  | 'stopped'
  | 'batchPaused'
  | 'complete'
  | 'rangeComplete'
  | 'single'
  | 'failed'

/** 답이 와서 알릴 일. `loaded`는 하나뿐인 쪽을 다 읽었다는 뜻이다. */
type News = 'loaded' | 'single' | 'collecting' | 'batchPaused' | 'completed' | 'rangeCompleted'

/** 읽은 쪽들과 거기에서 알아낸 것. */
interface Pages {
  /** 읽은 순서다. */
  pages: Listing[]
  /** 작품이 있던 쪽의 번호들. 앞쪽이 되풀이된 쪽은 뺀다. 작은 것부터다. */
  shown: number[]
  /** 목록의 마지막 쪽. 아직 모르면 `Infinity`다. */
  last: number
}

interface State extends Pages {
  phase: Phase
  /** 지금 모으는 쪽들. 주소에 있는 쪽만 읽는 동안에는 `null`이다. */
  target: PageRange | null
  /** 한 번에 불러올 쪽 수. */
  batch: number
  /** 이번에 더 읽을 쪽 수. */
  left: number
  failure: { failure: Failure; layoutChanged: boolean } | null
  /** 알릴 때마다 새 객체다. */
  news: { kind: News } | null
}

type Action =
  /** `batch`는 첫 답에만 있다. */
  | { type: 'received'; listing: Listing; batch: number | null }
  | { type: 'failed'; failure: NonNullable<State['failure']> }
  | { type: 'collect'; target: PageRange | null }
  | { type: 'stop' }

const initialState: State = {
  phase: 'reading',
  pages: [],
  shown: [],
  last: Infinity,
  target: null,
  batch: defaultBatch,
  left: 0,
  failure: null,
  news: null,
}

function reduce(state: State, action: Action): State {
  switch (action.type) {
    case 'received':
      return receive(state, action.listing, action.batch)
    case 'failed':
      return { ...state, phase: 'failed', failure: action.failure }
    case 'collect': {
      const { target } = action
      const started: State = { ...state, phase: 'reading', target, left: state.batch, failure: null }
      return target ? advance(started, target) : started
    }
    case 'stop':
      return { ...state, phase: 'stopped' }
  }
}

function receive(state: State, listing: Listing, firstBatch: number | null): State {
  const isFirst = state.pages.length === 0
  const hadItems = state.shown.length > 0
  const batch = firstBatch ?? state.batch
  const read: State = { ...state, ...survey([...state.pages, listing]), batch }
  if (isFirst && listing.page !== 1) {
    return { ...read, phase: 'single', news: { kind: isNumbered(listing) ? 'single' : 'loaded' } }
  }
  const target = state.target ?? everyPage
  const now = advance({ ...read, target, left: (isFirst ? batch : state.left) - 1 }, target)
  if (hadItems) return now
  if (now.phase === 'reading') return { ...now, news: { kind: 'collecting' } }
  return now.phase === 'complete' && listing.page === 1
    ? { ...now, news: { kind: 'loaded' } }
    : now
}

/** 읽을 쪽이 남았으면 이어서 읽거나 쉬고, 없으면 끝낸다. */
function advance(state: State, target: PageRange): State {
  if (nextPage(state, target) !== null) {
    return state.left > 0 ? state : { ...state, phase: 'batchPaused', news: { kind: 'batchPaused' } }
  }
  return state.last <= target.to
    ? { ...state, phase: 'complete', news: { kind: 'completed' } }
    : { ...state, phase: 'rangeComplete', news: { kind: 'rangeCompleted' } }
}

/**
 * 읽은 순서와 상관없이 쪽 번호 순서로 살핀다. 그러지 않으면 먼저 읽어 둔 뒤쪽과 같은
 * 앞쪽을 되풀이된 쪽으로 잘못 본다.
 */
function survey(pages: Listing[]): Pages {
  /** 살핀 쪽마다의 작품들. 순서만 다른 쪽은 같은 값이다. */
  const known = new Set<string>()
  const shown: number[] = []
  let last = Infinity
  for (const { page, candidates, hasNext } of inPageOrder(pages)) {
    const number = page ?? 0
    const articles = candidates
      .map(({ articleId }) => articleId)
      .sort((a, b) => a - b)
      .join()
    // 여러 쪽에서 본 작품만 모인 쪽은 되풀이가 아니다. 목록에 새 작품이 올라와 밀린 것일 수 있다.
    if (candidates.length === 0 || known.has(articles)) {
      last = Math.min(last, number - 1)
      continue
    }
    shown.push(number)
    known.add(articles)
    if (!hasNext) last = Math.min(last, number)
  }
  return { pages, shown, last }
}

/** `target`에서 아직 읽지 않은 첫 쪽. 목록의 끝을 넘지 않는다. */
function nextPage({ pages, last }: Pages, { from, to }: PageRange): number | null {
  const read = new Set(pages.map(({ page }) => page))
  let next = from
  while (read.has(next)) next++
  return next <= Math.min(to, last) ? next : null
}

/** `target`에서 아직 읽지 않은 쪽의 수. */
function countLeft({ pages, last }: Pages, { from, to }: PageRange): number {
  const end = Math.min(to, last)
  return end - from + 1 - pages.filter(({ page }) => page! >= from && page! <= end).length
}

const isNumbered = ({ page }: Listing) => page !== null && page > 0

export const inPageOrder = (pages: Listing[]) =>
  pages.toSorted((a, b) => (a.page ?? 0) - (b.page ?? 0))

/**
 * **Listing**을 첫 쪽부터 한 쪽씩, 설정한 쪽 수까지 이어서 읽는다. 첫 쪽이 아닌 주소는 그
 * 쪽만 읽고, `collect`로 정한 쪽들을 그때부터 읽는다.
 */
export function useListingPages(
  backend: BackendAdapter,
  url: string,
  /** `show`를 불러야 `listing`이 `pages`에 들어간다. */
  onReceived: (listing: Listing, show: () => void) => void,
) {
  const [state, dispatch] = useReducer(reduce, initialState)
  /** 마지막으로 보낸 읽기 요청. */
  const [request, setRequest] = useState<string | null>(null)
  const reading = state.phase === 'reading'
  const { target, batch } = state
  const next = target && nextPage(state, target)
  const [submitted] = state.pages
  const range = target && target.to !== Infinity ? target : null

  const received = useEffectEvent((listing: Listing, batch: number | null) => {
    onReceived(listing, () => dispatch({ type: 'received', listing, batch }))
  })
  useEffect(() => {
    if (!reading) return
    const requestId = crypto.randomUUID()
    setRequest(requestId)
    let waiting = true
    Promise.all([
      // 첫 답의 쪽 번호를 보기 전에는 제출한 주소 그대로 읽는다.
      backend.loadListing(url, requestId, next ?? undefined),
      next === null ? readBatch(backend) : null,
    ]).then(
      ([listing, batch]) => {
        if (!waiting) return
        waiting = false
        received(listing, batch)
      },
      (reason) => {
        if (!waiting) return
        waiting = false
        dispatch({
          type: 'failed',
          failure: {
            failure: explain(reason, listingLoadErrorText),
            layoutChanged: isEngineError(reason) && reason.code === 'site_layout_changed',
          },
        })
      },
    )
    return () => {
      // 취소에 실패해도 늦게 온 답은 버린다.
      if (waiting) backend.cancelListing(requestId).catch(() => {})
      waiting = false
    }
  }, [backend, url, reading, next])

  /** `target`을 모으기 시작한다. 모두 읽은 쪽이라 요청할 것이 없으면 거짓이다. */
  function collect(target: PageRange | null): boolean {
    dispatch({ type: 'collect', target })
    return target === null || nextPage(state, target) !== null
  }

  return {
    ...state,
    request,
    reading,
    /** 다음에 읽을 쪽. 주소에 있는 쪽을 읽는 동안이거나 더 읽을 쪽이 없으면 `null`이다. */
    next,
    /** 모으는 쪽 범위. 끝을 정하지 않았으면 `null`이다. */
    range,
    /** 주소에 있던 쪽의 번호. */
    submittedPage: submitted?.page ?? null,
    /** 목록에 아직 읽지 않은 쪽이 있다. 주소의 쪽 번호를 모르면 더 모을 수 없다. */
    hasUnread:
      submitted !== undefined && isNumbered(submitted) && nextPage(state, everyPage) !== null,
    /** 이어 읽으면 이번에 읽을 최대 쪽 수. */
    upcoming: range ? Math.min(batch, countLeft(state, range)) : batch,
    /** 읽지 않은 첫 쪽부터 새 묶음을 읽는다. 실패한 쪽도 읽지 않은 쪽이다. */
    readOn: () => collect(target),
    collectAll: () => collect(everyPage),
    collectRange: collect,
    stop: () => dispatch({ type: 'stop' }),
  }
}

const readBatch = (backend: BackendAdapter) =>
  backend.getSettings().then(
    ({ listingBatchPages }) => listingBatchPages,
    () => defaultBatch,
  )
