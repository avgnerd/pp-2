import { fireEvent, screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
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

/** 쪽마다 `pages`의 작품이 나오는 목록. 답은 `answer`를 부를 때마다 한 쪽씩 온다. */
async function collect(
  pages: number[][],
  { batch = 10, urls = [url], prepare }: Options = {},
) {
  const backend = new MemoryBackend({
    listings: [
      { kind: 'search', url },
      { kind: 'rank', url: other },
    ],
  })
  backend.settings = { ...backend.settings, listingBatchPages: batch }
  const [first = [], ...later] = pages.map(articles)
  backend.pages.set(url, first)
  backend.laterPages.set(url, later)
  prepare?.(backend)
  let release = backend.hold('loadListing')
  const user = await start(backend)
  const heard = listen()
  await click(user, urlInput())
  await user.paste(urls.join('\n'))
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
  ['앞에서 읽은 쪽이 되풀이되면', [3, 1]],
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
    expect(box(1)).toHaveAccessibleDescription('알 수 없음#1이미 받은 작품')
    expect(box(2)).toHaveAccessibleDescription('알 수 없음#2')
    expect(box(3)).toHaveAccessibleDescription('알 수 없음#3이미 받은 작품')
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
