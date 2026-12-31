import { fireEvent, screen, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { QueueHold } from './backend'
import {
  button,
  listen,
  rows,
  settingsButton,
  settle,
  start,
  submitButton,
  urlInput,
} from './test/app'
import { MemoryBackend, metadata } from './test/memoryBackend'

const required: QueueHold = { kind: 'clearanceRequired', rejected: false }
const rejected: QueueHold = { kind: 'clearanceRequired', rejected: true }
const blocked: QueueHold = { kind: 'networkBlocked' }
const title = '서버 요청 제한으로 대기 중'

beforeEach(() => {
  vi.useFakeTimers({
    toFake: ['Date', 'performance', 'setTimeout', 'clearTimeout'],
    now: new Date('2026-12-30T07:00:00Z'),
  })
})
afterEach(() => {
  vi.useRealTimers()
})

/** 지금부터 `ms`밀리초 뒤. */
const after = (ms: number) => new Date(Date.now() + ms).toISOString()
const pass = (ms: number) => settle(() => void vi.advanceTimersByTime(ms))
const press = (target: HTMLElement) => settle(() => target.click())

describe('메인 창의 요청 제한 대기', () => {
  const banner = () => document.getElementById('queue-hold-banner')
  const body = () => banner()?.querySelector('p')?.textContent
  const soon = '곧 다운로드가 자동으로 이어집니다.'
  const resumesIn = (remaining: string) => `약 ${remaining} 후 다운로드가 자동으로 이어집니다.`
  const said = {
    waiting: (remaining: string) =>
      `서버 요청 제한으로 대기 중입니다. 약 ${remaining} 후 다운로드가 자동으로 이어집니다.`,
    resumed: '서버 요청 제한이 풀려 다운로드를 이어갑니다.',
    required: '보안 인증이 필요해 다운로드를 보류했습니다. 인증을 마치면 자동으로 이어집니다.',
    rejected:
      '보안 인증을 마쳤지만 사이트에서 다시 인증을 요청해 다운로드를 보류했습니다. 인증 창을 다시 열어 주세요.',
    blocked:
      '서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.',
    connected: '서버에 다시 연결되어 다운로드를 이어갑니다.',
  }

  /** 받는 중인 작업 두 개로 시작한다. */
  async function startTwo() {
    const backend = new MemoryBackend()
    const [first, second] = ['First', 'Second'].map((name) =>
      backend.addJob({
        status: 'downloading',
        metadata: metadata({ title: name }),
        progress: { completed: 1, total: 9, bytesPerSecond: 2048 },
      }),
    ) as [string, string]
    await start(backend)
    return {
      backend,
      first,
      second,
      heard: listen(),
      /** 작업마다 남은 시간을 밀리초로 정한다. */
      limit: (waits: Record<string, number>) =>
        settle(() =>
          backend.setRateLimit({
            jobs: Object.entries(waits).map(([jobId, ms]) => ({ jobId, resumeAt: after(ms) })),
          }),
        ),
      hold: (next: QueueHold | null) => settle(() => backend.setQueueHold(next)),
    }
  }

  it.each([
    [3_001, '4초'],
    [59_000, '59초'],
    [59_001, '1분'],
    [120_000, '2분'],
    [135_000, '2분 15초'],
    [3_599_000, '59분 59초'],
    [3_600_000, '1시간'],
    [3_600_001, '1시간 1분'],
    [3_900_000, '1시간 5분'],
    [7_200_000, '2시간'],
  ])('%i밀리초 남았으면 %s라고 적는다', async (ms, remaining) => {
    const { first, limit } = await startTwo()
    await limit({ [first]: ms })
    expect(screen.getByRole('region', { name: title })).toBe(banner())
    expect(body()).toBe(resumesIn(remaining))
    expect(within(banner()!).queryByRole('button')).toBeNull()
  })

  it('1초마다 줄어들고, 다 지나도 풀릴 때까지 남으며, 시작과 끝만 한 번씩 읽는다', async () => {
    const { backend, first, limit, heard } = await startTwo()
    await limit({ [first]: 61_500 })
    const shown = [body()]
    for (let count = 0; count < 62; count++) {
      await pass(count === 0 ? 500 : 1_000)
      shown.push(body())
    }
    expect(shown.slice(0, 4)).toEqual(['1분 2초', '1분 1초', '1분', '59초'].map(resumesIn))
    expect(shown.slice(-4)).toEqual([...['3초', '2초', '1초'].map(resumesIn), soon])
    await pass(5_000)
    expect(body()).toBe(soon)
    // 끝나 가는 대기가 늘어나도 새 대기로 치지 않는다.
    await limit({ [first]: 2_000 })
    expect(body()).toBe(resumesIn('2초'))
    await limit({ [first]: 20_000 })
    expect(body()).toBe(resumesIn('20초'))
    expect(heard).toEqual([said.waiting('1분 2초')])

    await settle(() => backend.setRateLimit())
    expect(banner()).toBeNull()
    expect(heard).toEqual([said.waiting('1분 2초'), said.resumed])
    expect(urlInput()).toHaveFocus()
  })

  it('1시간 이상은 분이 바뀔 때만 바꾸고, 그 아래로는 초까지 적는다', async () => {
    const { first, limit } = await startTwo()
    await limit({ [first]: 3_662_000 })
    const changes: (string | null | undefined)[] = [body()]
    new MutationObserver(() => changes.push(body())).observe(banner()!, {
      characterData: true,
      childList: true,
      subtree: true,
    })
    for (let count = 0; count < 63; count++) await pass(1_000)
    expect(changes).toEqual(['1시간 2분', '1시간 1분', '1시간', '59분 59초'].map(resumesIn))
  })

  it('아주 먼 때까지 기다려도 타이머가 쉬지 않고 돌지 않는다', async () => {
    const { backend, first } = await startTwo()
    const jobs = [{ jobId: first, resumeAt: '9999-12-31T23:59:59.999999999Z' }]
    await settle(() => backend.setRateLimit({ jobs }))
    expect(body()).toMatch(/^약 \d+시간( \d+분)? 후 다운로드가 자동으로 이어집니다\.$/)
    const timers = vi.spyOn(globalThis, 'setTimeout')
    await pass(10_000)
    expect(timers.mock.calls.length).toBeLessThanOrEqual(11)
    expect(timers.mock.calls.every(([, delay]) => delay! <= 1_000)).toBe(true)
  })

  it('3초 안에 끝나는 대기는 보여 주지도 읽지도 않고, 늘어나면 보여 준다', async () => {
    const { backend, first, limit, heard } = await startTwo()
    await limit({ [first]: 3_000 })
    expect(banner()).toBeNull()
    await settle(() => backend.setRateLimit())
    expect(heard).toEqual([])
    await limit({ [first]: 3_000 })
    await limit({ [first]: 10_000 })
    expect(body()).toBe(resumesIn('10초'))
    expect(heard).toEqual([said.waiting('10초')])
  })

  it('가장 먼저 이어지는 작업의 시간을 보여 준다', async () => {
    const { first, second, limit } = await startTwo()
    await limit({ [first]: 90_000, [second]: 30_000 })
    expect(body()).toBe(resumesIn('30초'))
  })

  it('기다리던 작업을 멈추면 엔진이 대기를 빼기 전에도 숨기고, 이어 갈 작업이 없으면 읽지 않는다', async () => {
    const { backend, first, second, limit, heard } = await startTwo()
    await settle(() => backend.updateJob(second, { status: 'paused' }))
    await limit({ [first]: 30_000 })
    await press(button('일시정지: First'))
    expect(backend.snapshot().rateLimit).not.toBeNull()
    expect(banner()).toBeNull()
    await settle(() => backend.setRateLimit())
    expect(heard).toEqual([said.waiting('30초'), '일시정지됨: First.'])
  })

  describe.each(['바로', '설정을 닫은 뒤'])('풀린 소식을 %s 읽을 때', (when) => {
    /** 두 작업이 기다리는 중에 `change`가 일어난 뒤 새로 읽은 것. */
    async function hearAfter(change: (started: Awaited<ReturnType<typeof startTwo>>) => Promise<void>) {
      const started = await startTwo()
      const { first, second, limit, heard } = started
      await limit({ [first]: 30_000, [second]: 30_000 })
      const before = heard.length
      if (when !== '바로') await press(settingsButton())
      await change(started)
      expect(banner()).toBeNull()
      if (when !== '바로') {
        expect(heard).toHaveLength(before)
        await settle(() => void fireEvent.keyDown(document.activeElement!, { key: 'Escape' }))
      }
      return heard.slice(before)
    }

    it.each(['paused', 'cancelled'] as const)(
      '기다리던 작업이 모두 %s가 되었으면 다른 작업이 남아 있어도 읽지 않는다',
      async (status) => {
        const news = await hearAfter(async ({ backend, first, second, limit }) => {
          // 첫째는 먼저 풀려 이어지고, 둘째만 기다리다가 멈춘다.
          await limit({ [second]: 30_000 })
          await settle(() => backend.updateJob(second, { status }))
          await settle(() => backend.setRateLimit())
          expect(backend.snapshot().jobs.find(({ id }) => id === first)!.status).toBe('downloading')
        })
        expect(news).toEqual([])
      },
    )

    it('일부만 멈추고 나머지가 이어지면 한 번 읽는다', async () => {
      const news = await hearAfter(async ({ backend, first }) => {
        await settle(() => backend.updateJob(first, { status: 'paused' }))
        expect(body()).toBe(resumesIn('30초'))
        await settle(() => backend.setRateLimit())
      })
      expect(news).toEqual([said.resumed])
    })

    it('보류로 바뀐 사이에 기다리던 작업이 모두 멈췄으면 보류가 풀린 것만 읽는다', async () => {
      const news = await hearAfter(async ({ backend, first, second, limit, hold }) => {
        await limit({ [second]: 30_000 })
        await hold(blocked)
        await settle(() => backend.updateJob(second, { status: 'paused' }))
        await settle(() => backend.setRateLimit())
        await hold(null)
        expect(backend.snapshot().jobs.find(({ id }) => id === first)!.status).toBe('downloading')
      })
      // 설정을 여닫는 사이에 걸렸다 풀린 보류는 원래 읽지 않는다.
      expect(news).toEqual(when === '바로' ? [said.blocked, said.connected] : [])
    })
  })

  it('작업 행은 그대로 두고, 짧은 창에서는 도구 모음을 함께 스크롤하게 한다', async () => {
    const { first, second, limit } = await startTwo()
    const before = rows().map((row) => row.innerHTML)
    const queue = () => document.querySelector('.queue')
    expect(queue()).not.toHaveClass('under-banner')
    await limit({ [first]: 30_000, [second]: 30_000 })
    expect(rows().map((row) => row.innerHTML)).toEqual(before)
    expect(queue()).toHaveClass('under-banner')
  })

  it.each([
    [required, '보안 인증 필요', said.required],
    [rejected, '보안 인증 다시 필요', said.rejected],
    [blocked, '서버에 연결할 수 없음', said.blocked],
  ])('%j가 겹치면 그것을 보여 주고, 풀리면 남은 대기로 돌아온다', async (hold, name, news) => {
    const started = await startTwo()
    const { first, limit, heard } = started
    await limit({ [first]: 60_000 })
    await started.hold(hold)
    expect(screen.getByRole('region', { name })).toBe(banner())
    expect(document.querySelectorAll('.hold-banner')).toHaveLength(1)
    await limit({ [first]: 90_000 })
    await pass(10_000)
    expect(heard).toEqual([said.waiting('1분'), news])
    within(banner()!).queryByRole('button')?.focus()
    await started.hold(null)
    expect(body()).toBe(resumesIn('1분 20초'))
    expect(heard).toEqual([said.waiting('1분'), news, said.waiting('1분 20초')])
    if (hold.kind === 'clearanceRequired') {
      expect(screen.getByRole('group', { name: '다운로드 작업 영역' })).toHaveFocus()
    }
  })

  it('보류에 가려진 대기는 읽지 않고, 풀렸을 때 3초 안에 끝나면 보여 주지 않는다', async () => {
    const { first, limit, hold, heard } = await startTwo()
    await hold(blocked)
    await limit({ [first]: 10_000 })
    await pass(7_000)
    await hold(null)
    expect(banner()).toBeNull()
    expect(heard).toEqual([said.blocked, said.connected])
  })

  it('설정이 열린 동안에는 미뤘다가 남은 시간을 읽고, 그사이 끝났으면 읽지 않는다', async () => {
    const { backend, first, limit, heard } = await startTwo()
    const closeSettings = () =>
      settle(() => void fireEvent.keyDown(document.activeElement!, { key: 'Escape' }))
    await press(settingsButton())
    await limit({ [first]: 30_000 })
    await settle(() => backend.setRateLimit())
    await closeSettings()
    expect(heard).toEqual([])

    await press(settingsButton())
    await limit({ [first]: 30_000 })
    await pass(10_000)
    expect(heard).toEqual([])
    await closeSettings()
    expect(heard).toEqual([said.waiting('20초')])
  })
})

describe('목록 선택 창의 요청 제한 대기', () => {
  const url = 'https://hentaipaw.com/rank?t=week'
  const loading = '목록을 불러오는 중...'
  const soon = '곧 목록을 자동으로 이어서 불러옵니다.'
  const resumesIn = (remaining: string) => `약 ${remaining} 후 목록을 자동으로 이어서 불러옵니다.`
  const said = {
    waiting: (remaining: string) =>
      `서버 요청 제한으로 대기 중입니다. 약 ${remaining} 후 목록을 자동으로 이어서 불러옵니다.`,
    resumed: '목록을 이어서 불러오는 중입니다.',
    blocked:
      '서버 연결이 계속 실패해 목록 불러오기를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요.',
    loaded: '목록을 불러왔습니다. 작품 1개 중 1개가 선택되었습니다.',
  }
  const dialog = () => screen.queryByRole('dialog', { name: '목록 선택' })
  const box = () => dialog()!.querySelector('.listing-hold-box')
  const body = () => box()?.querySelector('p')?.textContent

  /** 대기열이 빈 채로 목록을 읽기 시작한다. `ms`는 요청 제한이 풀릴 때까지다. */
  async function read(ms: number | null, hold: QueueHold | null = null) {
    const backend = new MemoryBackend({ listings: [{ kind: 'rank', url }] })
    const language = { kind: 'missing' } as const
    backend.pages.set(url, [{ articleId: 31, title: '작품 31', language }])
    backend.setQueueHold(hold)
    const limit = (ms: number | null) =>
      settle(() => backend.setRateLimit({ listings: ms === null ? null : after(ms) }))
    await limit(ms)
    await start(backend)
    const heard = listen()
    fireEvent.change(urlInput(), { target: { value: url } })
    await press(submitButton())
    return { backend, heard, limit }
  }

  it('대기열이 비어 있어도 남은 시간을 보여 주고, 풀리면 저절로 이어서 읽는다', async () => {
    const { backend, heard, limit } = await read(62_000)
    expect(document.getElementById('queue-hold-banner')).toBeNull()
    expect(within(dialog()!).getByRole('heading', { name: title })).toBeVisible()
    expect(body()).toBe(resumesIn('1분 2초'))
    expect(within(box() as HTMLElement).queryByRole('button')).toBeNull()
    expect(dialog()).toHaveFocus()

    // 남은 시간이 줄어도 초점을 다시 옮기지 않는다.
    button('닫기', 1).focus()
    await pass(1_000)
    expect(body()).toBe(resumesIn('1분 1초'))
    for (let count = 0; count < 61; count++) await pass(1_000)
    expect(body()).toBe(soon)
    expect(button('닫기', 1)).toHaveFocus()

    const release = backend.hold('loadListing')
    await limit(null)
    expect(dialog()).toHaveTextContent(loading)
    await settle(release)
    expect(screen.getByRole('checkbox', { name: '작품 31' })).toBeChecked()
    expect(heard).toEqual([said.waiting('1분 2초'), said.resumed, said.loaded])

    // 다 읽은 뒤의 제한은 고르던 작품을 가리지 않는다.
    await limit(60_000)
    expect(screen.getByRole('checkbox', { name: '작품 31' })).toBeVisible()
    expect(heard).toHaveLength(3)
  })

  it('3초 안에 끝나는 대기는 읽는 중으로 두고, 늘어나면 보여 준다', async () => {
    const { heard, limit } = await read(3_000)
    expect(dialog()).toHaveTextContent(loading)
    expect(heard).toEqual([])
    await limit(3_001)
    expect(body()).toBe(resumesIn('4초'))
    await pass(1_000)
    expect(body()).toBe(resumesIn('3초'))
    expect(heard).toEqual([said.waiting('4초')])
  })

  it('다른 요청이 아니라 자기 요청의 시간만 보여 준다', async () => {
    const { backend } = await read(60_000)
    const { requestId } = backend.listingRequests.at(-1)!
    const others = { requestId: 'other', resumeAt: after(10_000) }
    const deliver = (ahead: number, listings: { requestId: string; resumeAt: string }[]) => {
      const snapshot = backend.snapshot()
      const rateLimit = { jobs: [{ jobId: 'job-1', resumeAt: after(10_000) }], listings, resolves: [] }
      return settle(() =>
        backend.deliver({ ...snapshot, revision: snapshot.revision + ahead, rateLimit }),
      )
    }
    await deliver(1, [others, { requestId, resumeAt: after(90_000) }])
    expect(body()).toBe(resumesIn('1분 30초'))
    await deliver(2, [others])
    expect(dialog()).toHaveTextContent(loading)
  })

  it('보류가 겹치면 보류를 먼저 보여 주고, 풀리면 남은 대기로 바뀐다', async () => {
    const { backend, heard } = await read(60_000, blocked)
    const shows = (name: string) =>
      expect(within(dialog()!).getByRole('heading', { level: 3 })).toHaveTextContent(name)
    shows('서버에 연결할 수 없음')
    await pass(10_000)
    await settle(() => backend.setQueueHold(null))
    shows(title)
    await settle(() => backend.setQueueHold(blocked))
    shows('서버에 연결할 수 없음')
    await pass(48_000)
    await settle(() => backend.setQueueHold(null))
    expect(dialog()).toHaveTextContent(loading)
    expect(heard).toEqual([said.blocked, said.waiting('50초'), said.blocked, said.resumed])
  })

  it('기다리는 중에 닫으면 바로 닫고 요청을 취소하며, 끝난 것으로 읽지 않는다', async () => {
    const { backend, heard } = await read(60_000)
    await settle(() => void fireEvent.keyDown(document.activeElement!, { key: 'Escape' }))
    expect(dialog()).toBeNull()
    expect(backend.cancelledListings).toEqual([backend.listingRequests[0]!.requestId])
    expect(heard).toEqual([said.waiting('1분'), '목록에서 추가한 작품이 없습니다.'])
  })
})
