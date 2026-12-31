import { fireEvent, screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import type { EngineError, Language, ListingKind } from './backend'
import {
  button,
  click,
  listen,
  popover,
  rows,
  settingsButton,
  settle,
  start,
  summary,
  type,
  urlInput,
} from './test/app'
import { exampleCover, MemoryBackend, metadata } from './test/memoryBackend'
import { scrollToRows } from './test/viewport'

const site = 'https://hentaipaw.com'
const first = `${site}/artists/12?page=2`
const second = `${site}/articles/search?keyword=a%20b&type=title&t=1`
const third = `${site}/rank?t=week`
const article = (id: number) => `${site}/articles/${id}`

const ja: Language = { kind: 'mapped', name: 'Japanese', code: 'ja' }
const missing: Language = { kind: 'missing' }
const locked: EngineError = { code: 'storage_error', message: 'database is locked' }

/** 세 목록에 각각 작품 11~14, 21~22, 31이 나오는 사이트. */
function site3() {
  const backend = new MemoryBackend({
    listings: [
      { kind: 'artist', url: first },
      { kind: 'search', url: second },
      { kind: 'rank', url: third },
    ],
  })
  const page = (...ids: number[]) =>
    ids.map((articleId) => ({ articleId, title: `작품 ${articleId}`, language: ja }))
  backend.pages.set(first, page(14, 11, 13, 12))
  backend.pages.set(second, page(21, 22))
  backend.pages.set(third, page(31))
  return backend
}

function remember(backend: MemoryBackend, ...ids: number[]) {
  for (const articleId of ids) {
    backend.history.set(articleId, {
      articleId,
      title: `작품 ${articleId}`,
      completedAt: '2026-12-28T12:30:00Z',
      outputFolder: `C:\\Out\\${articleId}`,
      outputArchive: null,
    })
  }
}

async function submit(backend: MemoryBackend, ...lines: string[]) {
  const user = await start(backend)
  const heard = listen()
  await click(user, urlInput())
  await user.paste(lines.join('\n'))
  await type(user, '{Enter}')
  return { user, heard }
}

// jsdom에는 배치가 없어, 설명을 이루는 조각 사이의 공백이 나오지 않는다.
const dialog = () => screen.queryByRole('dialog', { name: /^목록 선택/ })
const inDialog = () => within(dialog()!)
const box = (id: number) => screen.getByRole<HTMLInputElement>('checkbox', { name: `작품 ${id}` })
/** 목록에 나온 순서대로, 선택된 작품의 번호. */
const checked = () =>
  inDialog()
    .getAllByRole<HTMLInputElement>('checkbox')
    .filter((item) => item.checked)
    .map((item) => Number(item.id.split('-').at(-1)))
const queued = (backend: MemoryBackend) => backend.snapshot().jobs.map((job) => job.articleId)
const escape = (init = {}) =>
  settle(() => void fireEvent.keyDown(document.activeElement!, { key: 'Escape', ...init }))

describe('작품 고르기', () => {
  it('작품마다 표지, 제목, 언어, 배지를 보여 주고, 새 작품만 선택한 채로 시작한다', async () => {
    const backend = site3()
    backend.pages.get(first)![2]!.language = missing
    remember(backend, 11)
    backend.addJob({ articleId: 14, status: 'paused' })
    const { heard } = await submit(backend, first)
    await settle(() => scrollToRows(0, 3))

    expect(dialog()).toHaveAccessibleName('목록 선택')
    expect(dialog()).toHaveAccessibleDescription(`작가${first}`)
    expect(backend.listingRequests.map(({ url }) => url)).toEqual([first])
    const items = within(screen.getByRole('list', { name: '목록의 작품' })).getAllByRole('listitem')
    expect(items.map((item) => item.textContent)).toEqual([
      '작품 14일본어#14다운로드 작업에 있음',
      '작품 11일본어#11이미 받은 작품',
      '작품 13알 수 없음#13',
      '작품 12일본어#12',
    ])
    expect(items.map((item) => item.querySelector('img')?.getAttribute('src'))).toEqual(
      [14, 11, 13, 12].map((id) => exampleCover(id)),
    )
    expect(screen.getByText('작품 13')).not.toHaveAttribute('lang')
    expect(screen.getByText('작품 12')).toHaveAttribute('lang', 'ja')
    expect(checked()).toEqual([13, 12])
    expect(box(14)).toBeDisabled()
    expect(box(11)).toBeEnabled()
    expect(box(11)).toHaveFocus()
    expect(inDialog().getByText('작품 4개 중 2개 선택')).toBeVisible()
    expect(heard).toEqual([
      '2페이지를 불러왔습니다. 작품 4개 중 2개가 선택되었습니다. 1페이지부터 또는 페이지 범위를 정해 더 불러올 수 있습니다.',
    ])
    expect(document.getElementById('article-url-input')).toHaveValue('')
  })

  it('고른 것을 목록 순서로 추가하고, 이미 받은 작품을 다시 고르면 알린 뒤 다시 받는다', async () => {
    const backend = site3()
    remember(backend, 11, 12)
    const { user } = await submit(backend, first)
    await click(user, box(14))
    await click(user, box(14))
    await click(user, box(11))
    expect(box(11)).toHaveAccessibleDescription('일본어#11이미 받은 작품다시 받기')
    expect(dialog()).toHaveTextContent('작품 4개 중 3개 선택 (다시 받기 1개)')
    expect(button('작품 3개 추가')).toHaveAccessibleDescription(
      '이미 받은 작품 1개를 지금 설정으로 다시 받습니다. 새 파일을 모두 받아 확인한 뒤 같은 위치의 기존 파일과 바꾸며, 실패하거나 취소해도 기존 파일은 그대로 남습니다.',
    )

    await click(user, button('작품 3개 추가'))
    expect(backend.selections).toEqual([
      [
        { articleId: 14, redownload: false },
        { articleId: 11, redownload: true },
        { articleId: 13, redownload: false },
      ],
    ])
    expect(queued(backend)).toEqual([14, 11, 13])
    expect(dialog()).toBeNull()
    expect(rows()).toHaveLength(3)
    expect(summary()).toHaveTextContent('작품 3건을 추가했습니다.')
    expect(urlInput()).toHaveFocus()
  })

  it('새 작품만 한꺼번에 고르고, 모두 해제한다', async () => {
    const backend = site3()
    remember(backend, 11, 12)
    backend.addJob({ articleId: 14, status: 'paused' })
    const { user, heard } = await submit(backend, first)
    expect(button('새 작품 모두 선택')).toBeDisabled()
    await click(user, box(11))
    await click(user, box(13))
    heard.length = 0
    await click(user, button('새 작품 모두 선택'))
    expect(checked()).toEqual([11, 13])
    // 누른 버튼을 더 쓸 수 없으므로 초점을 목록이 받는다.
    expect(box(13)).toHaveFocus()
    await click(user, button('모두 해제'))
    expect(checked()).toEqual([])
    expect(button('모두 해제')).toBeDisabled()
    expect(button('선택한 작품 추가')).toBeDisabled()
    expect(heard).toEqual([
      '작품 4개 중 2개 선택됨.',
      '작품 4개 중 0개 선택됨. 이후 불러오는 작품도 선택하지 않은 상태로 들어옵니다.',
    ])
  })

  it('목록 전체가 Tab 정류장 하나이고, 화살표로 고를 수 있는 작품만 지나간다', async () => {
    const backend = site3()
    const blocker = backend.addJob({ articleId: 11, status: 'paused' })
    const { user } = await submit(backend, first)
    expect(box(14)).toHaveFocus()
    await user.keyboard('{ArrowUp}{ArrowDown}')
    expect(box(13)).toHaveFocus()
    await user.keyboard('{End}{ArrowDown}')
    expect(box(12)).toHaveFocus()
    await user.keyboard('{Home}{ArrowDown} ')
    expect(checked()).toEqual([14, 12])
    await user.keyboard('{Enter}')
    expect(backend.selections).toEqual([])
    fireEvent.keyDown(box(13), { key: 'ArrowDown', isComposing: true })
    expect(box(13)).toHaveFocus()

    await user.tab()
    expect(button('닫기', 1)).toHaveFocus()
    await user.tab()
    await user.tab()
    expect(button('닫기', 0)).toHaveFocus()
    await user.tab({ shift: true })
    expect(button('작품 2개 추가')).toHaveFocus()
    await user.tab({ shift: true })
    await user.tab({ shift: true })
    expect(box(13)).toHaveFocus()

    // 초점이 있던 작품을 고를 수 없게 되면 가까운 다음 작품이 받는다.
    await settle(() => void backend.addJob({ articleId: 13, status: 'paused' }))
    expect(box(12)).toHaveFocus()
    await settle(() => backend.updateJob(blocker, { status: 'cancelled' }))
    // 처음부터 작업이 있던 작품은 고를 수 있게 되어도 선택되지 않는다.
    expect(box(11)).toBeEnabled()
    expect(checked()).toEqual([14, 12])
  })

  it('작업 소식이 늦어도 엔진이 알려 준 대로 배지를 붙이고, 작업이 끝나면 뗀다', async () => {
    const backend = site3()
    backend.setQueueHold({ kind: 'networkBlocked' })
    await submit(backend, first)
    const release = backend.holdEvents()
    const paused = backend.addJob({ articleId: 14, status: 'paused' })
    backend.addJob({ articleId: 13, status: 'completed' })
    backend.history.clear()
    await settle(() => backend.setQueueHold(null))
    expect(box(14)).toBeDisabled()
    expect(box(14)).toHaveAccessibleDescription('일본어#14다운로드 작업에 있음')
    // 완료 기록을 지웠으면, 완료된 작업이 남아 있어도 새 작품이다.
    expect(box(13)).toHaveAccessibleDescription('일본어#13')

    await settle(release)
    expect(box(14)).toBeDisabled()
    await settle(() => backend.updateJob(paused, { status: 'cancelled' }))
    expect(box(14)).toBeEnabled()
    expect(box(14)).toHaveAccessibleDescription('일본어#14')
  })

  it('열린 사이 표지와 배지가 바뀌어도 고른 것을 유지하고, 다시 받겠다고 하지 않은 것은 다시 받지 않는다', async () => {
    const backend = site3()
    const release = backend.hold('getCover')
    const { user } = await submit(backend, first)
    await settle(() => scrollToRows(0, 3))
    await click(user, box(14))
    const running = backend.addJob({ articleId: 11 })
    const other = backend.addJob({ articleId: 13 })
    await settle(release)
    expect(box(11)).toBeDisabled()
    expect(checked()).toEqual([12])

    await settle(() => backend.updateJob(running, { status: 'completed' }))
    await settle(() => backend.updateJob(other, { status: 'completed' }))
    expect(checked()).toEqual([11, 13, 12])
    expect(box(11)).toHaveAccessibleDescription('일본어#11이미 받은 작품')

    // 배지를 보고 다시 고른 것만 다시 받는다.
    await click(user, box(13))
    await click(user, box(13))
    await click(user, button('작품 3개 추가'))
    expect(backend.selections[0]).toEqual([
      { articleId: 11, redownload: false },
      { articleId: 13, redownload: true },
      { articleId: 12, redownload: false },
    ])
    expect(summary()).toHaveTextContent('작품 2건을 추가했습니다. 중복 1건은 건너뛰었습니다.')
  })
})

describe('추가', () => {
  it.each([
    [[14], [], '작품 3건을 추가했습니다. 중복 1건은 건너뛰었습니다.'],
    [[14, 11, 12, 13], [], '이미 대기·진행·일시정지 중인 작품 4건은 중복으로 건너뛰었습니다.'],
    [[], [14, 11, 12, 13], '이미 받은 작품 4건은 건너뛰었습니다.'],
    [[14, 11], [12, 13], '중복 4건은 건너뛰었습니다.'],
  ])(
    '화면이 모르는 사이 작업이 생기거나(%j) 완료된(%j) 것은 건너뛰고 건수로 알린다',
    async (active, completed, expected) => {
      const backend = site3()
      const { user, heard } = await submit(backend, first)
      backend.holdEvents()
      for (const articleId of active) backend.addJob({ articleId, status: 'paused' })
      remember(backend, ...completed)
      heard.length = 0
      await click(user, button('작품 4개 추가'))
      expect(summary()).toHaveTextContent(expected)
      expect(heard).toEqual([expected])
      expect(new Set(queued(backend)).size).toBe(queued(backend).length)
    },
  )

  it('고른 뒤 대기열에 들어가 선택에서 빠진 작품도 건수로 알린다', async () => {
    const backend = site3()
    backend.addJob({ articleId: 14, status: 'paused' })
    const { user } = await submit(backend, first)
    await click(user, box(13))
    await settle(() => {
      for (const articleId of [11, 13]) backend.addJob({ articleId, status: 'paused' })
    })
    expect(inDialog().getByText('작품 4개 중 1개 선택')).toBeVisible()
    await click(user, button('작품 1개 추가'))
    expect(summary()).toHaveTextContent('작품 1건을 추가했습니다. 중복 1건은 건너뛰었습니다.')
  })

  it('선택에서 빠진 작품은 그 작업이 모르는 사이 끝났어도 추가하지 않고, 건수로 한 번만 알린다', async () => {
    const backend = site3()
    const failed = backend.addJob({ articleId: 14, status: 'failed' })
    const { user } = await submit(backend, first, second)
    await settle(() => backend.updateJob(failed, { status: 'paused' }))
    backend.failNext('addListingSelection', locked)
    await click(user, button('작품 3개 추가'))
    expect(inDialog().getByRole('alert')).toBeVisible()

    await settle(() => void backend.addJob({ articleId: 11, status: 'paused' }))
    const release = backend.holdEvents()
    backend.updateJob(failed, { status: 'failed' })
    await click(user, button('작품 2개 추가'))
    expect(queued(backend)).toEqual([14, 11, 13, 12])
    await settle(release)
    await click(user, button('작품 2개 추가'))
    expect(summary()).toHaveTextContent('작품 4건을 추가했습니다. 중복 2건은 건너뛰었습니다.')
  })

  it('답보다 작업 소식이 먼저 와도 누를 때의 모습 그대로이고, 닫거나 바꾸거나 다시 누를 수 없다', async () => {
    const backend = site3()
    remember(backend, 11)
    const { user } = await submit(backend, first, second)
    await click(user, box(11))
    const release = backend.hold('addListingSelection')
    await click(user, button('작품 4개 추가'))
    expect(queued(backend)).toHaveLength(4)
    expect(checked()).toEqual([14, 11, 13, 12])
    expect(dialog()).toHaveTextContent('작품 4개 중 4개 선택 (다시 받기 1개)')
    expect(dialog()).toHaveTextContent('이미 받은 작품 1개를 지금 설정으로 다시 받습니다.')
    const pending = button('추가 중...')
    expect(pending).toHaveFocus()
    expect(pending).toHaveAttribute('aria-disabled', 'true')
    expect(pending).toHaveAttribute('aria-busy', 'true')
    for (const name of ['닫기', '이 목록 건너뛰기', '남은 목록 모두 닫기', '모두 해제']) {
      expect(button(name)).toBeDisabled()
    }
    expect(box(14)).toBeDisabled()
    await type(user, '{Enter}{Escape}')
    await click(user, dialog()!.parentElement!)
    expect(dialog()).toHaveAccessibleName('목록 선택 (1 / 2)')
    expect(backend.selections).toHaveLength(1)
    await settle(release)
    expect(dialog()).toHaveAccessibleName('목록 선택 (2 / 2)')
    expect(button('닫기', 1)).toBeEnabled()
  })

  it.each([
    [
      locked,
      '선택한 작품을 추가하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
    ],
    [{ code: 'new_code', message: '' }, '알 수 없는 오류로 선택한 작품을 추가하지 못했습니다.'],
    ['IPC gone', '다운로더 서비스가 응답하지 않습니다.'],
  ])('거부되면 창과 선택을 그대로 두고, 다시 추가할 수 있다: %o', async (reason, message) => {
    const backend = site3()
    remember(backend, 11)
    const { user } = await submit(backend, first)
    await click(user, box(11))
    await click(user, box(13))
    backend.failNext('addListingSelection', reason)
    await click(user, button('작품 3개 추가'))
    expect(inDialog().getByRole('alert')).toHaveTextContent(message)
    expect(checked()).toEqual([14, 11, 12])
    expect(button('작품 3개 추가')).toHaveFocus()
    expect(backend.snapshot().jobs).toEqual([])

    await click(user, button('오류 닫기'))
    expect(screen.queryByRole('alert')).toBeNull()
    expect(button('작품 3개 추가')).toHaveFocus()
    await type(user, '{Enter}')
    expect(backend.selections[1]).toEqual(backend.selections[0])
    expect(queued(backend)).toEqual([14, 11, 12])
    expect(dialog()).toBeNull()
  })

  it('기다리는 동안 온 작업 소식은 거부된 뒤에 배지로 보여 준다', async () => {
    const backend = site3()
    const { user } = await submit(backend, first)
    const release = backend.hold('addListingSelection')
    backend.failNext('addListingSelection', locked)
    await click(user, button('작품 4개 추가'))
    await settle(() => void backend.addJob({ articleId: 14, status: 'paused' }))
    expect(checked()).toEqual([14, 11, 13, 12])
    await settle(release)
    expect(inDialog().getByRole('alert')).toBeVisible()
    expect(box(14)).toHaveAccessibleDescription('일본어#14다운로드 작업에 있음')
    expect(checked()).toEqual([11, 13, 12])
  })
})

describe('읽기 실패와 보류', () => {
  it('결과가 없으면 그렇다고 알리고, 닫으면 추가한 것이 없다고 알린다', async () => {
    const backend = site3()
    backend.pages.set(first, [])
    const { user, heard } = await submit(backend, first)
    expect(inDialog().getByText('표시할 작품이 없습니다')).toBeVisible()
    expect(
      inDialog().getByText('이 목록에 해당하는 작품이 없거나, 범위를 벗어난 페이지일 수 있습니다.'),
    ).toBeVisible()
    expect(screen.queryByRole('button', { name: /추가$/ })).toBeNull()
    expect(button('닫기', 1)).toHaveFocus()
    await type(user, '{Enter}')
    expect(summary()).toHaveTextContent('목록에서 추가한 작품이 없습니다.')
    expect(heard).toEqual(['표시할 작품이 없습니다.', '목록에서 추가한 작품이 없습니다.'])
  })

  const layoutHint = '일시적인 응답 오류가 아니라면 앱 업데이트가 필요할 수 있습니다.'
  it.each([
    [
      { code: 'site_layout_changed' },
      '목록에서 작품 정보를 읽을 수 없습니다. 사이트 구조가 바뀌었을 수 있습니다.',
    ],
    [{ code: 'not_found' }, '목록을 찾을 수 없습니다. 삭제되었거나 잘못된 주소일 수 있습니다.'],
    [
      { code: 'rate_limited', retryAfterSeconds: 30 },
      '서버 요청 제한으로 목록을 불러오지 못했습니다. 약 30초 후 다시 시도해 주세요.',
    ],
    [
      { code: 'rate_limited', retryAfterSeconds: 125 },
      '서버 요청 제한으로 목록을 불러오지 못했습니다. 약 2분 5초 후 다시 시도해 주세요.',
    ],
    [
      { code: 'rate_limited' },
      '서버 요청 제한으로 목록을 불러오지 못했습니다. 잠시 후 다시 시도해 주세요.',
    ],
    [{ code: 'http_error', status: 502 }, '서버가 오류로 응답했습니다. (HTTP 502)'],
    [{ code: 'internal_error' }, '앱 내부 오류로 목록을 불러오지 못했습니다.'],
    [{ code: 'challenge_required' }, '알 수 없는 오류로 목록을 불러오지 못했습니다.'],
  ])('%j: 이유를 알리고 다시 시도한다', async (error, message) => {
    const backend = site3()
    backend.failNext('loadListing', { message: 'raw detail', ...error })
    const { user } = await submit(backend, first)
    expect(inDialog().getByRole('alert')).toHaveTextContent(message)
    expect(inDialog().getByText(`${error.code} · raw detail`)).toBeVisible()
    expect(inDialog().queryByText(layoutHint) !== null).toBe(error.code === 'site_layout_changed')
    expect(button('다시 시도')).toHaveFocus()
    await type(user, '{Enter}')
    expect(checked()).toEqual([14, 11, 13, 12])
    expect(box(14)).toHaveFocus()
  })

  it('작업이 없어도 읽던 창에서 인증 창을 열고, 보류가 풀리면 저절로 이어서 읽는다', async () => {
    const backend = site3()
    backend.setQueueHold({ kind: 'clearanceRequired', rejected: false })
    const { user, heard } = await submit(backend, first)
    expect(document.getElementById('queue-hold-banner')).toBeNull()
    const expectBox = (title: string, body: string) => {
      expect(inDialog().getByRole('heading', { name: title })).toBeVisible()
      expect(inDialog().getByText(body)).toBeVisible()
    }
    expectBox(
      '보안 인증 필요',
      '사이트에서 보안 인증을 요청해 목록을 불러오지 못하고 있습니다. 인증을 마치면 자동으로 이어서 불러옵니다.',
    )
    expect(button('인증 창 열기')).toHaveFocus()

    const refusal = { code: 'internal_error', message: 'raw detail' }
    backend.failNext('openClearanceWindow', refusal)
    await type(user, '{Enter}')
    expect(inDialog().getByRole('alert')).toHaveTextContent(
      '앱 내부 오류로 인증 창을 열지 못했습니다.',
    )
    expect(button('인증 창 열기')).toHaveFocus()

    await type(user, '{Enter}')
    expect(backend.clearanceWindowRequests).toBe(1)
    expect(screen.queryByRole('alert')).toBeNull()
    expectBox(
      '보안 인증 진행 중',
      '열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 목록을 자동으로 이어서 불러옵니다.',
    )
    expect(button('인증 창 앞으로 가져오기')).toHaveFocus()
    await settle(() => backend.setClearance('checking'))
    expectBox(
      '보안 인증 확인 중',
      '보안 인증 결과를 확인하는 중입니다. 통과하면 목록을 자동으로 이어서 불러옵니다.',
    )
    await settle(() =>
      backend.setClearance('failed', { code: 'network_error', message: 'reset' }),
    )
    const reason = '네트워크 연결 문제나 시간 초과로 보안 인증을 확인하지 못했습니다.'
    expectBox('보안 인증 실패', '보안 인증을 확인하지 못했습니다. 인증 창을 다시 열어 주세요.')
    expect(inDialog().getByText(reason)).toBeVisible()
    await settle(() => backend.setQueueHold({ kind: 'clearanceRequired', rejected: true }))
    expectBox(
      '보안 인증 다시 필요',
      '보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 목록을 자동으로 이어서 불러옵니다.',
    )
    expect(button('인증 창 다시 열기')).toHaveFocus()

    const release = backend.hold('loadListing')
    await settle(() => backend.setQueueHold(null))
    expect(inDialog().getByText('목록을 불러오는 중...')).toBeVisible()
    expect(dialog()).toHaveFocus()
    await settle(() => backend.setClearance('ready'))
    await settle(release)
    expect(checked()).toHaveLength(4)
    expect(backend.listingRequests).toHaveLength(1)
    expect(heard).toEqual([
      '보안 인증이 필요해 목록 불러오기를 보류했습니다. 인증 창을 열어 주세요.',
      `보안 인증 확인 실패: ${reason}`,
      '보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요.',
      '목록을 이어서 불러오는 중입니다.',
      '2페이지를 불러왔습니다. 작품 4개 중 4개가 선택되었습니다. 1페이지부터 또는 페이지 범위를 정해 더 불러올 수 있습니다.',
    ])
    await click(user, button('닫기', 1))
    expect(popover()).toBeNull()
  })

  it('읽는 중에 연결이 막히면 이유를 보여 주고, 풀리면 이어서 읽는다', async () => {
    const backend = site3()
    backend.setQueueHold({ kind: 'networkBlocked' })
    const { heard } = await submit(backend, first)
    expect(inDialog().getByRole('heading', { name: '서버에 연결할 수 없음' })).toBeVisible()
    expect(
      inDialog().getByText(
        '서버 연결이 계속 실패해 목록을 불러오지 못하고 있습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어서 불러옵니다.',
      ),
    ).toBeVisible()
    expect(dialog()).toHaveFocus()
    expect(heard).toEqual([
      '서버 연결이 계속 실패해 목록 불러오기를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요.',
    ])
    await settle(() => backend.setQueueHold(null))
    expect(checked()).toHaveLength(4)
  })
})

describe('닫기', () => {
  const ways: [string, () => void][] = [
    ['×', () => button('닫기', 0).click()],
    ['바닥글 버튼', () => button('닫기', 1).click()],
    ['Escape', () => void fireEvent.keyDown(document.activeElement!, { key: 'Escape' })],
    [
      '배경',
      () => {
        const backdrop = dialog()!.parentElement!
        fireEvent.mouseDown(backdrop)
        fireEvent.click(backdrop)
      },
    ],
  ]

  it.each(ways)('%s: 읽는 중에도 바로 닫고 요청을 취소하며, 늦게 온 답은 버린다', async (_, press) => {
    const backend = site3()
    const release = backend.hold('loadListing')
    const { heard } = await submit(backend, first)
    await settle(press)
    expect(dialog()).toBeNull()
    expect(backend.cancelledListings).toEqual([backend.listingRequests[0]!.requestId])
    await settle(release)
    expect(dialog()).toBeNull()
    expect(heard).toEqual(['목록에서 추가한 작품이 없습니다.'])
    expect(urlInput()).toHaveFocus()
  })

  it('보류를 기다리는 중에 닫아도 요청을 취소하고, 그 실패를 알리지 않는다', async () => {
    const backend = site3()
    backend.setQueueHold({ kind: 'clearanceRequired', rejected: false })
    await submit(backend, first)
    await escape()
    expect(dialog()).toBeNull()
    expect(backend.cancelledListings).toEqual([backend.listingRequests[0]!.requestId])
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('건너뛴 목록의 늦은 답이 다음 목록을 바꾸지 않고, 읽은 목록은 취소하지 않는다', async () => {
    const backend = site3()
    const releaseFirst = backend.hold('loadListing')
    const { user } = await submit(backend, first, second)
    const releaseSecond = backend.hold('loadListing')
    await click(user, button('이 목록 건너뛰기'))
    await settle(releaseFirst)
    expect(inDialog().getByText('목록을 불러오는 중...')).toBeVisible()
    await settle(releaseSecond)
    expect(checked()).toEqual([21, 22])
    await escape()
    expect(backend.cancelledListings).toEqual([backend.listingRequests[0]!.requestId])
  })
})

describe('여러 목록', () => {
  it('새 작품은 바로 추가하고, 이미 받은 작품을 먼저 물은 뒤 하나씩 연다', async () => {
    const backend = site3()
    remember(backend, 7)
    const { user, heard } = await submit(backend, third, article(8), first, article(7), second)
    expect(queued(backend)).toEqual([8])
    expect(document.getElementById('article-url-input')).toHaveValue('')
    expect(dialog()).toBeNull()
    expect(backend.listingRequests).toEqual([])
    await click(user, button('건너뛰기'))
    expect(summary()).toBeNull()

    expect(dialog()).toHaveAccessibleName('목록 선택 (1 / 3)')
    await click(user, button('작품 1개 추가'))
    expect(dialog()).toHaveAccessibleName('목록 선택 (2 / 3)')
    expect(dialog()).toHaveAccessibleDescription(`작가${first}`)
    expect(queued(backend)).toEqual([8, 31])
    await click(user, button('이 목록 건너뛰기'))
    expect(dialog()).toHaveAccessibleName('목록 선택 (3 / 3)')
    expect(screen.queryByRole('button', { name: '남은 목록 모두 닫기' })).toBeNull()
    await click(user, box(21))
    await click(user, button('작품 1개 추가'))
    expect(backend.listingRequests.map(({ url }) => url)).toEqual([third, first, second])

    const result = '작품 3건을 추가했습니다. 중복 1건은 건너뛰었습니다.'
    expect(summary()).toHaveTextContent(result)
    expect(heard).toEqual([
      '목록을 불러왔습니다. 작품 1개 중 1개가 선택되었습니다.',
      '작품 1건을 추가했습니다. 다음 목록을 불러오는 중입니다. (2 / 3)',
      '2페이지를 불러왔습니다. 작품 4개 중 4개가 선택되었습니다. 1페이지부터 또는 페이지 범위를 정해 더 불러올 수 있습니다.',
      '다음 목록을 불러오는 중입니다. (3 / 3)',
      '목록을 불러왔습니다. 작품 2개 중 2개가 선택되었습니다.',
      result,
    ])
  })

  it('바로 추가한 것, 다시 받는 것, 목록에서 추가한 것을 합쳐 알린다', async () => {
    const backend = site3()
    remember(backend, 7)
    const { user } = await submit(backend, article(8), article(7), first)
    await click(user, button('다시 받기'))
    await click(user, button('작품 4개 추가'))
    expect(summary()).toHaveTextContent('작품 6건을 추가했습니다.')
  })

  it('남은 목록을 모두 닫아도 앞서 추가한 것은 남는다', async () => {
    const backend = site3()
    const { user } = await submit(backend, first, second, third)
    await click(user, button('작품 4개 추가'))
    await click(user, button('남은 목록 모두 닫기'))
    expect(dialog()).toBeNull()
    expect(backend.listingRequests).toHaveLength(2)
    expect(queued(backend)).toHaveLength(4)
    expect(summary()).toHaveTextContent('작품 4건을 추가했습니다.')
  })

  it('Escape를 누르고 있거나 더블 클릭해도 목록 하나만 건너뛴다', async () => {
    await submit(site3(), first, second, third)
    await escape()
    await escape({ repeat: true })
    expect(dialog()).toHaveAccessibleName('목록 선택 (2 / 3)')
    for (const target of [button('닫기'), dialog()!.parentElement!]) {
      fireEvent.mouseDown(target, { detail: 2 })
      fireEvent.click(target, { detail: 2 })
    }
    await settle(() => {})
    expect(dialog()).toHaveAccessibleName('목록 선택 (2 / 3)')
  })

  it('목록의 종류를 모두 한국어로 보여 준다', async () => {
    const kinds: [ListingKind, string][] = [
      ['artist', '작가'],
      ['tag', '태그'],
      ['parody', '원작'],
      ['group', '그룹'],
      ['character', '캐릭터'],
      ['category', '분류'],
      ['search', '검색'],
      ['rank', '순위'],
      ['home', '홈'],
    ]
    const listings = kinds.map(([kind]) => ({ kind, url: `${site}/${kind}?page=2` }))
    await submit(new MemoryBackend({ listings }), ...listings.map(({ url }) => url))
    for (const [kind, label] of kinds) {
      expect(dialog()).toHaveAccessibleDescription(`${label}${site}/${kind}?page=2`)
      await escape()
    }
    expect(dialog()).toBeNull()
  })
})

it('설정이 열려 있으면 닫힌 뒤에 열어 읽고, 그동안의 작업 소식은 고른 뒤에 읽는다', async () => {
  const backend = site3()
  const running = backend.addJob({ status: 'downloading', metadata: metadata({ title: 'A' }) })
  const user = await start(backend)
  const heard = listen()
  const release = backend.hold('submitText')
  await click(user, urlInput())
  await user.paste(third)
  await type(user, '{Enter}')
  await click(user, settingsButton())
  await settle(release)
  expect(backend.listingRequests).toEqual([])
  await type(user, '{Escape}')
  expect(checked()).toEqual([31])
  await settle(() => backend.updateJob(running, { status: 'completed' }))
  expect(heard).toEqual(['목록을 불러왔습니다. 작품 1개 중 1개가 선택되었습니다.'])
  await click(user, button('닫기', 1))
  expect(heard[1]).toBe(
    '목록에서 추가한 작품이 없습니다. 다운로드 완료: A, 이미지 3장 저장됨.',
  )
})
