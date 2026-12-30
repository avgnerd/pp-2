import type { BackendAdapter } from './backend'

/**
 * 한꺼번에 보내는 요청의 수. 보낸 요청은 취소할 수 없으므로, 엔진이 네트워크로 동시에
 * 받는 만큼만 보내 지나간 행의 요청이 엔진에서 차례를 차지하지 않게 한다.
 */
const REQUESTS = 2
/** 들고 있을 표지의 글자 수. 흔한 크기의 표지로는 수백 장이다. */
const KEPT_LENGTH = 64 * 1024 * 1024
/** 화면에서 이만큼 벗어난 행까지 곧 보일 행으로 친다. 행 서너 개의 높이다. */
const NEAR = '400px'

/** 화면에 있는 행의 표지를 받아 두고 나눠 준다. */
export interface Covers {
  get(articleId: number): string | undefined
  /** 받아 둔 표지가 늘거나 줄 때마다 부른다. */
  subscribe(listener: () => void): () => void
  /** `element`가 화면에 있는 동안 표지를 받게 한다. 그만두게 하는 함수를 돌려준다. */
  watch(element: Element, articleId: number): () => void
}

export function createCovers(backend: Pick<BackendAdapter, 'getCover'>): Covers {
  /** 오래전에 나타난 것이 앞에 온다. */
  const kept = new Map<number, string>()
  let keptLength = 0
  const loading = new Set<number>()
  /** 받지 못한 표지. 그 행이 다시 나타나면 잊는다. */
  const failed = new Set<number>()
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
        failed.delete(articleId)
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
    for (const element of [...visible, ...near]) {
      if (loading.size >= REQUESTS) return
      const articleId = watched.get(element)!
      if (!kept.has(articleId) && !loading.has(articleId) && !failed.has(articleId)) {
        void request(articleId)
      }
    }
  }

  async function request(articleId: number) {
    loading.add(articleId)
    try {
      keep(articleId, await backend.getCover(articleId))
    } catch {
      // 이유와 관계없이 대체 그림이 남는다.
      failed.add(articleId)
    }
    loading.delete(articleId)
    requestNext()
  }

  function keep(articleId: number, cover: string) {
    kept.set(articleId, cover)
    keptLength += cover.length
    const inUse = new Set([...near].map((element) => watched.get(element)))
    for (const [oldId, old] of kept) {
      if (keptLength <= KEPT_LENGTH) break
      if (inUse.has(oldId)) continue
      kept.delete(oldId)
      keptLength -= old.length
    }
    listeners.forEach((listener) => listener())
  }

  return {
    get: (articleId) => kept.get(articleId),
    subscribe(listener) {
      listeners.add(listener)
      return () => listeners.delete(listener)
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
