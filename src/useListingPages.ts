import { useEffect, useEffectEvent, useReducer, useState } from 'react'
import { type BackendAdapter, isEngineError, type Listing } from './backend'
import { explain, type Failure } from './failure'
import { listingLoadErrorText } from './text'

/** 설정을 읽지 못했을 때 한 번에 불러올 쪽 수. 엔진의 기본값과 같다. */
const defaultBatch = 10

/** `single`은 첫 쪽이 아닌 주소라 그 쪽만 읽은 것이다. */
type Phase = 'reading' | 'stopped' | 'batchPaused' | 'complete' | 'single' | 'failed'

/** 답이 와서 알릴 일. `loaded`는 첫 답으로 다 읽었다는 뜻이다. */
type News = 'loaded' | 'collecting' | 'batchPaused' | 'completed'

interface State {
  phase: Phase
  /** 읽은 쪽들. 새 작품이 없던 쪽은 뺀다. */
  pages: Listing[]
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
  | { type: 'read_on' }
  | { type: 'stop' }

const initialState: State = {
  phase: 'reading',
  pages: [],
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
    case 'read_on':
      return { ...state, phase: 'reading', left: state.batch, failure: null }
    case 'stop':
      return { ...state, phase: 'stopped' }
  }
}

function receive(state: State, listing: Listing, firstBatch: number | null): State {
  const first = state.pages.length === 0
  const batch = firstBatch ?? state.batch
  const finish = (pages: Listing[]): State => ({
    ...state,
    phase: 'complete',
    batch,
    pages,
    news: { kind: first ? 'loaded' : 'completed' },
  })
  if (first && listing.page !== 1) return { ...finish([listing]), phase: 'single' }
  // 빈 쪽이거나, 앞에서 읽은 쪽이 되풀이된 것이다.
  const known = new Set(
    state.pages.flatMap(({ candidates }) => candidates.map(({ articleId }) => articleId)),
  )
  if (listing.candidates.every(({ articleId }) => known.has(articleId))) return finish(state.pages)

  const pages = [...state.pages, listing]
  if (!listing.hasNext) return finish(pages)
  const left = (first ? batch : state.left) - 1
  if (left === 0) {
    return { ...state, phase: 'batchPaused', batch, pages, left, news: { kind: 'batchPaused' } }
  }
  return { ...state, batch, pages, left, news: first ? { kind: 'collecting' } : state.news }
}

/** **Listing**을 첫 쪽부터 한 쪽씩, 설정한 쪽 수까지 이어서 읽는다. */
export function useListingPages(
  backend: BackendAdapter,
  url: string,
  onReceived: (listing: Listing) => void,
) {
  const [state, dispatch] = useReducer(reduce, initialState)
  /** 마지막으로 보낸 읽기 요청. */
  const [request, setRequest] = useState<string | null>(null)
  const reading = state.phase === 'reading'
  const next = state.pages.length + 1

  const received = useEffectEvent((listing: Listing, batch: number | null) => {
    onReceived(listing)
    dispatch({ type: 'received', listing, batch })
  })
  useEffect(() => {
    if (!reading) return
    const requestId = crypto.randomUUID()
    setRequest(requestId)
    const first = next === 1
    let waiting = true
    Promise.all([
      // 첫 답의 쪽 번호를 보기 전에는 제출한 주소 그대로 읽는다.
      backend.loadListing(url, requestId, first ? undefined : next),
      first ? readBatch(backend) : null,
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

  return {
    ...state,
    request,
    reading,
    /** 다음에 읽을 쪽. */
    next,
    /** 읽지 않은 첫 쪽부터 새 묶음을 읽는다. 실패한 쪽도 읽지 않은 쪽이다. */
    readOn: () => dispatch({ type: 'read_on' }),
    stop: () => dispatch({ type: 'stop' }),
  }
}

const readBatch = (backend: BackendAdapter) =>
  backend.getSettings().then(
    ({ listingBatchPages }) => listingBatchPages,
    () => defaultBatch,
  )
