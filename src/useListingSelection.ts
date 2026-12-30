import { useMemo, useState } from 'react'
import type { DownloadJob, Listing, ListingCandidate } from './backend'
import { isUnfinished } from './job'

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

/** **Listing**에서 고른 작품들. 아직 읽지 못했으면 `listing`이 `null`이다. */
export function useListingSelection(listing: Listing | null, jobs: DownloadJob[]) {
  const [choices, setChoices] = useState<ReadonlyMap<number, Choice>>(new Map())
  const [reached, reach] = useState<number | null>(null)

  const items = useMemo(() => {
    if (!listing) return []
    // 그때 이미 완료된 것은 `ListingCandidate.completed`가 안다. 기록을 지웠을 수도 있다.
    const completedBefore = new Set(listing.snapshot.jobs.filter(isCompleted).map(({ id }) => id))
    const active = new Set(jobs.filter(isUnfinished).map(({ articleId }) => articleId))
    const completed = new Set(
      jobs
        .filter((job) => isCompleted(job) && !completedBefore.has(job.id))
        .map(({ articleId }) => articleId),
    )
    return listing.candidates.map((candidate): Item => {
      const { articleId } = candidate
      const choice = choices.get(articleId)
      const isActive = active.has(articleId)
      const chosen = choice?.checked ?? (!candidate.completed && !candidate.active)
      const selected = chosen && !isActive
      return {
        ...candidate,
        active: isActive,
        completed: candidate.completed || completed.has(articleId),
        chosen,
        selected,
        redownload: selected && (choice?.redownload ?? false),
      }
    })
  }, [listing, jobs, choices])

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
    canSelectNew: unselectedNew.length > 0,
    /** 아직 받지 않은 작품을 모두 고르고, 이제 고른 수를 돌려준다. */
    selectNew() {
      choose(unselectedNew, true)
      return selected.length + unselectedNew.length
    },
    /** 모두 해제하고, 이제 고른 수인 0을 돌려준다. */
    deselectAll() {
      // 지금 고를 수 없는 작품도, 다시 고를 수 있게 될 때 선택되어 있지 않게 한다.
      choose(items, false)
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
