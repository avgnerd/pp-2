import { useMemo, useState } from 'react'
import type { DownloadJob, Listing, ListingCandidate } from './backend'
import { isUnfinished } from './job'
import { inPageOrder } from './useListingPages'

/** 지금 화면에 보여 줄 작품. `active`와 `completed`는 창이 열린 사이에도 바뀐다. */
export interface Item extends ListingCandidate {
  /** 골랐다. 그 뒤에 `active`가 되어도 참이다. */
  chosen: boolean
  /** 골랐고 지금 추가할 수 있다. `active`이면 언제나 거짓이다. */
  selected: boolean
  /** 이미 받은 작품임을 보고 골랐다. */
  redownload: boolean
}

/** 사용자가 직접 바꾼 선택. 배지가 바뀌어도 그대로 둔다. */
interface Choice {
  checked: boolean
  /** 고를 때 이미 받은 작품이라는 배지가 있었다. */
  redownload: boolean
}

/** 처음 보인 때의 작품. 나중에 더 앞쪽에서 또 나와도 바꾸지 않는다. */
interface Found {
  candidate: ListingCandidate
  /** 그때 이미 완료되어 있던 작업들. */
  completedBefore: ReadonlySet<string>
}

/**
 * **Listing**의 읽은 쪽들에서 고른 작품들. `pages`는 읽은 순서이고 작품은 쪽 번호 순서다.
 * 여러 쪽에 나온 작품은 가장 앞쪽에 한 번만 둔다.
 */
export function useListingSelection(pages: Listing[], jobs: DownloadJob[]) {
  const [choices, setChoices] = useState<ReadonlyMap<number, Choice>>(new Map())
  /** 사용자가 바꾸지 않은 새 작품을 고른 것으로 친다. `모두 해제`를 누르면 꺼진다. */
  const [selectsNew, setSelectsNew] = useState(true)
  const [reached, reach] = useState<number | null>(null)

  const found = useMemo(() => {
    const byArticle = new Map<number, Found>()
    for (const { candidates, snapshot } of pages) {
      const completedBefore = new Set(snapshot.jobs.filter(isCompleted).map(({ id }) => id))
      for (const candidate of candidates) {
        if (byArticle.has(candidate.articleId)) continue
        byArticle.set(candidate.articleId, { candidate, completedBefore })
      }
    }
    const order = inPageOrder(pages).flatMap(({ candidates }) =>
      candidates.map(({ articleId }) => articleId),
    )
    return [...new Set(order)].map((articleId) => byArticle.get(articleId)!)
  }, [pages])

  const items = useMemo(() => {
    const active = new Set(jobs.filter(isUnfinished).map(({ articleId }) => articleId))
    const completed = Map.groupBy(jobs.filter(isCompleted), ({ articleId }) => articleId)
    return found.map(({ candidate, completedBefore }): Item => {
      const { articleId } = candidate
      const choice = choices.get(articleId)
      const isActive = active.has(articleId)
      const chosen = choice?.checked ?? (selectsNew && !candidate.completed && !candidate.active)
      const selected = chosen && !isActive
      return {
        ...candidate,
        active: isActive,
        // 그때 이미 완료된 것은 `candidate.completed`가 안다. 기록을 지웠을 수도 있다.
        completed:
          candidate.completed ||
          (completed.get(articleId)?.some(({ id }) => !completedBefore.has(id)) ?? false),
        chosen,
        selected,
        redownload: selected && (choice?.redownload ?? false),
      }
    })
  }, [found, jobs, choices, selectsNew])

  const selected = items.filter((item) => item.selected)
  const unselectedNew = items.filter((item) => !item.active && !item.completed && !item.selected)

  function choose(changed: Item[], checked: boolean) {
    setChoices((now) => {
      const next = new Map(now)
      for (const { articleId, completed } of changed) {
        next.set(articleId, { checked, redownload: checked && completed })
      }
      return next
    })
  }

  return {
    items,
    selected,
    /** 목록에 하나뿐인 `Tab` 정류장. 고를 수 있는 작품이 없으면 `null`이다. */
    stop: nearestOpen(items, reached),
    /** 초점이 옮겨 간 작품을 기억한다. */
    reach,
    check(articleId: number, checked: boolean) {
      choose(
        items.filter((item) => item.articleId === articleId),
        checked,
      )
    },
    canSelectNew: unselectedNew.length > 0 || !selectsNew,
    /** 아직 받지 않은 작품을 모두 고르고, 이제 고른 수를 돌려준다. */
    selectNew() {
      // 해제된 채 들어와 지금 고를 수 없는 작품은 해제된 채로 둔다.
      choose(
        items.filter(({ chosen }) => !chosen),
        false,
      )
      setSelectsNew(true)
      choose(unselectedNew, true)
      return selected.length + unselectedNew.length
    },
    /** 모두 해제하고, 이제 고른 수인 0을 돌려준다. */
    deselectAll() {
      // 지금 고를 수 없는 작품도, 다시 고를 수 있게 될 때 선택되어 있지 않게 한다.
      choose(items, false)
      setSelectsNew(false)
      return 0
    },
  }
}

const isCompleted = ({ status }: DownloadJob) => status === 'completed'

/** `reached`나, 고를 수 없게 되었으면 그 뒤와 앞에서 가장 가까운 고를 수 있는 작품. */
function nearestOpen(items: Item[], reached: number | null): Item | null {
  const at = Math.max(
    0,
    items.findIndex(({ articleId }) => articleId === reached),
  )
  const isOpen = ({ active }: Item) => !active
  return items.slice(at).find(isOpen) ?? items.slice(0, at).findLast(isOpen) ?? null
}
