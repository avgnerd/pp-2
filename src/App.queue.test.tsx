import { fireEvent, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { DownloadJob } from './backend'
import { button, click, listen, rows, settingsButton, settle, start, type, urlInput } from './test/app'
import { MemoryBackend, metadata } from './test/memoryBackend'

const names = (...list: string[]) => list.map((name, id) => ({ id, name }))
const some = { completed: 12, total: 45 }

/** 상태마다 하나씩. 오래된 것이 먼저이고, 제목은 상태를 따른다. */
const statuses = ['cancelled', 'failed', 'completed', 'paused', 'downloading', 'resolving', 'queued'] as const
async function startWithEach() {
  const backend = new MemoryBackend()
  const ids = Object.fromEntries(
    statuses.map((status, index) => [
      status,
      backend.addJob({ status, articleId: 101 + index, metadata: metadata({ title: status }) }),
    ]),
  ) as Record<DownloadJob['status'], string>
  const user = await start(backend)
  return { backend, ids, user, heard: listen() }
}

const tab = (name: string) => screen.getByRole('tab', { name: new RegExp(`^${name} ?\\d`) })
const searchInput = () => screen.getByRole('searchbox', { name: '작업 검색' })
const shown = () =>
  screen.queryAllByRole('listitem').map((row) => row.querySelector('p')!.textContent)
const scroller = () => screen.getByRole('group', { name: '다운로드 작업 영역' })
const tabTexts = () => screen.getAllByRole('tab').map((element) => element.textContent)

describe('탭', () => {
  it.each([
    ['전체', ['queued', 'resolving', 'downloading', 'paused', 'completed', 'failed', 'cancelled']],
    ['진행/대기', ['queued', 'resolving', 'downloading', 'paused']],
    ['완료', ['completed']],
    ['실패', ['failed']],
  ])('%s에는 %j만 최신순으로 나온다', async (name, titles) => {
    const { user } = await startWithEach()
    expect(tabTexts()).toEqual(['전체 7건', '진행/대기 4건', '완료 1건', '실패 1건'])
    expect(tab('전체')).toHaveAttribute('aria-selected', 'true')
    await click(user, tab(name))
    expect(tab(name)).toHaveAttribute('aria-selected', 'true')
    expect(shown()).toEqual(titles)
    expect(screen.getByRole('tabpanel')).toHaveAttribute('aria-labelledby', tab(name).id)
  })

  it('상태가 바뀌면 내용과 건수가 바로 따라간다', async () => {
    const { backend, ids, user } = await startWithEach()
    await click(user, tab('실패'))
    await settle(() => backend.updateJob(ids.downloading, { status: 'failed' }))
    expect(shown()).toEqual(['downloading', 'failed'])
    expect(tab('실패')).toHaveTextContent('2건')
    expect(tab('진행/대기')).toHaveTextContent('3건')
  })

  it('화살표, Home, End로 옮기며 바로 고르고, Tab으로는 고른 탭에만 선다', async () => {
    const { user } = await startWithEach()
    tab('전체').focus()
    const steps = [
      ['{ArrowLeft}', '실패'],
      ['{ArrowRight}', '전체'],
      ['{ArrowRight}', '진행/대기'],
      ['{End}', '실패'],
      ['{Home}', '전체'],
    ] as const
    for (const [key, name] of steps) {
      await type(user, key)
      expect(tab(name)).toHaveFocus()
      expect(tab(name)).toHaveAttribute('aria-selected', 'true')
    }
    await user.tab()
    expect(searchInput()).toHaveFocus()
  })
})

describe('검색', () => {
  it.each([
    ['  HARBOR ', ['Quiet Harbor']],
    ['artist b', ['Quiet Harbor']],
    ['여섯째', ['Quiet Harbor']],
    ['circle', ['Rainy Station']],
    ['1234', ['Rainy Station', 'Quiet Harbor']],
    ['#12345', ['Quiet Harbor']],
    ['원작', []],
  ])('%j로 찾으면 %j가 나온다', async (query, titles) => {
    const backend = new MemoryBackend()
    backend.addJob({
      articleId: 12345,
      metadata: metadata({
        title: 'Quiet Harbor',
        artists: names('Artist A', 'Artist B', '여섯째 작가'),
        // 작가가 있으면 그룹은 화면에 보이지 않는다.
        groups: names('Hidden Circle'),
        parodies: names('원작'),
      }),
    })
    backend.addJob({
      articleId: 91234,
      metadata: metadata({ title: 'Rainy Station', artists: [], groups: names('Circle') }),
    })
    // 작품 정보를 아직 모른다.
    backend.addJob({ articleId: 7 })
    const user = await start(backend)
    await user.type(searchInput(), query)
    expect(shown()).toEqual(titles)
    const count = screen.queryByText(/^검색 결과 \d+건$/)
    if (titles.length > 0) expect(count).toHaveTextContent(`검색 결과 ${titles.length}건`)
    else expect(count).toBeNull()
  })

  it('탭과 함께 쓰면 둘 다 맞는 것만 나오고, 건수와 비우기는 전체를 가리킨다', async () => {
    const { backend, ids, user } = await startWithEach()
    await click(user, tab('진행/대기'))
    await user.type(searchInput(), 'ed')
    expect(shown()).toEqual(['queued', 'paused'])
    expect(tabTexts()).toEqual(['전체 7건', '진행/대기 4건', '완료 1건', '실패 1건'])

    await settle(() => backend.updateJob(ids.paused, { status: 'cancelled' }))
    expect(shown()).toEqual(['queued'])

    await click(user, button('완료 항목 비우기 (1건 전체)'))
    expect(backend.snapshot().jobs.map(({ status }) => status)).not.toContain('completed')
    expect(button('완료 항목 비우기')).toBeDisabled()
    expect(searchInput()).toHaveValue('ed')
  })

  it('지우기 버튼이나 Escape로 비우고 입력란에 남는다', async () => {
    const { user } = await startWithEach()
    expect(screen.queryByRole('button', { name: '검색어 지우기' })).toBeNull()
    await user.type(searchInput(), 'paused')
    await click(user, button('검색어 지우기'))
    expect(searchInput()).toHaveFocus()
    expect(shown()).toHaveLength(7)

    await user.type(searchInput(), 'paused')
    fireEvent.keyDown(searchInput(), { key: 'Escape', isComposing: true })
    expect(searchInput()).toHaveValue('paused')
    await type(user, '{Escape}')
    expect(searchInput()).toHaveValue('')
    expect(searchInput()).toHaveFocus()
  })

  it('목록이 비었다가 다시 차면 처음 탭과 빈 검색어로 시작한다', async () => {
    const backend = new MemoryBackend()
    const id = backend.addJob({ status: 'completed' })
    const user = await start(backend)
    await click(user, tab('완료'))
    await user.type(searchInput(), '1')
    await settle(() => void backend.controlJob('remove_job', id))
    expect(screen.queryByRole('tablist')).toBeNull()
    await settle(() => void backend.addJob())
    expect(tab('전체')).toHaveAttribute('aria-selected', 'true')
    expect(searchInput()).toHaveValue('')
  })
})

describe('맞는 작업이 없을 때', () => {
  it.each([
    ['진행/대기', '진행 중이거나 대기 중인 작업이 없습니다.'],
    ['완료', '완료된 작업이 없습니다.'],
    ['실패', '실패한 작업이 없습니다.'],
  ])('빈 %s 탭은 그렇다고 알리고 전체 탭으로 보낸다', async (name, title) => {
    const backend = new MemoryBackend()
    backend.addJob({ status: 'cancelled' })
    const user = await start(backend)
    await click(user, tab(name))
    expect(screen.getByRole('tabpanel')).toHaveTextContent(`${title}전체 탭에서 보기`)
    await click(user, button('전체 탭에서 보기'))
    expect(rows()).toHaveLength(1)
    expect(tab('전체')).toHaveFocus()
  })

  it('어디에도 없으면 검색 대상을 알려 주고 검색어를 지우게 한다', async () => {
    const { user } = await startWithEach()
    await click(user, tab('실패'))
    await user.type(searchInput(), 'zzz')
    expect(screen.getByRole('tabpanel')).toHaveTextContent(
      '검색 결과가 없습니다.제목, 작가(또는 그룹), 작품 번호로 검색할 수 있습니다.검색어 지우기',
    )
    await click(user, within(screen.getByRole('tabpanel')).getByRole('button'))
    expect(searchInput()).toHaveValue('')
    expect(searchInput()).toHaveFocus()
    expect(shown()).toEqual(['failed'])
  })

  it('다른 탭에만 있으면 몇 건인지 알리고, 검색어를 둔 채 전체 탭을 보여 준다', async () => {
    const { user } = await startWithEach()
    await click(user, tab('실패'))
    await user.type(searchInput(), 'ing')
    expect(screen.getByRole('tabpanel')).toHaveTextContent(
      '실패 탭에는 검색 결과가 없습니다.전체 탭에 일치하는 작업 2건이 있습니다.전체 탭에서 보기검색어 지우기',
    )
    await click(user, button('전체 탭에서 보기'))
    expect(tab('전체')).toHaveFocus()
    expect(searchInput()).toHaveValue('ing')
    expect(shown()).toEqual(['resolving', 'downloading'])
  })
})

describe('탭이나 검색으로 가려질 때', () => {
  it('새 작업을 추가해도 탭과 검색어를 두고, 보이는 것이 있을 때만 맨 위로 올린다', async () => {
    const { user } = await startWithEach()
    const add = async (articleId: number) => {
      scroller().scrollTop = 200
      await click(user, urlInput())
      await user.paste(`https://hentaipaw.com/articles/${articleId}`)
      await type(user, '{Enter}')
    }
    await click(user, tab('완료'))
    await add(501)
    expect(tab('완료')).toHaveAttribute('aria-selected', 'true')
    expect(shown()).toEqual(['completed'])
    expect(tab('전체')).toHaveTextContent('8건')
    expect(scroller().scrollTop).toBe(200)

    await click(user, tab('진행/대기'))
    await user.type(searchInput(), '50')
    await add(502)
    expect(searchInput()).toHaveValue('50')
    expect(shown()).toEqual(['작품 #502', '작품 #501'])
    expect(scroller().scrollTop).toBe(0)
  })

  it('초점을 가진 행이 탭에서 빠지면 아래 행, 위 행, 빈 결과의 버튼 순으로 옮긴다', async () => {
    const backend = new MemoryBackend()
    const [oldest, middle, newest] = [1, 2, 3].map((articleId) =>
      backend.addJob({ status: 'paused', articleId }),
    ) as [string, string, string]
    const user = await start(backend)
    await click(user, tab('진행/대기'))
    button('URL 복사: 작품 #2').focus()
    await settle(() => backend.updateJob(middle, { status: 'cancelled' }))
    expect(rows()[1]).toHaveFocus()
    expect(rows()[1]).toHaveTextContent('작품 #1')
    await settle(() => backend.updateJob(oldest, { status: 'cancelled' }))
    expect(rows()[0]).toHaveFocus()
    expect(rows()[0]).toHaveTextContent('작품 #3')
    await settle(() => backend.updateJob(newest, { status: 'cancelled' }))
    expect(button('전체 탭에서 보기')).toHaveFocus()
    // 초점을 가진 버튼까지 사라지면 목록이 받는다.
    await settle(() => void backend.addJob({ status: 'paused' }))
    expect(scroller()).toHaveFocus()
  })

  it('밖에 있던 초점은 옮기지 않는다', async () => {
    const { backend, ids, user } = await startWithEach()
    await click(user, tab('실패'))
    searchInput().focus()
    await settle(() => backend.updateJob(ids.failed, { status: 'cancelled' }))
    expect(searchInput()).toHaveFocus()
  })

  it.each([
    ['상태가 바뀌어', async ({ backend, ids }) => backend.updateJob(ids.downloading, { status: 'failed' })],
    ['탭을 바꿔', async () => fireEvent.click(tab('완료'))],
    ['검색해서', async () => fireEvent.change(searchInput(), { target: { value: 'zzz' } })],
  ] satisfies [string, (now: Awaited<ReturnType<typeof startWithEach>>) => Promise<unknown>][])(
    '%s 행이 가려지면 확인 막대를 닫고, 돌아와도 열지 않는다',
    async (_, conceal) => {
      const started = await startWithEach()
      const { backend, ids, user } = started
      await settle(() => backend.updateJob(ids.downloading, { progress: some }))
      await click(user, tab('진행/대기'))
      await click(user, button('취소: downloading'))
      expect(button('작업 유지: downloading')).toHaveFocus()
      await settle(() => void conceal(started))
      expect(shown()).not.toContain('downloading')
      fireEvent.change(searchInput(), { target: { value: '' } })
      await click(user, tab('전체'))
      expect(shown()).toContain('downloading')
      expect(screen.queryByRole('button', { name: '작업 유지: downloading' })).toBeNull()
    },
  )

  it('가려진 뒤에 거부된 명령은 알림 영역으로 한 번 읽는다', async () => {
    const { backend, user, heard } = await startWithEach()
    backend.failNext('controlJob', { code: 'storage_error', message: 'locked' })
    const release = backend.hold('controlJob')
    await click(user, button('일시정지: downloading'))
    await click(user, tab('완료'))
    await settle(release)
    expect(heard).toEqual([
      '작업 제어 실패: downloading. 작업 상태를 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
    ])
    await click(user, tab('전체'))
    expect(screen.queryByRole('alert')).toBeNull()
  })
})

describe('검색 결과의 알림', () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'performance'] })
  })
  afterEach(() => {
    vi.useRealTimers()
  })
  const pass = (milliseconds: number) => settle(() => void vi.advanceTimersByTime(milliseconds))
  const enter = (value: string) => fireEvent.change(searchInput(), { target: { value } })

  it('입력이 멎고 500ms 뒤에 한 번만 읽고, 갱신만으로는 다시 읽지 않는다', async () => {
    const { backend, ids, heard } = await startWithEach()
    enter('p')
    await pass(499)
    enter('ed')
    await pass(499)
    expect(heard).toEqual([])
    await pass(1)
    expect(heard).toEqual(['검색 결과 5건.'])
    await settle(() => backend.updateJob(ids.resolving, { metadata: metadata({ title: 'resolved' }) }))
    await pass(5_000)
    expect(screen.getByText('검색 결과 6건')).toBeVisible()
    expect(heard).toHaveLength(1)
  })

  it('한글을 조합하는 동안에는 기다린다', async () => {
    const { heard } = await startWithEach()
    fireEvent.input(searchInput(), { target: { value: 'ㅎ' }, isComposing: true })
    await pass(5_000)
    expect(heard).toEqual([])
    fireEvent.compositionEnd(searchInput())
    await pass(500)
    expect(heard).toEqual(['검색 결과가 없습니다.'])
  })

  it('검색 중에 탭을 바꾸거나 검색어를 지우면 바로 읽는다', async () => {
    const { heard } = await startWithEach()
    fireEvent.click(tab('완료'))
    await pass(500)
    expect(heard).toEqual([])
    enter('ing')
    await settle(() => void fireEvent.click(tab('실패')))
    await settle(() => void fireEvent.click(tab('진행/대기')))
    fireEvent.keyDown(searchInput(), { key: 'Escape' })
    await pass(500)
    expect(heard).toEqual([
      '실패 탭에는 검색 결과가 없습니다. 전체 탭에 일치하는 작업 2건이 있습니다.',
      '검색 결과 2건.',
      '검색을 지웠습니다. 작업 4건이 보입니다.',
    ])
  })

  it('설정이 열려 있으면 닫힌 뒤에 읽는다', async () => {
    const { heard } = await startWithEach()
    enter('ed')
    fireEvent.click(settingsButton())
    await pass(500)
    expect(heard).toEqual([])
    await settle(() => void fireEvent.keyDown(document.activeElement!, { key: 'Escape' }))
    expect(heard).toEqual(['검색 결과 5건.'])
  })
})
