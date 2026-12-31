import { screen, within } from '@testing-library/react'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { EngineError, Language, QueueHold } from './backend'
import { button, click, listen, settle, start, type, urlInput } from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const url = 'https://hentaipaw.com/rank?t=week'
const other = 'https://hentaipaw.com/rank?t=month'
const secondPage = `${url}&page=2`
const locked: EngineError = { code: 'storage_error', message: 'database is locked' }

const ko: Language = { kind: 'mapped', name: 'Korean', code: 'ko' }
const ja: Language = { kind: 'mapped', name: 'Japanese', code: 'ja' }
const en: Language = { kind: 'mapped', name: 'English', code: 'en' }
const klingon: Language = { kind: 'unrecognized', name: 'Klingon' }
const none: Language = { kind: 'missing' }

type Page = [id: number, language: Language][]

/** 쪽마다 `pages`의 작품이 나오는 목록을 열어 첫 쪽까지 읽는다. */
async function open(
  pages: Page[],
  { urls = [url], prepare }: { urls?: string[]; prepare?(backend: MemoryBackend): void } = {},
) {
  const backend = new MemoryBackend({
    listings: [url, other, secondPage].map((url) => ({ kind: 'rank', url })),
  })
  const [first = [], ...later] = pages.map((page) =>
    page.map(([articleId, language]) => ({ articleId, title: `작품 ${articleId}`, language })),
  )
  for (const each of [url, other, secondPage]) {
    backend.pages.set(each, first)
    backend.laterPages.set(each, later)
  }
  prepare?.(backend)
  let release = backend.hold('loadListing')
  const user = await start(backend)
  const heard = listen()
  await click(user, urlInput())
  await user.paste(urls.join('\n'))
  await type(user, '{Enter}')
  /** 지금 기다리는 쪽을 보낸다. */
  async function answer() {
    const arrive = release
    release = backend.hold('loadListing')
    await settle(arrive)
  }
  await answer()
  heard.length = 0
  return { backend, user, heard, answer }
}

const dialog = () => within(screen.getByRole('dialog', { name: /^목록 선택/ }))
const box = (id: number) => screen.getByRole<HTMLInputElement>('checkbox', { name: `작품 ${id}` })
const boxes = () => dialog().getAllByRole<HTMLInputElement>('checkbox', { name: /^작품/ })
const idOf = (item: HTMLElement) => Number(item.id.split('-').at(-1))
const shown = () => boxes().map(idOf)
const checked = () => boxes().filter((item) => item.checked).map(idOf)
const says = (line: string) => expect(dialog().getByText(line)).toBeVisible()
const languageButtons = () =>
  within(screen.getByRole('group', { name: '언어 필터' })).getAllByRole('button')
const names = () => languageButtons().map(({ textContent }) => textContent)
const pressed = () =>
  languageButtons()
    .filter((item) => item.getAttribute('aria-pressed') === 'true')
    .map(({ textContent }) => textContent)
const unknownToo = () => screen.queryByRole('checkbox', { name: '언어를 모르는 작품도 선택' })
const remember = (articleId: number) => (backend: MemoryBackend) =>
  backend.history.set(articleId, {
    articleId,
    title: '',
    completedAt: '2026-12-28T12:30:00Z',
    outputFolder: null,
    outputArchive: null,
  })

const mixed: Page = [
  [1, ko],
  [2, ja],
  [3, none],
  [4, ja],
  [5, klingon],
  [6, ko],
  [7, ja],
]

describe('언어로 거르기', () => {
  it('고른 언어와 언어를 모르는 작품만 보여 주고, 숨은 작품 수를 알린다', async () => {
    const { user, heard } = await open([mixed])
    expect(names()).toEqual(['전체', '일본어 3개', '한국어 2개', 'Klingon 1개'])
    expect(pressed()).toEqual(['전체'])
    says('언어 확인됨 6 · 미확인 1')
    expect(unknownToo()).toBeNull()
    expect(box(3)).toHaveAccessibleDescription('언어 미확인#3')
    expect(box(5)).toHaveAccessibleDescription('Klingon#5')

    await click(user, button('Klingon 1개'))
    expect(shown()).toEqual([3, 5])
    expect(button('Klingon 1개')).toHaveFocus()
    await click(user, button('한국어 2개'))
    expect(shown()).toEqual([1, 3, 5, 6])
    expect(checked()).toEqual([1, 5, 6])
    expect(pressed()).toEqual(['한국어 2개', 'Klingon 1개'])
    says('보이는 작품 4개 중 3개 선택 · 3개 숨김')

    await click(user, button('한국어 2개'))
    await click(user, button('Klingon 1개'))
    expect(pressed()).toEqual(['전체'])
    says('작품 7개 중 7개 선택')
    await click(user, button('전체'))
    expect(heard).toEqual([
      '언어 필터를 적용했습니다. 보이는 작품 2개 중 1개 선택됨, 5개 숨김.',
      '언어 필터를 적용했습니다. 보이는 작품 4개 중 3개 선택됨, 3개 숨김.',
      '언어 필터를 적용했습니다. 보이는 작품 2개 중 1개 선택됨, 5개 숨김.',
      '언어 필터를 풀었습니다. 작품 7개 중 7개 선택됨.',
    ])
  })

  it('숨은 작품은 건수와 안내와 추가에서 빠지고, 필터를 풀면 숨기 전의 선택이 돌아온다', async () => {
    const { backend, user } = await open([mixed], {
      prepare(backend) {
        remember(2)(backend)
        remember(6)(backend)
      },
    })
    await click(user, box(2))
    await click(user, box(4))
    await click(user, box(6))
    expect(checked()).toEqual([1, 2, 3, 5, 6, 7])
    await click(user, button('한국어 2개'))
    expect(document.querySelector('.listing-scroll')).toHaveTextContent(
      '보이는 작품 3개 중 2개 선택 (다시 받기 1개) · 4개 숨김',
    )
    expect(button('작품 2개 추가')).toHaveAccessibleDescription(
      /^이미 받은 작품 1개를 지금 설정으로 다시 받습니다\./,
    )

    backend.failNext('addListingSelection', locked)
    await click(user, button('작품 2개 추가'))
    expect(backend.selections).toEqual([
      [
        { articleId: 1, redownload: false },
        { articleId: 6, redownload: true },
      ],
    ])
    expect(pressed()).toEqual(['한국어 2개'])
    await click(user, button('전체'))
    expect(checked()).toEqual([1, 2, 3, 5, 6, 7])
  })

  it('모두 해제하면 숨은 작품도 해제되어, 필터를 바꾸거나 풀어도 선택되어 있지 않다', async () => {
    const { user, heard } = await open([mixed])
    // 숨을 작품 가운데 하나는 직접 골라 둔다.
    await click(user, box(4))
    await click(user, box(4))
    await click(user, button('한국어 2개'))
    await click(user, box(1))
    await click(user, box(6))
    says('보이는 작품 3개 중 0개 선택 · 4개 숨김')
    heard.length = 0
    // 보이는 선택이 없어도 숨은 선택을 풀 수 있다.
    await click(user, button('모두 해제'))
    expect(heard).toEqual(['숨은 작품을 포함해 모든 선택을 해제했습니다.'])
    await click(user, unknownToo()!)
    expect(checked()).toEqual([])
    await click(user, button('일본어 3개'))
    expect(checked()).toEqual([])
    await click(user, button('전체'))
    expect(checked()).toEqual([])
    expect(button('모두 해제')).toBeDisabled()
    expect(button('선택한 작품 추가')).toBeDisabled()
  })

  it('나중에 모은 쪽에도 적용하고, 새 언어는 버튼의 뒤에 붙인다', async () => {
    const { user, heard, answer } = await open([
      [[1, ko], [2, ko], [3, ja]],
      [[4, en], [5, en], [6, en], [7, ko], [8, none], [9, ja]],
      [[10, ko], [11, ja], [12, none]],
      [],
    ])
    await click(user, button('한국어 2개'))
    heard.length = 0
    await answer()
    expect(names()).toEqual(['전체', '한국어 3개', '일본어 2개', '영어 3개'])
    expect(shown()).toEqual([1, 2, 7, 8])
    expect(checked()).toEqual([1, 2, 7])
    expect(heard).toEqual([])

    await click(user, button('모두 해제'))
    await answer()
    expect(shown()).toEqual([1, 2, 7, 8, 10, 12])
    expect(checked()).toEqual([])
    await click(user, button('새 작품 모두 선택'))
    expect(checked()).toEqual([1, 2, 7, 10])
    expect(heard).toEqual([
      '숨은 작품을 포함해 모든 선택을 해제했습니다. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.',
      '보이는 작품 6개 중 4개 선택됨.',
    ])
    await click(user, button('전체'))
    expect(checked()).toEqual([1, 2, 7, 10])
  })

  it('거르는 동안 앞쪽 페이지가 끼어들어도 적용한다', async () => {
    const { user, answer } = await open([[[1, ja], [2, ko]], [[3, ja], [4, ko]]], {
      urls: [secondPage],
    })
    await click(user, button('한국어 1개'))
    await click(user, button('1페이지부터 불러오기'))
    await answer()
    expect(shown()).toEqual([2, 4])
    expect(checked()).toEqual([2, 4])
    says('보이는 작품 2개 중 2개 선택 · 2개 숨김')
  })

  it('목록의 Tab 정류장은 숨은 작품에서 가까운 보이는 작품으로 옮기고, 화살표는 보이는 작품만 지난다', async () => {
    const { user } = await open([mixed])
    box(4).focus()
    button('한국어 2개').focus()
    await type(user, ' ')
    expect(button('한국어 2개')).toHaveFocus()
    await user.tab()
    expect(button('Klingon 1개')).toHaveFocus()
    await user.tab()
    expect(unknownToo()).toHaveFocus()
    await user.tab()
    expect(button('언어 확인 (1)')).toHaveFocus()
    await user.tab()
    expect(box(6)).toHaveFocus()
    await user.keyboard('{ArrowUp}')
    expect(box(3)).toHaveFocus()
  })
})

describe('언어를 모르는 작품', () => {
  const page: Page = [
    [1, ko],
    [2, ja],
    [3, none],
    [4, none],
    [5, none],
    [6, none],
    [7, { kind: 'unrecognized', name: ' ' }],
  ]

  it('거르는 동안에는 켜야 선택되고, 직접 바꾼 것과 이미 받은 것은 그대로다', async () => {
    const { user, heard } = await open([page], { prepare: remember(6) })
    await click(user, box(4))
    await click(user, button('한국어 1개'))
    expect(shown()).toEqual([1, 3, 4, 5, 6, 7])
    expect(checked()).toEqual([1])
    await click(user, box(5))
    heard.length = 0
    await click(user, unknownToo()!)
    expect(checked()).toEqual([1, 3, 5, 7])
    expect(button('작품 4개 추가')).toBeEnabled()
    await click(user, unknownToo()!)
    expect(checked()).toEqual([1, 5])
    expect(heard).toEqual(['보이는 작품 6개 중 4개 선택됨.', '보이는 작품 6개 중 2개 선택됨.'])

    // 필터를 껐다 켜도 켠 채로 남는다.
    await click(user, unknownToo()!)
    await click(user, button('전체'))
    expect(checked()).toEqual([1, 2, 3, 5, 7])
    await click(user, button('한국어 1개'))
    expect(unknownToo()).toBeChecked()
    expect(checked()).toEqual([1, 3, 5, 7])
  })

  it('한꺼번에 고른 것은 직접 고른 것이 아니어서, 거르면서 켜지 않으면 선택되지 않는다', async () => {
    const { user } = await open([page])
    await click(user, button('모두 해제'))
    await click(user, button('새 작품 모두 선택'))
    expect(checked()).toEqual([1, 2, 3, 4, 5, 6, 7])
    await click(user, button('한국어 1개'))
    expect(checked()).toEqual([1])
    expect(button('새 작품 모두 선택')).toBeDisabled()
    await click(user, unknownToo()!)
    expect(checked()).toEqual([1, 3, 4, 5, 6, 7])
  })

  it('다음 목록에서는 필터와 함께 꺼져 있다', async () => {
    const { user, answer } = await open([page], { urls: [url, other] })
    await click(user, button('한국어 1개'))
    await click(user, unknownToo()!)
    await click(user, button('이 목록 건너뛰기'))
    await answer()
    expect(pressed()).toEqual(['전체'])
    await click(user, button('한국어 1개'))
    expect(unknownToo()).not.toBeChecked()
    expect(checked()).toEqual([1])
  })

  it('언어를 하나도 모르면 언어 버튼을 두지 않고, 처음 확인되면 보여 준다', async () => {
    const { answer } = await open([[[1, none]], [[2, ko]], []])
    expect(screen.queryByRole('group', { name: '언어 필터' })).toBeNull()
    says('미확인 1')
    await answer()
    expect(names()).toEqual(['전체', '한국어 1개'])
    says('언어 확인됨 1 · 미확인 1')
  })

  it('모두 확인된 목록에는 건수를 두지 않는다', async () => {
    await open([[[1, ko], [2, ja]]])
    expect(names()).toEqual(['전체', '일본어 1개', '한국어 1개'])
    expect(screen.queryByText(/언어 확인됨|미확인/)).toBeNull()
  })
})

describe('모르는 언어 확인', () => {
  const page: Page = [[1, ko], [2, ja], ...[3, 4, 5, 6, 7, 8].map((id): [number, Language] => [id, none])]
  const cancel = () => button('확인 취소')
  const askedFor = (backend: MemoryBackend) =>
    backend.languageRequests.map(({ articleId }) => articleId)
  const find = (backend: MemoryBackend, id: number, answer: Language | EngineError) =>
    settle(() => backend.answerLanguage(id, answer))
  const badge = (id: number) => document.getElementById(`listing-item-meta-${id}`)!
  const stopReading = () => button('불러오기 멈추기')

  it('누른 때의 모르는 작품을 두 개씩 확인하고, 알아낼 때마다 배지와 건수와 언어와 선택에 반영한다', async () => {
    const { backend, user, heard } = await open([[...page.slice(0, 6), [9, none]]], {
      prepare: remember(9),
    })
    await click(user, button('한국어 1개'))
    heard.length = 0
    await click(user, button('언어 확인 (5)'))
    expect(cancel()).toHaveFocus()
    expect(askedFor(backend)).toEqual([3, 4])
    says('언어 확인됨 2 · 확인 중 5')
    expect(box(6)).toHaveAccessibleDescription('언어 확인 중...#6')
    expect(checked()).toEqual([1])

    await find(backend, 4, ko)
    expect(askedFor(backend)).toEqual([3, 4, 5])
    says('언어 확인됨 3 · 확인 중 4')
    says('보이는 작품 6개 중 2개 선택 · 1개 숨김')
    expect(names()).toEqual(['전체', '일본어 1개', '한국어 2개'])
    expect(box(4)).toHaveAccessibleDescription('한국어#4')
    expect(screen.getByText('작품 4')).toHaveAttribute('lang', 'ko')
    expect(checked()).toEqual([1, 4])

    await find(backend, 3, en)
    expect(names()).toEqual(['전체', '일본어 1개', '한국어 2개', '영어 1개'])
    expect(shown()).toEqual([1, 4, 5, 6, 9])
    await find(backend, 5, klingon)
    await find(backend, 6, ko)
    await find(backend, 9, ko)
    says('언어 확인됨 7')
    // 이미 받은 작품은 언어가 맞아도 저절로 고르지 않는다.
    expect(checked()).toEqual([1, 4, 6])
    expect(button('전체')).toHaveFocus()
    expect(unknownToo()).toBeNull()
    expect(heard).toEqual([
      '작품 5개의 언어를 확인하는 중입니다.',
      '언어 확인을 마쳤습니다. 5개 확인됨.',
    ])
    expect(backend.cancelledLanguages).toEqual([])
  })

  it('하나가 실패해도 나머지를 확인하고, 실패한 작품만 다시 확인한다', async () => {
    const { backend, user, heard } = await open([page.slice(0, 7)], {
      prepare({ languages }) {
        languages.set(3, { code: 'network_error', message: 'timed out' })
        languages.set(4, none)
        languages.set(5, { kind: 'unrecognized', name: ' ' })
        languages.set(6, { code: 'rate_limited', message: 'HTTP 429', status: 429 })
        languages.set(7, ja)
      },
    })
    await click(user, button('언어 확인 (5)'))
    expect(askedFor(backend)).toEqual([3, 4, 5, 6, 7])
    says('언어 확인됨 3 · 확인 불가 4')
    expect(heard.splice(0)).toEqual([
      '작품 5개의 언어를 확인하는 중입니다.',
      '언어 확인을 마쳤습니다. 1개 확인됨, 4개 확인 불가.',
    ])
    expect(box(3)).toHaveAccessibleDescription('언어 확인 실패#3')
    expect(within(badge(3)).getByText('언어 확인 실패')).toHaveAttribute(
      'title',
      '언어를 확인하지 못했습니다: 네트워크 연결 문제나 시간 초과로 서버와 통신하지 못했습니다.',
    )
    expect(within(badge(6)).getByText('언어 확인 실패')).toHaveAttribute(
      'title',
      '언어를 확인하지 못했습니다. 다시 시도할 수 있습니다.',
    )
    for (const id of [4, 5]) expect(box(id)).toHaveAccessibleDescription(`언어 없음#${id}`)

    expect(button('실패 2개 다시 확인')).toHaveFocus()
    expect(screen.queryByRole('button', { name: /^언어 확인/ })).toBeNull()
    backend.languages.clear()
    await type(user, '{Enter}')
    expect(cancel()).toHaveFocus()
    expect(askedFor(backend).slice(5)).toEqual([3, 6])
    says('언어 확인됨 3 · 확인 중 2 · 확인 불가 2')
    await find(backend, 3, ko)
    await find(backend, 6, ko)
    says('언어 확인됨 5 · 확인 불가 2')
    expect(button('전체')).toHaveFocus()
  })

  it('거르는 동안 직접 고른 작품은 다른 언어로 밝혀져도 남아 추가되고, 필터를 바꾸면 새 조건을 따른다', async () => {
    const { backend, user } = await open([page])
    // 3은 거르기 전에, 4와 5는 거르는 동안 고른다. 5와 6은 곧 다시 해제한다.
    await click(user, box(3))
    await click(user, box(3))
    await click(user, button('한국어 1개'))
    for (const id of [4, 5, 6, 6]) await click(user, box(id))
    await click(user, button('언어 확인 (6)'))
    for (const id of [3, 4, 5, 6]) await find(backend, id, ja)
    expect(shown()).toEqual([1, 3, 4, 5, 7, 8])
    expect(checked()).toEqual([1, 3, 4, 5])
    expect(box(4)).toHaveAccessibleDescription('일본어#4다른 언어')
    says('보이는 작품 6개 중 4개 선택 · 2개 숨김')

    await click(user, box(5))
    expect(shown()).toEqual([1, 3, 4, 5, 7, 8])
    expect(box(5)).toHaveAccessibleDescription('일본어#5다른 언어')
    // 필터 조건에 맞지 않으므로 한꺼번에 고를 때는 빠진다.
    expect(button('새 작품 모두 선택')).toBeDisabled()

    backend.failNext('addListingSelection', locked)
    await click(user, button('작품 3개 추가'))
    expect(backend.selections.at(-1)!.map(({ articleId }) => articleId)).toEqual([1, 3, 4])

    await click(user, button('일본어 5개'))
    expect(checked()).toEqual([1, 2, 3, 4])
    expect(screen.queryByText('다른 언어')).toBeNull()
    await click(user, button('일본어 5개'))
    expect(shown()).toEqual([1, 7, 8])
    expect(checked()).toEqual([1])
    await click(user, button('전체'))
    expect(checked()).toEqual([1, 2, 3, 4, 7, 8])
  })

  it('초점을 둔 작품이 숨으면 화면에서 가장 가까운 고를 수 있는 작품이 받는다', async () => {
    const waiting = [3, 4, 5, 6]
    const { backend, user } = await open(
      [[[1, ko], [2, none], ...waiting.map((id): [number, Language] => [id, ko]), [7, ko], [8, none], [9, ko]]],
      {
        prepare(backend) {
          for (const articleId of waiting) backend.addJob({ articleId, status: 'paused' })
        },
      },
    )
    await click(user, button('한국어 7개'))
    await click(user, button('언어 확인 (2)'))
    // 뒤쪽은 고를 수 없는 행 네 개를 지나야 하고, 앞쪽은 바로 옆이다.
    box(2).focus()
    await find(backend, 2, ja)
    expect(shown()).toEqual([1, 3, 4, 5, 6, 7, 8, 9])
    expect(document.activeElement).toBe(box(1))
    // 양쪽이 똑같이 가까우면 뒤쪽이 받는다.
    box(8).focus()
    await find(backend, 8, ja)
    expect(document.activeElement).toBe(box(9))
  })

  it('취소하면 새로 요청하지 않고 늦게 온 답을 버리며, 다시 누르면 남은 것만 확인한다', async () => {
    const { backend, user, heard } = await open([page])
    await click(user, button('언어 확인 (6)'))
    await find(backend, 3, ko)
    heard.length = 0
    const sent = backend.languageRequests.slice(1).map(({ requestId }) => requestId)
    await click(user, cancel())
    expect(backend.cancelledLanguages).toEqual(sent)
    expect(button('언어 확인 (5)')).toHaveFocus()
    await find(backend, 4, en)
    await find(backend, 5, en)
    expect(askedFor(backend)).toEqual([3, 4, 5])
    says('언어 확인됨 3 · 미확인 5')
    expect(names()).toEqual(['전체', '일본어 1개', '한국어 2개'])
    expect(heard).toEqual(['언어 확인을 취소했습니다. 1개 확인됨, 5개 미확인.'])

    await type(user, '{Enter}')
    expect(askedFor(backend).slice(3)).toEqual([4, 5])
  })

  it('추가하면 멈추고 누른 때 고른 작품만 추가하며, 실패하면 알아낸 것을 남긴다', async () => {
    const { backend, user, heard, answer } = await open([page, [[9, ko]], []])
    await click(user, button('한국어 1개'))
    await click(user, button('언어 확인 (6)'))
    await find(backend, 3, ko)
    heard.length = 0
    backend.failNext('addListingSelection', locked)
    const arrive = backend.hold('addListingSelection')
    const add = button('작품 2개 추가')
    expect(add).toHaveAttribute(
      'title',
      '불러오기와 언어 확인을 멈추고 지금 선택한 작품만 추가합니다.',
    )
    await click(user, add)
    await find(backend, 4, ko)
    await answer()
    await settle(arrive)
    expect(backend.selections.map((all) => all.map(({ articleId }) => articleId))).toEqual([[1, 3]])
    expect(backend.cancelledLanguages).toHaveLength(2)
    expect(backend.cancelledListings).toHaveLength(1)
    expect(askedFor(backend)).toEqual([3, 4, 5])
    expect(checked()).toEqual([1, 3])
    says('언어 확인됨 3 · 미확인 5')
    expect(heard).toEqual([])
    expect(button('언어 확인 (5)')).toBeEnabled()
  })

  it('다음 목록으로 넘어가면 그만두고, 늦게 온 답은 화면을 바꾸지 않는다', async () => {
    const { backend, user, answer } = await open([page], { urls: [url, other] })
    await click(user, button('언어 확인 (6)'))
    await click(user, button('이 목록 건너뛰기'))
    expect(backend.cancelledLanguages).toEqual(
      backend.languageRequests.map(({ requestId }) => requestId),
    )
    await answer()
    await find(backend, 3, en)
    expect(askedFor(backend)).toEqual([3, 4])
    says('언어 확인됨 2 · 미확인 6')
    expect(names()).toEqual(['전체', '일본어 1개', '한국어 1개'])
    // 닫을 때도 그만둔다.
    await click(user, button('언어 확인 (6)'))
    await click(user, button('닫기', 1))
    expect(backend.cancelledLanguages).toHaveLength(4)
  })

  it('쪽 모으기와 함께 하면서, 하나를 멈추거나 하나가 실패해도 다른 하나는 계속한다', async () => {
    const { backend, user, answer } = await open([
      [[1, ko], [2, none], [3, none], [4, none]],
      [[5, none]],
      [[6, ko]],
      [],
    ])
    await click(user, button('언어 확인 (3)'))
    await answer()
    // 누른 뒤에 모은 작품은 저절로 확인하지 않는다.
    says('언어 확인됨 1 · 미확인 1 · 확인 중 3')
    await click(user, stopReading())
    await find(backend, 2, { code: 'not_found', message: 'HTTP 404' })
    expect(askedFor(backend)).toEqual([2, 3, 4])
    says('언어 확인됨 1 · 미확인 1 · 확인 중 2 · 확인 불가 1')

    backend.failNext('loadListing', locked)
    await click(user, button('페이지 10개 더 불러오기'))
    await answer()
    await find(backend, 3, ja)
    says('언어 확인됨 2 · 미확인 1 · 확인 중 1 · 확인 불가 1')

    await click(user, button('3페이지부터 다시 불러오기'))
    await click(user, cancel())
    expect(stopReading()).toBeVisible()
    await answer()
    expect(shown()).toEqual([1, 2, 3, 4, 5, 6])
    says('언어 확인됨 3 · 미확인 2 · 확인 불가 1')
    // 확인하지 못한 작품과 아직 확인하지 않은 작품은 따로 고른다.
    expect(button('실패 1개 다시 확인')).toBeVisible()
    await click(user, button('언어 확인 (2)'))
    expect(askedFor(backend).slice(3)).toEqual([4, 5])
  })

  describe('기다리는 동안', () => {
    afterEach(() => void vi.useRealTimers())

    const required: QueueHold = { kind: 'clearanceRequired', rejected: false }
    const alone = () => document.querySelector('.listing-resolve-hold')
    const withPages = () => document.getElementById('listing-page-hold')

    it('언어 확인만 보류되면 이유와 인증 창을 여는 버튼을 보여 주고, 풀리면 저절로 이어진다', async () => {
      const { backend, user, heard } = await open([page])
      await click(user, button('언어 확인 (6)'))
      heard.length = 0
      await settle(() => {
        backend.setClearance('required')
        backend.setQueueHold(required)
      })
      expect(alone()).toHaveTextContent(
        '보안 인증 필요 · 언어 확인 대기 중사이트에서 보안 인증을 요청해 언어를 확인하지 못하고 있습니다. 인증을 마치면 자동으로 이어서 확인합니다.',
      )
      expect(withPages()).toBeNull()
      expect(cancel()).toHaveFocus()
      await click(user, button('인증 창 열기'))
      expect(backend.clearanceWindowRequests).toBe(1)
      expect(alone()).toHaveTextContent('완료되면 언어를 자동으로 이어서 확인합니다.')
      await settle(() => {
        backend.setClearance('ready')
        backend.setQueueHold(null)
      })
      expect(alone()).toBeNull()
      expect(cancel()).toHaveFocus()
      for (const id of [3, 4, 5, 6, 7, 8]) await find(backend, id, ko)
      expect(heard).toEqual([
        '보안 인증이 필요해 언어 확인을 보류했습니다. 인증 창을 열어 주세요.',
        '언어를 이어서 확인하는 중입니다.',
        '언어 확인을 마쳤습니다. 6개 확인됨.',
      ])
    })

    it('언어 확인만 기다려도 상태마다의 건수를 보여 주고, 모르는 작품을 함께 고르는 초점과 값을 지킨다', async () => {
      const { backend, user } = await open([page])
      await click(user, button('한국어 1개'))
      await click(user, button('언어 확인 (6)'))
      const include = unknownToo()!
      await click(user, include)
      await settle(() => {
        backend.setClearance('required')
        backend.setQueueHold(required)
      })
      says('언어 확인됨 2 · 확인 중 6')
      expect(unknownToo()).toBe(include)
      expect(include).toHaveFocus()
      expect(include).toBeChecked()
      expect(document.querySelector('.listing-language-bar .spinner')).toBeNull()
      expect(dialog().getAllByRole('button', { name: '확인 취소' })).toHaveLength(1)
      expect(dialog().getAllByRole('button', { name: '인증 창 열기' })).toHaveLength(1)
      expect(dialog().getAllByText(/언어 확인 대기 중/)).toHaveLength(1)

      await user.keyboard(' ')
      expect(checked()).toEqual([1])
      await user.keyboard(' ')
      expect(checked()).toEqual([1, 3, 4, 5, 6, 7, 8])
      await user.tab({ shift: true })
      expect(cancel()).toHaveFocus()
      await user.tab({ shift: true })
      expect(button('인증 창 열기')).toHaveFocus()
      await user.tab()
      await user.tab()
      expect(include).toHaveFocus()

      await settle(() => {
        backend.setClearance('ready')
        backend.setQueueHold(null)
      })
      expect(alone()).toBeNull()
      expect(unknownToo()).toBe(include)
      expect(include).toHaveFocus()
      expect(include).toBeChecked()
    })

    it('함께 보류되면 이유를 한 번만 보이고 읽으며, 불러오기를 멈추면 언어 확인의 이유로 바뀐다', async () => {
      const { backend, user, heard } = await open([page, [[9, ko]], []])
      await click(user, button('언어 확인 (6)'))
      heard.length = 0
      await settle(() => backend.setQueueHold({ kind: 'networkBlocked' }))
      expect(withPages()).toHaveTextContent('목록을 불러오지 못하고 있습니다.')
      expect(alone()).toBeNull()
      says('언어 확인 대기 중 · 언어 확인됨 2 · 확인 중 6')
      expect(heard.splice(0)).toEqual([
        '서버 연결이 계속 실패해 목록 불러오기를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요.',
      ])

      await click(user, cancel())
      expect(withPages()).toBeVisible()
      await click(user, button('언어 확인 (6)'))
      await click(user, stopReading())
      expect(withPages()).toBeNull()
      expect(alone()).toHaveTextContent('서버에 연결할 수 없음 · 언어 확인 대기 중')
      expect(heard.splice(0).join()).not.toMatch(/보류|이어서/)
      // 기다리는 중에도 추가할 수 있다.
      backend.failNext('addListingSelection', locked)
      await click(user, button('작품 8개 추가'))
      expect(alone()).toBeNull()
      expect(button('언어 확인 (6)')).toBeEnabled()
      expect(heard).toEqual([])
    })

    it('요청 제한을 기다리면 남은 시간을 보여 주고, 자기 요청이 아닌 대기는 보여 주지 않는다', async () => {
      vi.useFakeTimers({ toFake: ['Date'], now: new Date('2026-12-30T07:00:00Z') })
      const { backend, user, heard } = await open([page])
      await settle(() => backend.setRateLimit({ resolves: '2026-12-30T07:01:15Z' }))
      expect(alone()).toBeNull()
      await click(user, button('언어 확인 (6)'))
      expect(alone()).toHaveTextContent(
        '서버 요청 제한으로 대기 중 · 언어 확인 대기 중약 1분 15초 후 언어를 자동으로 이어서 확인합니다.',
      )
      await settle(() => backend.setRateLimit())
      expect(alone()).toBeNull()
      says('언어 확인됨 2 · 확인 중 6')
      expect(heard).toEqual([
        '서버 요청 제한으로 대기 중입니다. 약 1분 15초 후 언어를 자동으로 이어서 확인합니다.',
        '언어를 이어서 확인하는 중입니다.',
      ])
      await click(user, cancel())
      expect(backend.cancelledLanguages).toHaveLength(2)
    })
  })
})
