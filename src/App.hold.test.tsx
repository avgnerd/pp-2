import { screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import type { ClearanceState, EngineError, QueueHold } from './backend'
import {
  badge,
  button,
  keepBusy,
  listen,
  popover,
  rootInput,
  rows,
  settingsButton,
  settle,
  start,
  submitButton,
  urlInput,
} from './test/app'
import { type JobFields, MemoryBackend, metadata } from './test/memoryBackend'

const required: QueueHold = { kind: 'clearanceRequired', rejected: false }
const rejected: QueueHold = { kind: 'clearanceRequired', rejected: true }
const blocked: QueueHold = { kind: 'networkBlocked' }
const refused: EngineError = { code: 'internal_error', message: 'raw detail' }
const refusedText = '앱 내부 오류로 인증 창을 열지 못했습니다.'

const banner = () => document.getElementById('queue-hold-banner')
const inBanner = () => within(banner()!)
const queue = () => screen.getByRole('group', { name: '다운로드 작업 영역' })

/** 작업 하나를 받는 중에 보류가 걸린 채로 시작한다. */
async function startHeld(
  hold: QueueHold | null,
  state: ClearanceState = 'idle',
  job?: JobFields,
) {
  const backend = new MemoryBackend()
  const id = backend.addJob({
    status: 'downloading',
    metadata: metadata({ title: 'Quiet Harbor' }),
    ...job,
  })
  backend.setQueueHold(hold)
  if (state !== 'idle') backend.setClearance(state)
  const user = await start(backend)
  return { backend, id, user }
}

describe('대기열 보류 배너', () => {
  const texts = {
    required: [
      '보안 인증 필요',
      '사이트에서 보안 인증을 요청해 다운로드를 보류했습니다. 인증을 마치면 자동으로 이어집니다.',
      '인증 창 열기',
    ],
    verifying: [
      '보안 인증 진행 중',
      '열린 인증 창에서 보안 인증을 마쳐 주세요. 완료되면 다운로드가 자동으로 이어집니다.',
      '인증 창 앞으로 가져오기',
    ],
    checking: [
      '보안 인증 확인 중',
      '보안 인증 결과를 확인하는 중입니다. 통과하면 다운로드가 자동으로 이어집니다.',
      '확인 중...',
    ],
    failed: [
      '보안 인증 실패',
      "보안 인증을 확인하지 못했습니다. 인증 창을 다시 열어 주세요. 원인은 오른쪽 위 '보안 인증 실패'에서 확인할 수 있습니다.",
      '인증 창 다시 열기',
    ],
    rejected: [
      '보안 인증 다시 필요',
      '보안 인증을 마쳤지만 사이트에서 다시 인증을 요청했습니다. 인증 창을 다시 열어 주세요. 통과하면 다운로드가 자동으로 이어집니다.',
      '인증 창 다시 열기',
    ],
    blocked: [
      '서버에 연결할 수 없음',
      '서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.',
      null,
    ],
  } as const

  it.each([
    [required, 'idle', 'required'],
    [required, 'required', 'required'],
    [required, 'ready', 'required'],
    [required, 'verifying', 'verifying'],
    [required, 'checking', 'checking'],
    [required, 'failed', 'failed'],
    [rejected, 'required', 'rejected'],
    [rejected, 'failed', 'rejected'],
    [rejected, 'verifying', 'verifying'],
    [rejected, 'checking', 'checking'],
    [blocked, 'required', 'blocked'],
  ] as const)('%j, 인증 상태 %s: %s 배너를 보여 준다', async (hold, state, shown) => {
    await startHeld(hold, state)
    const [title, body, action] = texts[shown]
    expect(screen.getByRole('region', { name: title })).toBe(banner())
    expect(inBanner().getByText(body)).toBeVisible()
    expect(inBanner().queryAllByRole('button').map((item) => item.textContent)).toEqual(
      action ? [action] : [],
    )
    expect(urlInput()).toHaveFocus()
  })

  it.each(['queued', 'resolving', 'downloading'] as const)(
    '%s 작업이 있어야 보이고, 모두 멈추면 숨는다',
    async (status) => {
      const { backend, id } = await startHeld(blocked, 'idle', { status })
      expect(banner()).toBeVisible()
      for (const ended of ['paused', 'completed', 'failed', 'cancelled'] as const) {
        await settle(() => backend.updateJob(id, { status: ended }))
        expect(banner()).toBeNull()
      }
    },
  )

  it('키보드로 인증 창을 열고, 끝날 때까지 버튼이 초점을 지킨다', async () => {
    const { backend, user } = await startHeld(required, 'required')
    await user.type(urlInput(), 'x')
    submitButton().focus()
    await user.tab()
    expect(button('인증 창 열기')).toHaveFocus()

    const release = backend.hold('openClearanceWindow')
    await user.keyboard('{Enter}')
    const waiting = button('창 여는 중...')
    expect(waiting).toHaveAttribute('aria-disabled', 'true')
    expect(waiting).toHaveAttribute('aria-busy', 'true')
    await user.keyboard('{Enter}')
    expect(backend.clearanceWindowRequests).toBe(1)

    await settle(release)
    expect(button('인증 창 앞으로 가져오기')).toHaveFocus()
    await settle(() => backend.setClearance('checking'))
    expect(button('확인 중...')).toHaveFocus()
    expect(button('확인 중...')).toHaveAttribute('aria-disabled', 'true')
    await user.keyboard('{Enter}')
    expect(backend.clearanceWindowRequests).toBe(1)
    await user.tab()
    expect(screen.getByRole('tab', { name: /^전체/ })).toHaveFocus()
  })

  it.each([null, blocked])('버튼에 초점을 둔 채 %j로 바뀌면 목록으로 옮긴다', async (next) => {
    const { backend } = await startHeld(required)
    button('인증 창 열기').focus()
    await settle(() => backend.setQueueHold(next))
    expect(queue()).toHaveFocus()
  })

  it('나타나고 사라질 때 바깥의 초점을 건드리지 않는다', async () => {
    const { backend } = await startHeld(required)
    for (const hold of [null, required, blocked, null]) {
      await settle(() => backend.setQueueHold(hold))
      expect(urlInput()).toHaveFocus()
    }
  })

  describe('인증 창 열기 거부', () => {
    async function refuse(times = 1) {
      const started = await startHeld(required, 'required')
      for (let count = 0; count < times; count++) {
        started.backend.failNext('openClearanceWindow', refused)
      }
      await started.user.click(button('인증 창 열기'))
      return started
    }

    it('배너에만 알리고, 닫으면 초점을 버튼에 둔다', async () => {
      const { user } = await refuse()
      expect(screen.getAllByRole('alert')).toHaveLength(1)
      expect(inBanner().getByRole('alert')).toHaveTextContent(refusedText)
      expect(inBanner().getByText('internal_error · raw detail')).toHaveAttribute('lang', 'en')
      expect(popover()).toBeNull()
      expect(button('인증 창 열기')).toHaveFocus()

      // 팝오버를 여닫아도 배너의 오류는 배너에만 남는다.
      await user.click(badge())
      expect(within(popover()!).queryByRole('alert')).toBeNull()
      await user.click(badge())
      expect(inBanner().getByRole('alert')).toBeVisible()

      await user.click(button('오류 닫기'))
      expect(screen.queryByRole('alert')).toBeNull()
      expect(button('인증 창 열기')).toHaveFocus()
    })

    it('다시 거부되면 새로 알린다', async () => {
      const { user } = await refuse(2)
      const first = screen.getByRole('alert')
      await user.click(button('인증 창 열기'))
      expect(screen.getByRole('alert')).not.toBe(first)
    })

    it('인증이 시작되면 지우고, 닫기 버튼에 있던 초점은 동작 버튼이 받는다', async () => {
      const { backend } = await refuse()
      button('오류 닫기').focus()
      await settle(() => backend.setClearance('verifying'))
      expect(screen.queryByRole('alert')).toBeNull()
      expect(button('인증 창 앞으로 가져오기')).toHaveFocus()
    })

    it('보류가 풀렸다가 다시 걸리면 남아 있지 않다', async () => {
      const { backend } = await refuse()
      await settle(() => backend.setQueueHold(null))
      await settle(() => backend.setQueueHold(required))
      expect(banner()).toBeVisible()
      expect(screen.queryByRole('alert')).toBeNull()
    })

    it('팝오버에서 눌렀으면 팝오버에만 알린다', async () => {
      const { backend, user } = await startHeld(required, 'required')
      backend.failNext('openClearanceWindow', refused)
      await user.click(badge())
      await user.click(within(popover()!).getByRole('button', { name: '인증 창 열기' }))
      expect(screen.getAllByRole('alert')).toHaveLength(1)
      expect(popover()).toContainElement(screen.getByRole('alert'))
    })

    it('답이 오기 전에 배너가 사라졌으면 초점을 두고 팝오버로 알린다', async () => {
      const { backend, user } = await startHeld(required, 'required')
      backend.failNext('openClearanceWindow', refused)
      const release = backend.hold('openClearanceWindow')
      await user.click(button('인증 창 열기'))
      await settle(() => backend.setQueueHold(null))
      await settle(release)
      expect(popover()).toContainElement(screen.getByRole('alert'))
      expect(queue()).toHaveFocus()
    })
  })
})

describe('보류 중인 작업 행', () => {
  const none = { completed: 0, total: null }
  const some = { completed: 18, total: 45 }
  it.each([
    [{ status: 'resolving', metadata: null }, '보류 중', '보류 중', '보류 중', null],
    [
      { status: 'downloading', progress: some },
      '보류 중',
      '이미지 18 / 45 · 40%',
      '보류 중, 이미지 45장 중 18장 완료, 40%',
      '18',
    ],
    [
      { status: 'downloading', progress: { completed: 7, total: null } },
      '보류 중',
      '이미지 7장 다운로드됨',
      '보류 중, 이미지 7장 다운로드됨, 전체 수량 미정',
      null,
    ],
    [{ status: 'downloading', progress: none }, '보류 중', '보류 중', '보류 중', '0'],
    [
      { status: 'queued', progress: some },
      '대기 중',
      '이미지 18 / 45 · 40%',
      '보류 중, 이미지 45장 중 18장 완료, 40%',
      '18',
    ],
    [{ status: 'queued' }, '대기 중', '대기 중', '대기 중', '0'],
    [
      { status: 'paused', progress: some },
      '일시정지',
      '이미지 18 / 45 · 40%',
      '일시정지됨, 이미지 45장 중 18장 완료, 40%',
      '18',
    ],
  ] satisfies [JobFields, string, string, string, string | null][])(
    '%j: 멈춘 진행률을 보여 준다',
    async (job, badgeText, readout, spoken, now) => {
      const backend = new MemoryBackend()
      // 자리를 모두 채워, 차례를 기다리는 작업이 시작되지 않게 한다.
      keepBusy(backend)
      backend.addJob({ metadata: metadata(), ...job })
      backend.setQueueHold(required)
      await start(backend)
      const row = rows()[0]!
      const bar = within(row).getByRole('progressbar')
      expect(row.querySelector('.pill')).toHaveTextContent(badgeText)
      expect(bar.nextSibling).toHaveTextContent(readout)
      expect(bar).toHaveAttribute('aria-valuetext', spoken)
      expect(bar.getAttribute('aria-valuenow')).toBe(now)
      expect(bar.querySelector('.indeterminate')).toBeNull()
      expect(row.textContent?.includes('작품 정보 확인 대기 중')).toBe('metadata' in job)
    },
  )

  it('일시정지와 취소는 바로 통하고, 재개하면 다시 보류되며, 풀리면 이어진다', async () => {
    const { backend, user } = await startHeld(required, 'idle', { progress: none })
    backend.addJob({ status: 'downloading', metadata: metadata({ title: 'Second' }), progress: none })
    await settle(() => backend.addJob({ status: 'completed' }))
    const badges = () => rows().map((row) => row.querySelector('.pill')!.textContent)
    expect(badges()).toEqual(['완료', '보류 중', '보류 중'])

    await user.click(button('일시정지: Quiet Harbor'))
    await user.click(button('취소: Second'))
    await settle(() => {})
    expect(badges()).toEqual(['완료', '취소', '일시정지'])

    await user.click(button('재개: Quiet Harbor'))
    await settle(() => {})
    expect(badges()).toEqual(['완료', '취소', '보류 중'])
    await settle(() => backend.setQueueHold(null))
    expect(badges()).toEqual(['완료', '취소', '확인 중'])
  })
})

describe('대기열 보류 알림', () => {
  const said = {
    required: '보안 인증이 필요해 다운로드를 보류했습니다. 인증을 마치면 자동으로 이어집니다.',
    rejected:
      '보안 인증을 마쳤지만 사이트에서 다시 인증을 요청해 다운로드를 보류했습니다. 인증 창을 다시 열어 주세요.',
    blocked:
      '서버 연결이 계속 실패해 다운로드를 보류했습니다. VPN이나 프록시 연결을 확인해 주세요. 연결되면 자동으로 이어집니다.',
    passed: '보안 인증이 완료되어 다운로드를 이어갑니다.',
    connected: '서버에 다시 연결되어 다운로드를 이어갑니다.',
    ready: '보안 인증이 완료되었습니다.',
    incomplete: '보안 인증이 완료되지 않았습니다. 인증 창을 다시 열어 주세요.',
    failed: '보안 인증 확인 실패: 알 수 없는 오류로 보안 인증을 확인하지 못했습니다.',
  }

  async function listenHeld(hold: QueueHold | null, state?: ClearanceState) {
    const started = await startHeld(hold, state)
    const { backend } = started
    return {
      ...started,
      heard: listen(),
      holdWith: (next: QueueHold | null) => settle(() => backend.setQueueHold(next)),
      become: (next: ClearanceState) => settle(() => backend.setClearance(next)),
    }
  }

  it.each([
    [null, required, said.required],
    [blocked, required, said.required],
    [null, rejected, said.rejected],
    [required, rejected, said.rejected],
    [null, blocked, said.blocked],
    [required, blocked, said.blocked],
    [required, null, said.passed],
    [rejected, null, said.passed],
    [blocked, null, said.connected],
  ])('%j에서 %j가 되면 한 번만 읽는다', async (before, after, message) => {
    const { backend, id, heard, holdWith } = await listenHeld(before)
    await holdWith(after)
    expect(heard).toEqual([message])
    await settle(() => backend.updateJob(id, { metadata: metadata() }))
    expect(heard).toHaveLength(1)
  })

  it('이어 갈 작업이 없으면 풀려도 읽지 않는다', async () => {
    const { backend, id, heard, holdWith } = await listenHeld(required)
    await settle(() => backend.updateJob(id, { status: 'paused' }))
    await holdWith(null)
    expect(heard).toEqual([])
  })

  it('읽은 뒤 3초 동안 진행률을 미룬다', async () => {
    vi.useFakeTimers({ toFake: ['performance'] })
    try {
      const { backend, id, heard, holdWith } = await listenHeld(blocked)
      const save = (completed: number) =>
        settle(() => backend.updateJob(id, { progress: { completed, total: 100 } }))
      await holdWith(null)
      vi.advanceTimersByTime(2999)
      await save(25)
      expect(heard).toEqual([said.connected])
      vi.advanceTimersByTime(1)
      await save(50)
      expect(heard).toHaveLength(2)
    } finally {
      vi.useRealTimers()
    }
  })

  describe('보안 인증 상태와의 순서', () => {
    const lift = (backend: MemoryBackend) => backend.setQueueHold(null)
    const pass = (backend: MemoryBackend) => backend.setClearance('ready')
    const orders = [
      ['스냅샷 먼저', [lift, pass]],
      ['인증 상태 먼저', [pass, lift]],
    ] as const

    describe.each(orders)('%s', (_, events) => {
      it.each(['따로', '한꺼번에'])('%s 와도 한 번만 읽고 팝오버를 열지 않는다', async (timing) => {
        const { backend, heard, become } = await listenHeld(required, 'checking')
        if (timing === '따로') for (const event of events) await settle(() => event(backend))
        else await settle(() => events.forEach((event) => event(backend)))
        expect(heard).toEqual([said.passed])
        expect(popover()).toBeNull()

        // 다음에 직접 마친 인증은 다시 읽는다.
        await become('verifying')
        await become('ready')
        expect(heard).toEqual([said.passed, said.ready])
        expect(popover()).toBeVisible()
      })

      it('기다리는 작업이 없었으면 인증 결과를 알린다', async () => {
        const { backend, id, heard } = await listenHeld(required, 'checking')
        await settle(() => backend.updateJob(id, { status: 'paused' }))
        for (const event of events) await settle(() => event(backend))
        expect(heard).toEqual([said.ready])
        expect(popover()).toBeVisible()
      })
    })

    it.each([
      ['required', said.incomplete],
      ['failed', said.failed],
    ] as const)('보류가 남은 채 %s가 되면 그 결과만 읽는다', async (state, message) => {
      const { heard, become } = await listenHeld(required, 'checking')
      await become(state)
      expect(heard).toEqual([message])
      expect(popover()).toBeNull()
    })
  })

  describe('설정이 열린 동안', () => {
    it('마지막 보류 소식 하나를 저장 결과와 끝난 작업 사이에 읽는다', async () => {
      const { backend, user, heard, holdWith } = await listenHeld(null)
      const ending = backend.addJob({ status: 'downloading' })
      await user.click(settingsButton())
      await holdWith(required)
      await settle(() => backend.updateJob(ending, { status: 'completed' }))
      await holdWith(blocked)
      expect(heard).toEqual([])
      await user.type(rootInput(), '2')
      await user.click(button('저장'))
      await settle(() => {})
      expect(heard).toEqual([
        `설정이 저장되었습니다. ${said.blocked} 다운로드 완료: Placeholder Title, 이미지 3장 저장됨.`,
      ])
    })

    it('걸렸다가 풀렸으면 읽지 않는다', async () => {
      const { user, heard, holdWith, become } = await listenHeld(null, 'checking')
      await user.click(settingsButton())
      await holdWith(required)
      await become('ready')
      await holdWith(null)
      await user.keyboard('{Escape}')
      expect(heard).toEqual([])
    })
  })
})
