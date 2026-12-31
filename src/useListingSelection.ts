import { useMemo, useState } from 'react'
import type { DownloadJob, Language, Listing, ListingCandidate } from './backend'
import { isUnfinished } from './job'
import { languageText } from './text'
import type { Lookup } from './useLanguageLookups'
import { inPageOrder } from './useListingPages'

/** 지금 화면에 보여 줄 작품. `active`와 `completed`는 창이 열린 사이에도 바뀐다. */
export interface Item extends ListingCandidate {
  /** 같은 언어끼리 같은 값. 언어를 모르면 `null`이다. */
  languageKey: string | null
  /** 문서에서 언어를 알아본 결과. 아직 알아보지 않았으면 없다. */
  lookup?: Lookup
  /** 필터와 다른 언어로 밝혀졌지만, 직접 골라 두어 필터를 바꿀 때까지 남긴다. */
  kept: boolean
  /** 고르지 않은 언어로 확인되어 필터가 숨겼다. */
  hidden: boolean
  /** 골랐다. 그 뒤에 `active`나 `hidden`이 되어도 참이다. */
  chosen: boolean
  /** 골랐고 지금 추가할 수 있다. `active`이거나 `hidden`이면 언제나 거짓이다. */
  selected: boolean
  /** 이미 받은 작품임을 보고 골랐다. */
  redownload: boolean
}

/** 사용자가 바꾼 선택. 배지가 바뀌어도 그대로 둔다. */
interface Choice {
  checked: boolean
  /** 고를 때 이미 받은 작품이라는 배지가 있었다. */
  redownload: boolean
  /** 한꺼번에 바꾸지 않고 이 작품을 직접 바꿨다. */
  direct: boolean
}

/** 처음 보인 때의 작품. 나중에 더 앞쪽에서 또 나와도 바꾸지 않는다. */
interface Found {
  candidate: ListingCandidate
  /** 확인된 언어. 모르면 `null`이다. */
  known: Pick<ListedLanguage, 'key' | 'name'> | null
  /** 그때 이미 완료되어 있던 작업들. */
  completedBefore: ReadonlySet<string>
}

/** 필터에서 고를 수 있는 언어. */
export interface ListedLanguage {
  key: string
  name: string
  /** 모은 작품 가운데 이 언어인 것의 수. */
  count: number
}

/**
 * **Listing**의 읽은 쪽들에서 고른 작품들. `pages`는 읽은 순서이고 작품은 쪽 번호 순서다.
 * 여러 쪽에 나온 작품은 가장 앞쪽에 한 번만 둔다. `lookups`에서 밝혀진 언어는 카드의 것을
 * 대신한다.
 */
export function useListingSelection(
  pages: Listing[],
  jobs: DownloadJob[],
  lookups: ReadonlyMap<number, Lookup>,
) {
  const [choices, setChoices] = useState<ReadonlyMap<number, Choice>>(new Map())
  /** 사용자가 바꾸지 않은 새 작품을 고른 것으로 친다. `모두 해제`를 누르면 꺼진다. */
  const [selectsNew, setSelectsNew] = useState(true)
  const [reached, reach] = useState<number | null>(null)
  /** 필터에서 고른 언어들. 비어 있으면 거르지 않는다. */
  const [filter, setFilter] = useState<ReadonlySet<string>>(new Set())
  /** 지금 필터와 다른 언어로 밝혀졌지만 숨기지 않을 작품들. */
  const [kept, setKept] = useState<ReadonlySet<number>>(new Set())
  const [includesUnknown, setIncludesUnknown] = useState(false)
  /** 지금까지 나온 언어들. 화면에서 자리가 바뀌지 않도록 새 언어는 뒤에만 붙인다. */
  const [seen, setSeen] = useState<string[]>([])
  const filtering = filter.size > 0
  /** 언어를 모르는 작품은 직접 고른 것만 고른 것으로 친다. */
  const skipsUnknown = filtering && !includesUnknown

  const found = useMemo(() => {
    const byArticle = new Map<number, Found>()
    for (const { candidates, snapshot } of pages) {
      const completedBefore = new Set(snapshot.jobs.filter(isCompleted).map(({ id }) => id))
      for (const candidate of candidates) {
        if (byArticle.has(candidate.articleId)) continue
        const lookup = lookups.get(candidate.articleId)
        const language = lookup?.kind === 'found' ? lookup.language : candidate.language
        byArticle.set(candidate.articleId, {
          candidate: { ...candidate, language },
          known: identify(language),
          completedBefore,
        })
      }
    }
    const order = inPageOrder(pages).flatMap(({ candidates }) =>
      candidates.map(({ articleId }) => articleId),
    )
    return [...new Set(order)].map((articleId) => byArticle.get(articleId)!)
  }, [pages, lookups])

  const languages = useMemo(() => {
    const byKey = new Map<string, ListedLanguage>()
    for (const { known } of found) {
      if (!known) continue
      const listed = byKey.get(known.key)
      if (listed) listed.count += 1
      else byKey.set(known.key, { ...known, count: 1 })
    }
    return byKey
  }, [found])
  const unseen = [...languages.values()].filter(({ key }) => !seen.includes(key))
  if (unseen.length > 0) {
    unseen.sort((a, b) => b.count - a.count || a.name.localeCompare(b.name, 'ko'))
    setSeen([...seen, ...unseen.map(({ key }) => key)])
  }

  const items = useMemo(() => {
    const active = new Set(jobs.filter(isUnfinished).map(({ articleId }) => articleId))
    const completed = Map.groupBy(jobs.filter(isCompleted), ({ articleId }) => articleId)
    return found.map(({ candidate, known, completedBefore }): Item => {
      const { articleId } = candidate
      const languageKey = known?.key ?? null
      const choice = choices.get(articleId)
      const isActive = active.has(articleId)
      const isKept = kept.has(articleId)
      const hidden =
        filter.size > 0 && languageKey !== null && !filter.has(languageKey) && !isKept
      const isSkipped = skipsUnknown && languageKey === null && !choice?.direct
      const chosen =
        !isSkipped &&
        (choice?.checked ?? (selectsNew && !candidate.completed && !candidate.active))
      const selected = chosen && !isActive && !hidden
      return {
        ...candidate,
        languageKey,
        lookup: lookups.get(articleId),
        kept: isKept,
        hidden,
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
  }, [found, lookups, jobs, choices, selectsNew, filter, kept, skipsUnknown])

  const visible = items.filter(({ hidden }) => !hidden)
  const selected = visible.filter((item) => item.selected)
  const unselectedNew = visible.filter(
    (item) =>
      !item.active &&
      !item.completed &&
      !item.selected &&
      !item.kept &&
      !(skipsUnknown && item.languageKey === null),
  )

  function choose(changed: Item[], checked: boolean, direct = false) {
    setChoices((now) => {
      const next = new Map(now)
      for (const { articleId, completed } of changed) {
        next.set(articleId, { checked, redownload: checked && completed, direct })
      }
      return next
    })
  }

  /** 필터를 바꾸면 남겨 둔 작품도 새 조건을 따른다. */
  function changeFilter(next: ReadonlySet<string>) {
    setFilter(next)
    setKept(new Set())
  }

  return {
    /** 모은 작품 전부. 필터가 숨긴 것도 있다. */
    items,
    visible,
    /** 보이는 작품 가운데 고른 것. 이것만 추가한다. */
    selected,
    /** 목록에 하나뿐인 `Tab` 정류장. 고를 수 있는 작품이 없으면 `null`이다. */
    stop: nearestOpen(items, reached),
    /** 초점이 옮겨 간 작품을 기억한다. */
    reach,
    check(articleId: number, checked: boolean) {
      choose(
        items.filter((item) => item.articleId === articleId),
        checked,
        true,
      )
    },
    canSelectNew: unselectedNew.length > 0 || !selectsNew,
    /** 아직 받지 않은 보이는 작품을 모두 고르고, 이제 고른 수를 돌려준다. */
    selectNew() {
      // 해제된 채 들어와 지금 고르지 않는 작품은 해제된 채로 둔다.
      if (!selectsNew) {
        choose(
          items.filter(({ articleId }) => !choices.has(articleId)),
          false,
        )
      }
      setSelectsNew(true)
      choose(unselectedNew, true)
      return selected.length + unselectedNew.length
    },
    /** 숨은 작품에만 고른 것이 남아 있어도 해제할 수 있다. */
    canDeselect: items.some(({ chosen, active }) => chosen && !active),
    /** 숨은 작품까지 모두 해제한다. */
    deselectAll() {
      // 지금 고를 수 없는 작품도, 다시 고를 수 있게 될 때 선택되어 있지 않게 한다.
      choose(items, false)
      setSelectsNew(false)
    },
    /** 모은 작품에 있는 언어들. 처음 나온 순서이고, 함께 나온 것은 작품이 많은 것부터다. */
    languages: seen.map((key) => languages.get(key)!),
    filter,
    filtering,
    /** 이 언어를 필터에 넣거나 뺀다. */
    toggleLanguage(key: string) {
      const next = new Set(filter)
      if (!next.delete(key)) next.add(key)
      changeFilter(next)
    },
    clearFilter: () => changeFilter(new Set()),
    /** 언어가 밝혀지기 직전에 부른다. 직접 고른 작품이면 필터와 다른 언어여도 남긴다. */
    keepIfChosen(articleId: number, language: Language) {
      const choice = choices.get(articleId)
      if (!filtering || !choice?.direct || !choice.checked) return
      if (!filter.has(identify(language)!.key)) setKept(new Set(kept).add(articleId))
    },
    includesUnknown,
    includeUnknown: setIncludesUnknown,
  }
}

const isCompleted = ({ status }: DownloadJob) => status === 'completed'

/** 앱이 모르는 언어도 이름이 있으면 확인된 언어다. */
function identify(language: Language): Found['known'] {
  if (language.kind === 'mapped') {
    const { code, name } = language
    return { key: `code:${code.toLowerCase()}`, name: languageText(code, name) }
  }
  const name = language.kind === 'unrecognized' && language.name.trim()
  return name ? { key: `name:${name}`, name } : null
}

/**
 * `reached`나, 고를 수 없게 되었으면 보이는 행으로 세어 가장 가까운 고를 수 있는 작품. 뒤와
 * 앞이 똑같이 가까우면 뒤의 것이다.
 */
function nearestOpen(items: Item[], reached: number | null): Item | null {
  const at = Math.max(
    0,
    items.findIndex(({ articleId }) => articleId === reached),
  )
  const isVisible = ({ hidden }: Item) => !hidden
  const isOpen = ({ active }: Item) => !active
  const after = items.slice(at).filter(isVisible)
  const before = items.slice(0, at).filter(isVisible).reverse()
  const next = after.findIndex(isOpen)
  const previous = before.findIndex(isOpen)
  // `reached`가 보이면 `after`의 첫 행은 바로 그 작품이라 거리가 0이다.
  const nextDistance = next + (items[at]?.hidden ? 1 : 0)
  const isPreviousNearer = previous >= 0 && (next < 0 || previous + 1 < nextDistance)
  return (isPreviousNearer ? before[previous] : after[next]) ?? null
}
