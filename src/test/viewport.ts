type Region = 'visible' | 'near' | 'away'

const nowhere = (): Region => 'away'
let regionOf: (row: Element) => Region = nowhere
const observers = new Set<StubIntersectionObserver>()

/**
 * jsdom에는 배치가 없으므로 어느 행이 보이는지를 시험이 정한다. 브라우저처럼 처음
 * 한 번과 그 뒤 바뀐 것만 알린다. 여백을 둔 관찰자에게는 곧 보일 행도 걸린다.
 */
class StubIntersectionObserver {
  readonly #notify: IntersectionObserverCallback
  readonly #margin: boolean
  /** 마지막으로 알린 값. 아직 알리지 않았으면 `null`이다. */
  readonly #targets = new Map<Element, boolean | null>()

  constructor(notify: IntersectionObserverCallback, options: IntersectionObserverInit = {}) {
    this.#notify = notify
    this.#margin = 'scrollMargin' in options
    observers.add(this)
  }

  observe(target: Element) {
    this.#targets.set(target, null)
    queueMicrotask(() => this.update())
  }

  unobserve(target: Element) {
    this.#targets.delete(target)
  }

  update() {
    const entries: Partial<IntersectionObserverEntry>[] = []
    for (const [target, before] of this.#targets) {
      const region = regionOf(target.closest('li')!)
      const isIntersecting = region === 'visible' || (this.#margin && region === 'near')
      if (isIntersecting === before) continue
      this.#targets.set(target, isIntersecting)
      entries.push({ target, isIntersecting })
    }
    if (entries.length > 0) {
      this.#notify(entries as IntersectionObserverEntry[], this as unknown as IntersectionObserver)
    }
  }
}

export function installViewport() {
  globalThis.IntersectionObserver =
    StubIntersectionObserver as unknown as typeof IntersectionObserver
}

export function resetViewport() {
  regionOf = nowhere
  observers.clear()
}

/** 위에서부터 `first`~`last`번째(0부터) 행이 보이게 한다. 그 위아래 한 행씩은 곧 보인다. */
export function scrollToRows(first: number, last: number) {
  regionOf = (row) => {
    const at = [...row.parentElement!.children].indexOf(row)
    if (at >= first && at <= last) return 'visible'
    return at === first - 1 || at === last + 1 ? 'near' : 'away'
  }
  observers.forEach((observer) => observer.update())
}
