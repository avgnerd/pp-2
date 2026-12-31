import { type BackendAdapter, isEngineError } from './backend'

/** 저장된 표지를 한꺼번에 읽는 수. 빠르게 스크롤해도 지나간 행의 것이 쌓이지 않게 한다. */
const READS = 4
/**
 * 한꺼번에 받는 표지의 수. 보낸 요청은 취소할 수 없으므로, 엔진이 네트워크로 동시에
 * 받는 만큼만 보내 지나간 행의 요청이 엔진에서 차례를 차지하지 않게 한다.
 */
const DOWNLOADS = 2
/** 들고 있을 표지의 글자 수. 흔한 크기의 표지로는 수백 장이다. */
const KEPT_LENGTH = 64 * 1024 * 1024
/** 화면에서 이만큼 벗어난 행까지 곧 보일 행으로 친다. 행 서너 개의 높이다. */
const NEAR = '400px'
/** `setTimeout`이 담는 가장 긴 시간(밀리초). 넘으면 기다리지 않고 바로 실행한다. */
const LONGEST_TIMER = 2 ** 31 - 1

/** 화면에 있는 행의 표지를 받아 두고 나눠 준다. */
export interface Covers {
  get(articleId: number): string | undefined
  /** 받아 둔 표지가 늘거나 줄 때마다 부른다. */
  subscribe(listener: () => void): () => void
  /** `element`가 화면에 있는 동안 표지를 받게 한다. 그만두게 하는 함수를 돌려준다. */
  watch(element: Element, articleId: number): () => void
  /** 그릴 수 없는 표지를 버린다. 받지 못한 것과 같다. */
  discard(articleId: number): void
}

/**
 * 들고 있지 않은 표지가 어디까지 왔는지. 없으면 아직 알아보지 않았다. `absent`는 저장된
 * 것이 없어 받아야 한다는 뜻이고, `failed`는 그 행이 다시 나타나면 잊는다. `retryAt`은
 * 요청 제한이 풀리는 때(`performance.now()`)이며, 그때부터 `absent`와 같다.
 */
type Stage = 'reading' | 'absent' | 'downloading' | 'failed' | { retryAt: number }

export function createCovers(
  backend: Pick<BackendAdapter, 'getStoredCover' | 'getCover'>,
): Covers {
  /** 오래전에 나타난 것이 앞에 온다. */
  const kept = new Map<number, string>()
  let keptLength = 0
  const stages = new Map<number, Stage>()
  let reads = 0
  let downloads = 0
  const listeners = new Set<() => void>()

  const watched = new Map<Element, number>()
  const visible = new Set<Element>()
  const near = new Set<Element>()
  // 보이는 행부터 요청하도록, 여백이 없는 쪽을 먼저 만들어 먼저 알림을 받는다.
  const observers = [observe(visible), observe(near, { rootMargin: NEAR, scrollMargin: NEAR })]

  function observe(present: Set<Element>, margins?: IntersectionObserverInit) {
    return new IntersectionObserver((entries) => {
      for (const { target, isIntersecting } of entries) {
        const articleId = watched.get(target)
        if (articleId === undefined) continue
        if (!isIntersecting) {
          present.delete(target)
          continue
        }
        present.add(target)
        if (stages.get(articleId) === 'failed') stages.delete(articleId)
        const cover = kept.get(articleId)
        if (cover !== undefined) {
          kept.delete(articleId)
          kept.set(articleId, cover)
        }
      }
      requestNext()
    }, margins)
  }

  function requestNext() {
    /** 앞선 행에 저장된 것이 있는지 모두 안다. 모르면 뒤의 행이 먼저 받지 않는다. */
    let known = true
    for (const element of [...visible, ...near]) {
      const articleId = watched.get(element)!
      if (kept.has(articleId)) continue
      const stage = stages.get(articleId)
      if (stage === undefined && reads < READS) void read(articleId)
      if (stage === undefined || stage === 'reading') known = false
      const wanted =
        typeof stage === 'object' ? stage.retryAt <= performance.now() : stage === 'absent'
      if (wanted && known && downloads < DOWNLOADS) void download(articleId)
    }
  }

  async function read(articleId: number) {
    stages.set(articleId, 'reading')
    reads += 1
    const cover = await backend.getStoredCover(articleId).catch(() => null)
    reads -= 1
    if (cover === null) stages.set(articleId, 'absent')
    else keep(articleId, cover)
    requestNext()
  }

  async function download(articleId: number) {
    stages.set(articleId, 'downloading')
    downloads += 1
    // 거부된 이유와 관계없이 대체 그림이 남는다.
    const cover = await backend.getCover(articleId).catch((reason: unknown) => {
      refuse(articleId, reason)
      return null
    })
    downloads -= 1
    if (cover !== null) keep(articleId, cover)
    requestNext()
  }

  function refuse(articleId: number, reason: unknown) {
    const wait = rateLimitWait(reason)
    if (wait === null) {
      stages.set(articleId, 'failed')
      return
    }
    const retryAt = performance.now() + wait
    stages.set(articleId, { retryAt })
    requestAt(retryAt)
  }

  /** `time`이 되면 그때 화면에 있는 행의 표지를 요청한다. */
  function requestAt(time: number) {
    const left = time - performance.now()
    if (left <= 0) requestNext()
    else setTimeout(() => requestAt(time), Math.min(left, LONGEST_TIMER))
  }

  function keep(articleId: number, cover: string) {
    stages.delete(articleId)
    kept.set(articleId, cover)
    keptLength += cover.length
    const inUse = new Set([...near].map((element) => watched.get(element)))
    for (const oldId of kept.keys()) {
      if (keptLength <= KEPT_LENGTH) break
      if (!inUse.has(oldId)) drop(oldId)
    }
    listeners.forEach((listener) => listener())
  }

  function drop(articleId: number) {
    keptLength -= kept.get(articleId)!.length
    kept.delete(articleId)
  }

  return {
    get: (articleId) => kept.get(articleId),
    subscribe(listener) {
      listeners.add(listener)
      return () => listeners.delete(listener)
    },
    discard(articleId) {
      // 같은 작품의 다른 행이 이미 버렸을 수 있다.
      if (!kept.has(articleId)) return
      drop(articleId)
      stages.set(articleId, 'failed')
      listeners.forEach((listener) => listener())
    },
    watch(element, articleId) {
      watched.set(element, articleId)
      observers.forEach((observer) => observer.observe(element))
      return () => {
        observers.forEach((observer) => observer.unobserve(element))
        for (const place of [watched, visible, near]) place.delete(element)
      }
    },
  }
}

/**
 * 요청 제한 때문에 요청을 보내지 않고 거부했으면 기다릴 시간(밀리초). `status`가 있으면
 * 요청을 보내서 받은 응답이므로 받지 못한 것이다.
 */
function rateLimitWait(reason: unknown): number | null {
  if (!isEngineError(reason) || reason.code !== 'rate_limited') return null
  const { status, retryAfterSeconds } = reason
  if (status !== undefined || retryAfterSeconds === undefined) return null
  return retryAfterSeconds * 1_000
}
