import { screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import type { EngineError, Language } from './backend'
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
