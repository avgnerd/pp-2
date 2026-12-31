import { fireEvent, screen, within } from '@testing-library/react'
import type { UserEvent } from '@testing-library/user-event'
import { describe, expect, it, vi } from 'vitest'
import type { EngineError } from './backend'
import { button, click, listen, settle, start, summary, type, urlInput } from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const url = 'https://hentaipaw.com/articles/search?keyword=a%20b&t=1'
const other = 'https://hentaipaw.com/rank?t=week'
const locked: EngineError = { code: 'storage_error', message: 'database is locked' }

const articles = (ids: number[]) =>
  ids.map((articleId) => ({
    articleId,
    title: `작품 ${articleId}`,
    language: { kind: 'missing' } as const,
  }))

/** 쪽마다 `pages`의 작품이 나오는 목록. 주소에 쪽 번호 `at`을 붙인다. 답은 `answer`를 부를 때마다 한 쪽씩 온다. */
async function collect(
  pages: number[][],
  { batch = 10, at, urls, prepare }: Options = {},
) {
  const submitted = at === undefined ? url : `${url}&page=${at}`
  const backend = new MemoryBackend({
    listings: [
      { kind: 'search', url: submitted },
      { kind: 'rank', url: other },
    ],
  })
  backend.settings = { ...backend.settings, listingBatchPages: batch }
  const [first = [], ...later] = pages.map(articles)
  backend.pages.set(submitted, first)
  backend.laterPages.set(submitted, later)
  prepare?.(backend)
  let release = backend.hold('loadListing')
  const user = await start(backend)
  const heard = listen()
  await click(user, urlInput())
  await user.paste((urls ?? [submitted]).join('\n'))
  await type(user, '{Enter}')
  /** 지금 기다리는 답을 보낸다. 그 뒤의 요청은 다시 기다린다. */
  async function answer(times = 1) {
    for (let count = 0; count < times; count++) {
      const arrive = release
      release = backend.hold('loadListing')
      await settle(arrive)
    }
  }
  const requested = () => backend.listingRequests.map(({ page }) => page ?? 'as submitted')
  return { backend, user, heard, answer, requested }
}
interface Options {
  batch?: number
  at?: number | string
  urls?: string[]
  prepare?(backend: MemoryBackend): void
}

const dialog = () => screen.queryByRole('dialog', { name: /^목록 선택/ })
const box = (id: number) => screen.getByRole<HTMLInputElement>('checkbox', { name: `작품 ${id}` })
const boxes = () => within(dialog()!).getAllByRole<HTMLInputElement>('checkbox')
const idOf = (item: HTMLElement) => Number(item.id.split('-').at(-1))
/** 화면에 나온 순서대로의 작품 번호. */
const shown = () => boxes().map(idOf)
const checked = () => boxes().filter((item) => item.checked).map(idOf)
const says = (line: string) => expect(within(dialog()!).getByText(line)).toBeVisible()

describe('모으기를 그만두기', () => {
  it('멈추면 요청을 취소하고 더 요청하지 않으며, 늦게 온 답은 아무것도 바꾸지 않는다', async () => {
    const { backend, user, heard, answer, requested } = await collect([[1, 2], [3], [4]])
    await answer()
    await click(user, box(1))
    heard.length = 0
    await click(user, button('불러오기 멈추기'))
    expect(backend.cancelledListings).toEqual([backend.listingRequests[1]!.requestId])
    await answer(2)
    expect(shown()).toEqual([1, 2])
    expect(checked()).toEqual([2])
    says('1페이지 불러옴 · 불러오기 멈춤')
    expect(requested()).toEqual(['as submitted', 2])
    expect(heard).toEqual([
      '페이지 불러오기를 멈췄습니다. 1페이지, 작품 2개 중 1개가 선택되었습니다.',
    ])
  })

  it.each([
    ['닫으면', [url], '닫기'],
    ['다음 목록으로 넘어가면', [url, other], '이 목록 건너뛰기'],
  ])('%s 요청을 취소하고, 늦게 온 답은 아무것도 바꾸지 않는다', async (_, urls, name) => {
    const { backend, user, answer, requested } = await collect([[1, 2], [3], [4]], {
      urls,
      prepare: ({ pages }) => pages.set(other, articles([31])),
    })
    await answer()
    await click(user, button(name, name === '닫기' ? 1 : undefined))
    expect(backend.cancelledListings).toEqual([backend.listingRequests[1]!.requestId])
    await answer(2)
    const isNext = urls.length > 1
    expect(dialog() && shown()).toEqual(isNext ? [31] : null)
    expect(requested()).toEqual(['as submitted', 2, ...(isNext ? ['as submitted'] : [])])
  })
})

it('모으는 중에 추가하면 멈추고 누른 때 고른 것만 추가하며, 실패하면 이어서 모을 수 있다', async () => {
  const { backend, user, heard, answer, requested } = await collect([[1, 2], [3], [4]])
  await answer()
  await click(user, box(1))
  heard.length = 0
  const add = button('작품 1개 추가')
  expect(add).toHaveAttribute('title', '불러오기를 멈추고 지금 선택한 작품만 추가합니다.')
  backend.failNext('addListingSelection', locked)
  const release = backend.hold('addListingSelection')
  await click(user, add)
  expect(backend.cancelledListings).toEqual([backend.listingRequests[1]!.requestId])
  await answer()
  expect(button('페이지 10개 더 불러오기')).toBeDisabled()
  await settle(release)
  expect(within(dialog()!).getByRole('alert')).toBeVisible()
  expect(button('작품 1개 추가')).toHaveFocus()
  expect(shown()).toEqual([1, 2])
  expect(checked()).toEqual([2])
  says('1페이지 불러옴 · 불러오기 멈춤')
  expect(heard).toEqual([])

  await click(user, button('페이지 10개 더 불러오기'))
  await answer(2)
  expect(requested()).toEqual(['as submitted', 2, 2, 3])
  expect(shown()).toEqual([1, 2, 3, 4])
  expect(checked()).toEqual([2, 3, 4])
  await click(user, button('작품 3개 추가'))
  const chosen = (...ids: number[]) =>
    ids.map((articleId) => ({ articleId, redownload: false }))
  expect(backend.selections).toEqual([chosen(2), chosen(2, 3, 4)])
  expect(summary()).toHaveTextContent('작품 3건을 추가했습니다.')
})

it.each([
  ['앞에서 읽은 쪽이 순서만 바뀌어 되풀이되면', [2, 1]],
  ['작품이 없는 쪽이 나오면', []],
])('%s 목록의 끝으로 보고 더 요청하지 않는다', async (_, last) => {
  const { heard, answer, requested } = await collect([[1, 2], [2, 3], last, [9]])
  await answer(4)
  expect(requested()).toEqual(['as submitted', 2, 3])
  // 일부만 겹친 쪽에서는 끝나지 않고, 겹친 작품은 한 번만 보인다.
  expect(shown()).toEqual([1, 2, 3])
  says('1~2페이지 불러옴 · 목록 끝')
  expect(screen.queryByRole('button', { name: /불러오기/ })).toBeNull()
  expect(heard).toEqual([
    '목록을 불러오는 중입니다. 작품 2개 중 2개가 선택되었습니다. 나머지 페이지를 이어서 불러옵니다.',
    '목록의 끝까지 모두 불러왔습니다. 1~2페이지, 작품 3개 중 3개가 선택되었습니다.',
  ])
})

it.each([
  ['첫 쪽부터 읽어도', undefined, ['as submitted', 2, 3, 4]],
  ['그 쪽을 먼저 읽었어도', 3, ['as submitted', 1, 2, 4]],
])('여러 쪽에서 본 작품만 모인 쪽은 %s 목록의 끝으로 보지 않는다', async (_, at, requests) => {
  const { user, answer, requested } = await collect([[1, 2], [3, 4], [1, 3], [5, 6]], { at })
  await answer()
  if (at) await click(user, button('1페이지부터 불러오기'))
  await answer(3)
  expect(requested()).toEqual(requests)
  expect(shown()).toEqual([1, 2, 3, 4, 5, 6])
  says('1~4페이지 불러옴 · 목록 끝')
})

describe('묶음으로 모으기', () => {
  const more = '페이지 2개 더 불러오기'

  it('설정한 쪽 수까지 차례로 읽고, 이어 불러오면 읽지 않은 쪽부터 읽는다', async () => {
    const { user, heard, answer, requested } = await collect([[1], [2], [3], [4]], { batch: 2 })
    expect(requested()).toEqual(['as submitted'])
    await answer()
    says('1페이지 불러옴 · 2페이지 불러오는 중...')
    expect(requested()).toEqual(['as submitted', 2])
    button('불러오기 멈추기').focus()
    await answer()
    says('1~2페이지 불러옴 · 이어서 불러올 수 있음')
    expect(requested()).toEqual(['as submitted', 2])
    expect(button(more)).toHaveFocus()
    expect(button(more)).toHaveAttribute(
      'title',
      '아직 불러오지 않은 페이지부터 최대 2개를 이어서 불러옵니다.',
    )

    await type(user, '{Enter}')
    expect(button('불러오기 멈추기')).toHaveFocus()
    await answer(2)
    expect(requested()).toEqual(['as submitted', 2, 3, 4])
    says('1~4페이지 불러옴 · 목록 끝')
    // 이어받을 버튼이 없으면 작품이 받는다.
    expect(box(1)).toHaveFocus()
    expect(heard).toEqual([
      '목록을 불러오는 중입니다. 작품 1개 중 1개가 선택되었습니다. 나머지 페이지를 이어서 불러옵니다.',
      '1~2페이지를 불러왔습니다. 작품 2개 중 2개가 선택되었습니다. 다음 페이지를 더 불러올 수 있습니다.',
      '페이지를 더 불러오는 중입니다.',
      '목록의 끝까지 모두 불러왔습니다. 1~4페이지, 작품 4개 중 4개가 선택되었습니다.',
    ])
  })

  it('한 쪽씩 읽게 했으면 첫 쪽에서 멈추고, 마지막 쪽에서는 끝난다', async () => {
    const { user, heard, answer } = await collect([[1], [2]], { batch: 1 })
    await answer()
    says('1페이지 불러옴 · 이어서 불러올 수 있음')
    expect(heard).toEqual([
      '1페이지를 불러왔습니다. 작품 1개 중 1개가 선택되었습니다. 다음 페이지를 더 불러올 수 있습니다.',
    ])
    await click(user, button('페이지 1개 더 불러오기'))
    await answer()
    says('1~2페이지 불러옴 · 목록 끝')
  })

  it('설정을 읽지 못하면 기본값인 10쪽까지 읽는다', async () => {
    const { answer, requested } = await collect(
      Array.from({ length: 11 }, (_, index) => [index + 1]),
      { batch: 3, prepare: (backend) => backend.failNext('getSettings', locked) },
    )
    await answer(10)
    expect(requested()).toHaveLength(10)
    expect(button('페이지 10개 더 불러오기')).toBeVisible()
  })

  it('더블 클릭해도 멈추기만 하고, 그 자리에 온 버튼까지 누르지 않는다', async () => {
    const { user, answer, requested } = await collect([[1], [2]])
    await answer()
    fireEvent.click(button('불러오기 멈추기'), { detail: 1 })
    fireEvent.click(button('페이지 10개 더 불러오기'), { detail: 2 })
    says('1페이지 불러옴 · 불러오기 멈춤')
    expect(requested()).toHaveLength(2)

    // 도구 줄의 버튼은 `모두 해제`와 작품 사이에서 `Tab`으로 닿는다.
    button('모두 해제').focus()
    await user.tab()
    expect(button('페이지 10개 더 불러오기')).toHaveFocus()
    await user.tab()
    expect(button('언어 확인 (1)')).toHaveFocus()
    await user.tab()
    expect(box(1)).toHaveFocus()
  })
})

describe('모으는 중의 선택', () => {
  it('쪽이 더해져도 초점과 선택을 유지하고, 모두 해제한 뒤에 온 작품은 해제된 채로 둔다', async () => {
    const { user, heard, answer } = await collect([[1, 2], [3, 4], [5], [6]])
    await answer()
    await click(user, box(2))
    await answer()
    expect(box(2)).toHaveFocus()
    expect(checked()).toEqual([1, 3, 4])

    heard.length = 0
    await click(user, button('모두 해제'))
    await answer()
    expect(checked()).toEqual([])
    for (const id of [1, 2, 3, 4, 5]) await click(user, box(id))
    // 고를 것이 남지 않아도, 앞으로 올 작품을 다시 고르게 할 수 있다.
    await click(user, button('새 작품 모두 선택'))
    expect(button('새 작품 모두 선택')).toBeDisabled()
    await answer()
    expect(checked()).toEqual([1, 2, 3, 4, 5, 6])
    expect(heard).toEqual([
      '작품 4개 중 0개 선택됨. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.',
      '작품 5개 중 5개 선택됨.',
      '목록의 끝까지 모두 불러왔습니다. 1~4페이지, 작품 6개 중 6개가 선택되었습니다.',
    ])

    await click(user, button('모두 해제'))
    expect(heard[3]).toBe('작품 6개 중 0개 선택됨.')
  })

  it('해제된 채 들어와 그사이 대기열에 있던 작품은, 나중에 고를 수 있게 되어도 해제된 채다', async () => {
    const { backend, user, answer } = await collect([[1], [2, 3], [4]])
    await answer()
    await click(user, button('모두 해제'))
    await answer()
    const job = backend.addJob({ articleId: 2, status: 'paused' })
    await settle(() => {})
    await click(user, button('새 작품 모두 선택'))
    await settle(() => backend.updateJob(job, { status: 'cancelled' }))
    expect(checked()).toEqual([1, 3])
  })

  it('배지는 그 작품이 나온 쪽을 읽은 때를 기준으로 하고, 배지를 보지 못한 작품은 다시 받지 않는다', async () => {
    const { backend, user, answer } = await collect([[1], [2, 3]])
    await answer()
    for (const articleId of [1, 2, 3]) backend.addJob({ articleId, status: 'completed' })
    // 2의 완료 기록은 다음 쪽을 읽기 전에 지워졌다.
    backend.history.delete(2)
    await settle(() => {})
    // 1쪽의 답이 온 때 이미 보낸 요청이라, 다시 보내 지금 상태로 읽는다.
    await click(user, button('불러오기 멈추기'))
    await click(user, button('페이지 10개 더 불러오기'))
    await answer()
    expect(box(1)).toHaveAccessibleDescription('언어 미확인#1이미 받은 작품')
    expect(box(2)).toHaveAccessibleDescription('언어 미확인#2')
    expect(box(3)).toHaveAccessibleDescription('언어 미확인#3이미 받은 작품')
    expect(checked()).toEqual([1, 2])
    await click(user, box(3))
    await click(user, button('작품 3개 추가'))
    expect(backend.selections).toEqual([
      [
        { articleId: 1, redownload: false },
        { articleId: 2, redownload: false },
        { articleId: 3, redownload: true },
      ],
    ])
  })
})

describe('작품이 있는 채로 막히기', () => {
  const bar = () => within(document.querySelector<HTMLElement>('.listing-page-hold')!)

  it('실패하면 이유를 알리고 모은 것을 그대로 두며, 실패한 쪽부터 다시 읽는다', async () => {
    const { backend, user, answer, requested } = await collect([[1], [2], [3]])
    await answer()
    // 2쪽의 답은 이미 정해졌으므로 3쪽부터 실패한다.
    backend.failNext('loadListing', { code: 'site_layout_changed', message: 'raw detail' })
    backend.failNext('loadListing', { code: 'network_error', message: 'raw detail' })
    await click(user, box(1))
    await answer(2)
    const alert = within(dialog()!).getByRole('alert')
    expect(alert.textContent).toBe(
      '3페이지 불러오기 실패: 목록에서 작품 정보를 읽을 수 없습니다. 사이트 구조가 바뀌었을 수 있습니다.',
    )
    says('일시적인 응답 오류가 아니라면 앱 업데이트가 필요할 수 있습니다.')
    says('site_layout_changed · raw detail')
    expect(box(1)).toHaveFocus()
    expect(checked()).toEqual([2])
    expect(button('작품 1개 추가')).toBeEnabled()

    button('3페이지부터 다시 불러오기').focus()
    await type(user, '{Enter}')
    expect(button('불러오기 멈추기')).toHaveFocus()
    await answer()
    expect(within(dialog()!).getByRole('alert')).toHaveTextContent(
      '3페이지 불러오기 실패: 네트워크 연결 문제나 시간 초과로 서버와 통신하지 못했습니다.',
    )
    expect(button('3페이지부터 다시 불러오기')).toHaveFocus()
    await type(user, '{Enter}')
    await answer()
    expect(requested()).toEqual(['as submitted', 2, 3, 3, 3])
    expect(shown()).toEqual([1, 2, 3])
    expect(checked()).toEqual([2, 3])
  })

  it('보류되면 목록을 가리지 않고 인증 창을 열 수 있으며, 풀리면 저절로 이어서 모은다', async () => {
    const { backend, user, heard, answer, requested } = await collect([[1], [2], [3], [4]])
    await answer()
    await click(user, box(1))
    heard.length = 0
    backend.setQueueHold({ kind: 'clearanceRequired', rejected: false })
    await answer()
    expect(box(1)).toHaveFocus()
    expect(shown()).toEqual([1, 2])
    expect(bar().getByRole('heading', { name: '보안 인증 필요' })).toBeVisible()
    expect(bar().getByText(/1~2페이지 불러옴 \(3페이지 대기 중\)/)).toBeVisible()
    expect(
      bar().getByText(
        '사이트에서 보안 인증을 요청해 목록을 불러오지 못하고 있습니다. 인증을 마치면 자동으로 이어서 불러옵니다.',
      ),
    ).toBeVisible()

    backend.failNext('openClearanceWindow', { code: 'internal_error', message: 'raw detail' })
    await click(user, button('인증 창 열기'))
    expect(bar().getByRole('alert')).toHaveTextContent('앱 내부 오류로 인증 창을 열지 못했습니다.')
    await type(user, '{Enter}')
    expect(backend.clearanceWindowRequests).toBe(1)
    expect(button('인증 창 앞으로 가져오기')).toHaveFocus()
    await settle(() => backend.setQueueHold(null))
    says('1~2페이지 불러옴 · 3페이지 불러오는 중...')
    expect(button('불러오기 멈추기')).toHaveFocus()
    expect(heard).toEqual([
      '보안 인증이 필요해 목록 불러오기를 보류했습니다. 인증 창을 열어 주세요.',
      '목록을 이어서 불러오는 중입니다.',
    ])
    await answer()
    expect(requested()).toEqual(['as submitted', 2, 3, 4])
    expect(shown()).toEqual([1, 2, 3])

    // 기다리는 중에도 멈출 수 있다. 끝난 것으로 읽지 않는다.
    await settle(() => backend.setQueueHold({ kind: 'networkBlocked' }))
    expect(bar().getByRole('heading', { name: '서버에 연결할 수 없음' })).toBeVisible()
    expect(button('불러오기 멈추기')).toHaveFocus()
    heard.length = 0
    await type(user, '{Enter}')
    expect(button('페이지 10개 더 불러오기')).toHaveFocus()
    expect(backend.cancelledListings).toEqual([backend.listingRequests[3]!.requestId])
    expect(heard).toEqual([
      '페이지 불러오기를 멈췄습니다. 1~3페이지, 작품 3개 중 2개가 선택되었습니다.',
    ])
  })

  it('요청 제한을 기다리면 남은 시간을 보여 주고, 그대로 추가할 수 있다', async () => {
    const { backend, user, answer } = await collect([[1], [2], [3]])
    await answer()
    backend.setRateLimit({ listings: new Date(Date.now() + 61_500).toISOString() })
    await answer()
    expect(bar().getByRole('heading', { name: '서버 요청 제한으로 대기 중' })).toBeVisible()
    expect(bar().getByText(/^약 1분( [12]초)? 후 목록을 자동으로 이어서 불러옵니다\.$/)).toBeVisible()
    expect(shown()).toEqual([1, 2])
    await click(user, button('작품 2개 추가'))
    expect(dialog()).toBeNull()
    expect(backend.cancelledListings).toEqual([backend.listingRequests[2]!.requestId])
  })
})

describe('쪽 번호가 붙은 주소', () => {
  const all = '1페이지부터 불러오기'
  const range = '페이지 범위'
  const field = (name: string) => screen.getByRole<HTMLInputElement>('textbox', { name })
  const alert = () => within(dialog()!).queryByRole('alert')

  /** 범위를 넣고 `Enter`를 누른다. */
  async function enterRange(user: UserEvent, from: string, to: string) {
    await click(user, button(range))
    await type(user, from)
    await user.tab()
    await type(user, `${to}{Enter}`)
  }

  it('그 쪽만 읽고, 첫 쪽부터 모으면 이미 읽은 쪽은 건너뛰고 묶음에도 세지 않는다', async () => {
    const { user, heard, answer, requested } = await collect([[1], [2], [3], [4], [5], [6], [7]], {
      at: 5,
      batch: 3,
    })
    await answer()
    says('5페이지만 불러옴')
    expect(requested()).toEqual(['as submitted'])
    expect(button(all)).toHaveAttribute(
      'title',
      '1페이지부터 최대 3페이지씩 불러옵니다. 이미 불러온 페이지와 작품 선택은 그대로 남습니다.',
    )
    button(all).focus()
    await type(user, '{Enter}')
    expect(button('불러오기 멈추기')).toHaveFocus()
    await answer(2)
    says('1~2, 5페이지 불러옴 · 3페이지 불러오는 중...')
    await answer()
    says('1~3, 5페이지 불러옴 · 이어서 불러올 수 있음')
    await click(user, button('페이지 3개 더 불러오기'))
    await answer(3)
    expect(requested()).toEqual(['as submitted', 1, 2, 3, 4, 6, 7])
    says('1~7페이지 불러옴 · 목록 끝')
    expect(screen.queryByRole('button', { name: all })).toBeNull()
    expect(shown()).toEqual([1, 2, 3, 4, 5, 6, 7])
    expect(heard).toEqual([
      '5페이지를 불러왔습니다. 작품 1개 중 1개가 선택되었습니다. 1페이지부터 또는 페이지 범위를 정해 더 불러올 수 있습니다.',
      '페이지를 더 불러오는 중입니다.',
      '1~3, 5페이지를 불러왔습니다. 작품 4개 중 4개가 선택되었습니다. 다음 페이지를 더 불러올 수 있습니다.',
      '페이지를 더 불러오는 중입니다.',
      '목록의 끝까지 모두 불러왔습니다. 1~7페이지, 작품 7개 중 7개가 선택되었습니다.',
    ])
  })

  it('범위를 모으다 실패하거나 멈춰도 같은 범위를 이어서 읽고, 다 읽은 범위는 요청하지 않는다', async () => {
    const { backend, user, heard, answer, requested } = await collect(
      Array.from({ length: 9 }, (_, index) => [index + 1]),
      { at: 5, batch: 2 },
    )
    await answer()
    heard.length = 0
    await enterRange(user, '4', '8')
    expect(button('불러오기 멈추기')).toHaveFocus()
    says('5페이지 불러옴 (범위 4~8) · 4페이지 불러오는 중...')
    await answer(2)
    says('4~6페이지 불러옴 (범위 4~8) · 이어서 불러올 수 있음')
    expect(button('페이지 2개 더 불러오기')).toHaveFocus()
    expect(button(all)).toBeVisible()
    expect(button(range)).toBeVisible()

    backend.failNext('loadListing', { code: 'network_error', message: 'raw detail' })
    await type(user, '{Enter}')
    await answer()
    expect(alert()).toHaveTextContent('7페이지 불러오기 실패')
    await click(user, button('7페이지부터 다시 불러오기'))
    await answer()
    await click(user, button('불러오기 멈추기'))
    says('4~7페이지 불러옴 (범위 4~8) · 불러오기 멈춤')
    // 범위에 남은 쪽은 하나뿐이다.
    await click(user, button('페이지 1개 더 불러오기'))
    await answer(2)
    says('4~8페이지 불러옴 · 지정 범위 완료')
    expect(button(all)).toHaveFocus()
    expect(requested()).toEqual(['as submitted', 4, 6, 7, 7, 8, 8])

    heard.length = 0
    await enterRange(user, '6', '7')
    expect(requested()).toHaveLength(7)
    expect(button(range)).toHaveFocus()
    says('4~8페이지 불러옴 · 지정 범위 완료')
    expect(heard).toEqual([
      '지정한 페이지 범위를 모두 불러왔습니다. 4~8페이지, 작품 5개 중 5개가 선택되었습니다.',
    ])
  })

  it('끝으로 확인된 쪽보다 뒤는 요청하지 않고, 앞쪽이 남았으면 이어서 모을 수 있다', async () => {
    const { user, answer, requested } = await collect([[1], [2], [3], [4], [5]], { at: 5 })
    await answer()
    await enterRange(user, '7', '9')
    expect(requested()).toEqual(['as submitted'])
    says('5페이지 불러옴 · 목록 끝')
    await click(user, button(all))
    await answer(5)
    expect(requested()).toEqual(['as submitted', 1, 2, 3, 4])
    says('1~5페이지 불러옴 · 목록 끝')
  })

  it('먼저 읽은 뒤쪽에 모두 있던 쪽은 되풀이로 보지 않고, 앞쪽과 같은 쪽에서 끝낸다', async () => {
    const { user, answer, requested } = await collect(
      [[1], [2], [3], [4], [4, 5], [6], [5, 4], [8]],
      { at: 5 },
    )
    await answer()
    await click(user, button(all))
    await answer(8)
    expect(requested()).toEqual(['as submitted', 1, 2, 3, 4, 6, 7])
    says('1~6페이지 불러옴 · 목록 끝')
  })

  it('앞쪽에 다시 나온 작품은 자리만 옮기고, 선택과 배지와 초점은 그대로 둔다', async () => {
    const { backend, user, answer } = await collect([[1, 53, 52, 51], [2], [51, 52, 53, 54]], {
      at: 3,
      prepare: ({ history }) =>
        history.set(53, {
          articleId: 53,
          title: '',
          completedAt: '2026-12-28T12:30:00Z',
          outputFolder: null,
          outputArchive: null,
        }),
    })
    await answer()
    await click(user, box(52))
    await click(user, box(53))
    await click(user, box(51))
    await click(user, box(51))
    // 앞쪽을 읽기 전에 완료 기록이 바뀌어도, 처음 본 배지로 판정한다.
    backend.history.delete(53)
    button(all).focus()
    await type(user, '{Enter}')
    box(51).focus()
    await answer()
    expect(shown()).toEqual([1, 53, 52, 51, 54])
    expect(checked()).toEqual([1, 53, 51, 54])
    expect(box(51)).toHaveFocus()
    expect(box(53)).toHaveAccessibleDescription('언어 미확인#53이미 받은 작품다시 받기')
    await click(user, button('작품 4개 추가'))
    expect(backend.selections[0]).toEqual([
      { articleId: 1, redownload: false },
      { articleId: 53, redownload: true },
      { articleId: 51, redownload: false },
      { articleId: 54, redownload: false },
    ])
  })

  it('그 쪽에 작품이 없어도 앞쪽부터 모을 수 있고, 빈 쪽에서 끝난다', async () => {
    const { user, heard, answer, requested } = await collect([[1], [2], []], { at: 3 })
    await answer()
    says('3페이지에 작품 없음')
    expect(button('닫기', 1)).toHaveFocus()
    expect(button(range)).toBeVisible()
    await click(user, button(all))
    says('목록을 불러오는 중...')
    expect(dialog()).toHaveFocus()
    await answer()
    expect(box(1)).toHaveFocus()
    await answer()
    expect(requested()).toEqual(['as submitted', 1, 2])
    says('1~2페이지 불러옴 · 목록 끝')
    expect(heard).toEqual([
      '표시할 작품이 없습니다.',
      '페이지를 더 불러오는 중입니다.',
      '목록을 불러오는 중입니다. 작품 1개 중 1개가 선택되었습니다. 나머지 페이지를 이어서 불러옵니다.',
      '목록의 끝까지 모두 불러왔습니다. 1~2페이지, 작품 2개 중 2개가 선택되었습니다.',
    ])
  })

  it.each([0, 'abc'])('번호를 쓸 수 없는 주소(%s)는 그 쪽만 읽고 더 모으지 않는다', async (at) => {
    const { heard, answer } = await collect([[1], [2]], { at })
    await answer()
    expect(shown()).toEqual([1])
    expect(document.querySelector('.listing-collection-bar')).toBeNull()
    expect(heard).toEqual(['목록을 불러왔습니다. 작품 1개 중 1개가 선택되었습니다.'])
  })

  it.each([
    ['', '9', '시작 페이지와 끝 페이지를 모두 입력해 주세요.', '시작 페이지'],
    ['5', '', '시작 페이지와 끝 페이지를 모두 입력해 주세요.', '끝 페이지'],
    ['0', '9', '페이지 번호는 1 이상의 숫자로 입력해 주세요.', '시작 페이지'],
    ['5', '6.5', '페이지 번호는 1 이상의 숫자로 입력해 주세요.', '끝 페이지'],
    ['5', '-6', '페이지 번호는 1 이상의 숫자로 입력해 주세요.', '끝 페이지'],
    ['6', '5', '시작 페이지는 끝 페이지보다 클 수 없습니다.', '시작 페이지'],
    [
      '9007199254740993',
      '9007199254740992',
      '시작 페이지는 끝 페이지보다 클 수 없습니다.',
      '시작 페이지',
    ],
  ])('범위 "%s"~"%s"는 오류를 보여 주고 요청하지 않는다', async (from, to, message, wrong) => {
    const { user, answer, requested } = await collect([[1], [2], [3]], { at: 2 })
    await answer()
    await click(user, button(range))
    await user.clear(field('시작 페이지'))
    if (from) await user.type(field('시작 페이지'), from)
    if (to) await user.type(field('끝 페이지'), to)
    expect(alert()).toBeNull()
    await click(user, button('불러오기'))
    expect(alert()).toHaveTextContent(message)
    expect(field(wrong)).toHaveFocus()
    expect(field(wrong)).toBeInvalid()
    expect(field(wrong)).toHaveAccessibleDescription(message)
    expect(requested()).toHaveLength(1)
    await type(user, '7')
    expect(alert()).toBeNull()
    expect(field(wrong)).toBeValid()
  })

  it('범위 입력은 지금 쪽 번호를 골라 둔 채 열리고, 어디서든 Escape로 그것만 닫힌다', async () => {
    const { user, answer, requested } = await collect([[1], [2], [3]], { at: 2 })
    await answer()
    button(range).focus()
    await type(user, '{Enter}')
    const start = field('시작 페이지')
    expect(start).toHaveFocus()
    expect(start).toHaveValue('2')
    expect([start.selectionStart, start.selectionEnd]).toEqual([0, 1])

    // 입력을 연 `Enter`를 계속 누르고 있거나 한글을 조합하는 중이면 아무 일도 없다.
    fireEvent.keyDown(start, { key: 'Enter', repeat: true })
    fireEvent.keyDown(start, { key: 'Enter', isComposing: true })
    expect(alert()).toBeNull()
    fireEvent.keyDown(start, { key: 'Escape', isComposing: true })
    expect(start).toBeVisible()

    await type(user, '{Escape}')
    expect(button(range)).toHaveFocus()
    await click(user, button(range))
    box(2).focus()
    await type(user, '{Escape}')
    expect(button(range)).toHaveFocus()
    await click(user, button(range))
    await click(user, button('취소'))
    expect(button(range)).toHaveFocus()
    expect(requested()).toHaveLength(1)
    await type(user, '{Escape}')
    expect(dialog()).toBeNull()
  })

  it('끝 번호가 아주 커도 목록의 끝까지만 읽는다', async () => {
    const { user, answer, requested } = await collect([[1], [2], [3], [4]], { at: 2 })
    await answer()
    await enterRange(user, '2', '9'.repeat(30))
    await answer(3)
    expect(requested()).toEqual(['as submitted', 3, 4])
    says('2~4페이지 불러옴 · 목록 끝')
    expect(button(all)).toHaveFocus()
  })

  it('셸이 받을 수 있는 가장 큰 번호를 넘는 쪽은 요청하지 않는다', async () => {
    const { user, answer, requested } = await collect([[1], [2], [3]], { at: 2 })
    await answer()
    await enterRange(user, '4294967296', '9007199254740993')
    await answer(2)
    expect(requested()).toEqual(['as submitted', 4294967295])
  })
})

it('도구 줄이 길어져 목록에 남는 높이가 모자라면 함께 스크롤하고, 보던 위치를 지킨다', async () => {
  const outer = () => document.querySelector('.listing-scroll')!
  const body = () => document.querySelector('.listing-body')!
  const { backend, user, answer } = await collect([[1, 2, 3], [4]], { batch: 1 })
  await answer()
  // jsdom에는 배치가 없으므로 흉내 낸다. 보이는 영역은 500이고, 도구 줄은 보통 100이다.
  let barsHeight = 100
  vi.spyOn(Element.prototype, 'clientHeight', 'get').mockReturnValue(500)
  vi.spyOn(Element.prototype, 'scrollHeight', 'get').mockReturnValue(10_000)
  vi.spyOn(HTMLElement.prototype, 'offsetHeight', 'get').mockImplementation(() => barsHeight)
  await click(user, button('페이지 1개 더 불러오기'))
  body().scrollTop = 50
  await settle(() => {
    barsHeight = 400
    backend.setQueueHold({ kind: 'networkBlocked' })
  })
  expect(outer().scrollTop).toBe(350)
  await settle(() => {
    barsHeight = 100
    backend.setQueueHold(null)
  })
  expect(body().scrollTop).toBe(50)
})

describe.each([
  ['보통 창', false],
  ['도구 줄까지 스크롤되는 낮은 창', true],
])('%s에서 보던 위치', (_, isLow) => {
  const ids = (first: number) => Array.from({ length: 10 }, (_, index) => first + index)
  const outer = () => document.querySelector('.listing-scroll')!
  const body = () => document.querySelector('.listing-body')!
  const scroller = () => (isLow ? outer() : body())
  const topOf = (id: number) => box(id).closest('li')!.getBoundingClientRect().top

  /**
   * jsdom에는 배치가 없으므로 흉내 낸다. 도구 줄과 작품은 높이가 모두 100이고, 보이는 영역은
   * 500까지다. 초점을 받은 요소는 브라우저처럼 보이는 곳까지 스크롤된다.
   */
  function layOut() {
    vi.spyOn(Element.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: Element,
    ) {
      const list = 100 - scroller().scrollTop
      const row = this.closest('li')
      if (row) return new DOMRect(0, list + 100 * [...row.parentElement!.children].indexOf(row), 1, 100)
      if (this === outer()) return new DOMRect(0, 0, 1, 500)
      if (this === body()) return isLow ? new DOMRect(0, list, 1, 10_000) : new DOMRect(0, 100, 1, 400)
      return new DOMRect(0, isLow ? list - 100 : 0, 1, 100)
    })
    const focus = HTMLElement.prototype.focus
    vi.spyOn(HTMLElement.prototype, 'focus').mockImplementation(function (
      this: HTMLElement,
      options,
    ) {
      focus.call(this, options)
      if (options?.preventScroll || !scroller().contains(this)) return
      const { top, bottom } = (this.closest('li') ?? this).getBoundingClientRect()
      const start = isLow ? 0 : 100
      if (top < start) scroller().scrollTop += top - start
      else if (bottom > 500) scroller().scrollTop += bottom - 500
    })
  }

  it('앞쪽의 작품이 끼어들어도 그대로다', async () => {
    const { user, answer } = await collect([ids(1), ids(11), ids(21)], { at: 3 })
    await answer()
    layOut()
    await click(user, button('1페이지부터 불러오기'))
    scroller().scrollTop = 530
    const top = topOf(26)
    await answer()
    expect(shown()).toHaveLength(20)
    expect(topOf(26)).toBe(top)
    await answer()
    expect(shown()).toHaveLength(30)
    expect(topOf(26)).toBe(top)
  })

  it('위의 작품이나 초점을 가진 작품이 다른 언어로 밝혀져 숨어도 그대로다', async () => {
    const { backend, user, answer } = await collect([ids(1)])
    await answer()
    const find = (id: number, code: string) =>
      settle(() => backend.answerLanguage(id, { kind: 'mapped', name: code, code }))
    await click(user, button('언어 확인 (10)'))
    await find(1, 'ko')
    await click(user, button('한국어 1개'))
    layOut()
    box(3).focus()
    scroller().scrollTop = 430
    const top = topOf(6)
    await find(2, 'ja')
    expect(topOf(6)).toBe(top)
    expect(box(3)).toHaveFocus()
    await find(3, 'ja')
    expect(screen.queryByRole('checkbox', { name: '작품 3' })).toBeNull()
    expect(topOf(6)).toBe(top)
    expect(box(4)).toHaveFocus()
  })

  type Answer = Awaited<ReturnType<typeof collect>>['answer']
  const blocked = { kind: 'networkBlocked' } as const
  const stop = () => button('불러오기 멈추기')
  it.each<{
    name: string
    pages?: number
    /** 초점을 둘 곳. */
    from?: () => HTMLElement
    /** 쪽을 요청하기 전에 할 일. */
    before?(backend: MemoryBackend): void
    change(backend: MemoryBackend, answer: Answer): Promise<void>
    to: () => HTMLElement
  }>([
    { name: '목록이 끝나', change: (_, answer) => answer(), to: () => box(1) },
    {
      name: '묶음이 쉬어',
      pages: 3,
      change: (_, answer) => answer(),
      to: () => button('페이지 1개 더 불러오기'),
    },
    {
      name: '쪽을 읽지 못해',
      before: (backend) => backend.failNext('loadListing', locked),
      change: (_, answer) => answer(),
      to: () => button('2페이지부터 다시 불러오기'),
    },
    {
      name: '보류되어',
      change: (backend) => settle(() => backend.setQueueHold(blocked)),
      to: stop,
    },
    {
      name: '보류가 풀려',
      before: (backend) => backend.setQueueHold(blocked),
      change: (backend) => settle(() => backend.setQueueHold(null)),
      to: stop,
    },
    {
      name: '초점을 가진 작품이 대기열에 있는 것으로 확인되어',
      from: () => box(2),
      before(backend) {
        backend.holdEvents()
        backend.addJob({ articleId: 2, status: 'paused' })
      },
      change: (_, answer) => answer(),
      to: () => box(3),
    },
  ])('$name 초점이 옮겨 가도 그대로다', async ({ pages = 2, from = stop, before, change, to }) => {
    const { backend, user, answer } = await collect([ids(1), ids(11), ids(21)].slice(0, pages), {
      batch: 1,
    })
    await answer()
    layOut()
    await settle(() => before?.(backend))
    await click(user, button('페이지 1개 더 불러오기'))
    from().focus()
    scroller().scrollTop = 530
    const top = topOf(6)
    await change(backend, answer)
    expect(to()).toHaveFocus()
    expect(topOf(6)).toBe(top)
  })

  it('사용자가 멈추면 이어받은 버튼이 보이게 한다', async () => {
    const { user, answer } = await collect([ids(1), ids(11)])
    await answer()
    layOut()
    stop().focus()
    scroller().scrollTop = 530
    await type(user, '{Enter}')
    expect(button('페이지 10개 더 불러오기')).toHaveFocus()
    expect(scroller().scrollTop).toBe(isLow ? 0 : 530)
  })
})
