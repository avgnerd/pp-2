import { screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ClearanceState, EngineError } from './backend'
import {
  badge,
  button,
  listen,
  popover,
  rootInput,
  settingsButton,
  settle,
  start,
  urlInput,
} from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const completed =
  '보안 인증이 완료되었습니다. 실패한 작품이 있으면 URL을 다시 추가할 수 있습니다.'
const incomplete =
  '보안 인증이 완료되지 않았습니다. 보안 인증 필요 버튼에서 인증 창을 다시 열 수 있습니다.'
const checkFailed =
  '보안 인증 확인 실패: 네트워크 연결 또는 시간 초과로 보안 인증을 확인하지 못했습니다.'
const openFailed = '인증 창 열기 실패: 앱 내부 오류로 인증 창을 열지 못했습니다.'
const jobDone = '다운로드 완료: Placeholder Title, 이미지 3장 저장됨.'
const settingsSaved = '설정이 저장되었습니다.'

const timedOut: EngineError = { code: 'network_error', message: 'timed out' }
const refused: EngineError = { code: 'internal_error', message: 'raw detail' }

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['performance'] })
})
afterEach(() => {
  vi.useRealTimers()
})

/** 다운로드 작업 하나가 진행 중인 채로 시작해, 읽히는 글을 모은다. */
async function listenFrom(state: ClearanceState) {
  const backend = new MemoryBackend()
  const id = backend.addJob({ status: 'downloading' })
  if (state !== 'idle') backend.setClearance(state)
  await start(backend)
  const heard = listen()
  const become = (next: ClearanceState) =>
    settle(() => backend.setClearance(next, next === 'failed' ? timedOut : undefined))
  return { backend, id, heard, become }
}

describe('보안 인증 알림', () => {
  it.each(['required', 'verifying', 'ready', 'failed'] as const)(
    '시작할 때 이미 %s이면 읽지 않는다',
    async (state) => {
      const backend = new MemoryBackend()
      backend.setClearance(state)
      await start(backend)
      expect(screen.getByRole('status')).toHaveTextContent(/^$/)
      expect(popover()).toBeNull()
    },
  )

  it.each([
    ['checking', 'ready', completed],
    ['verifying', 'ready', completed],
    ['idle', 'ready', completed],
    ['checking', 'failed', checkFailed],
    ['verifying', 'failed', checkFailed],
    ['verifying', 'required', incomplete],
    ['checking', 'required', incomplete],
  ] as const)('%s에서 %s가 되면 한 번만 읽는다', async (from, to, message) => {
    const { heard, become } = await listenFrom(from)
    await become(to)
    expect(heard).toEqual([message])
    expect(screen.getAllByRole('status')).toHaveLength(1)
    expect(screen.queryByRole('alert')).toBeNull()

    // 팝오버를 여닫아도 다시 읽지 않는다.
    const user = userEvent.setup()
    await user.click(badge())
    await user.click(badge())
    expect(heard).toHaveLength(1)
  })

  it.each([
    ['idle', 'required'],
    ['ready', 'required'],
    ['failed', 'required'],
    ['required', 'verifying'],
    ['verifying', 'checking'],
    ['checking', 'verifying'],
    ['verifying', 'idle'],
  ] as const)('%s에서 %s가 될 때는 읽지 않는다', async (from, to) => {
    const { heard, become } = await listenFrom(from)
    await become(to)
    expect(heard).toEqual([])
  })

  it('무시한 revision은 읽지 않는다', async () => {
    const { backend, heard } = await listenFrom('checking')
    await settle(() => backend.deliverClearance({ revision: 1, state: 'ready' }))
    expect(heard).toEqual([])
  })

  it('작업이 챌린지로 실패하면 그 작업의 실패만 읽는다', async () => {
    const { backend, id, heard } = await listenFrom('idle')
    await settle(() => {
      backend.setClearance('required')
      backend.updateJob(id, {
        status: 'failed',
        error: { code: 'clearance_unavailable', message: 'challenged' },
      })
    })
    expect(heard).toEqual([
      "다운로드 실패: Placeholder Title. 보안 인증이 필요합니다. 오른쪽 위 '보안 인증' 버튼에서 인증을 마친 뒤 URL을 다시 추가할 수 있습니다.",
    ])
  })

  it('동시에 끝난 작업과 이어서 읽는다', async () => {
    const { backend, id, heard } = await listenFrom('checking')
    await settle(() => {
      backend.setClearance('ready')
      backend.updateJob(id, { status: 'completed' })
    })
    expect(heard).toEqual([`${completed} ${jobDone}`])
  })

  it('읽은 뒤 3초 동안 진행률을 미룬다', async () => {
    const { backend, id, heard, become } = await listenFrom('checking')
    const save = (completed: number) =>
      settle(() => backend.updateJob(id, { progress: { completed, total: 100 } }))
    await become('ready')

    vi.advanceTimersByTime(2999)
    await save(25)
    expect(heard).toEqual([completed])

    vi.advanceTimersByTime(1)
    await save(50)
    expect(heard).toHaveLength(2)
  })

  it('인증 창 열기 거부는 팝오버에서만 알린다', async () => {
    const { backend, heard } = await listenFrom('required')
    const user = userEvent.setup()
    backend.failNext('openClearanceWindow', refused)
    await user.click(badge())
    await user.click(button('인증 창 열기'))
    expect(screen.getByRole('alert')).toBeVisible()
    expect(heard).toEqual([])
  })
})

describe('설정이 열린 동안의 보안 인증', () => {
  async function openSettings() {
    const user = userEvent.setup()
    await user.click(settingsButton())
    return user
  }

  it('배지만 바꾸고, 마지막 소식 하나를 닫을 때 읽는다', async () => {
    const { heard, become } = await listenFrom('checking')
    const user = await openSettings()
    await become('failed')
    await become('verifying')
    await become('ready')

    expect(badge()).toHaveTextContent('보안 인증 완료')
    expect(popover()).toBeNull()
    expect(heard).toEqual([])
    expect(rootInput()).toHaveFocus()

    await user.keyboard('{Escape}')
    expect(heard).toEqual([completed])
    expect(popover()).toBeNull()
    expect(settingsButton()).toHaveFocus()

    await openSettings()
    await user.keyboard('{Escape}')
    expect(heard).toHaveLength(1)
  })

  it('저장 결과, 보안 인증, 끝난 작업 순으로 한 번에 읽는다', async () => {
    const { backend, id, heard, become } = await listenFrom('checking')
    const user = await openSettings()
    await settle(() => backend.updateJob(id, { status: 'completed' }))
    await become('ready')
    await user.type(rootInput(), '2')
    await user.click(button('저장'))
    await settle(() => {})
    expect(heard).toEqual([`${settingsSaved} ${completed} ${jobDone}`])
  })

  it.each([
    ['ready', 'required'],
    ['ready', 'checking'],
    ['ready', 'idle'],
    ['failed', 'verifying'],
    ['failed', 'checking'],
    ['failed', 'required'],
    ['required', 'verifying'],
  ] as const)('%s 소식은 닫을 때 %s이면 버린다', async (news, state) => {
    const { heard, become } = await listenFrom('checking')
    const user = await openSettings()
    await become(news)
    await become(state)
    await user.keyboard('{Escape}')
    expect(heard).toEqual([])
  })

  it('인증을 마치지 않았다는 소식은 닫을 때도 required이면 읽는다', async () => {
    const { heard, become } = await listenFrom('verifying')
    const user = await openSettings()
    await become('required')
    await user.keyboard('{Escape}')
    expect(heard).toEqual([incomplete])
  })

  it('설정을 닫은 뒤의 변화는 다시 바로 읽고 팝오버를 연다', async () => {
    const { heard, become } = await listenFrom('checking')
    const user = await openSettings()
    await user.keyboard('{Escape}')
    await become('ready')
    expect(heard).toEqual([completed])
    expect(popover()).toBeVisible()
  })

  /** 인증 창 열기를 요청하고, 응답이 오기 전에 설정을 연다. */
  async function openSettingsWhileOpening() {
    const { backend, heard, become } = await listenFrom('idle')
    const user = userEvent.setup()
    backend.failNext('openClearanceWindow', refused)
    const release = backend.hold('openClearanceWindow')
    await user.click(badge())
    await user.click(button('인증 창 열기'))
    await openSettings()
    return { backend, heard, become, user, release }
  }

  it('열기 거부는 상태가 idle이어도 닫을 때 읽는다', async () => {
    const { user, heard, release } = await openSettingsWhileOpening()
    await settle(release)
    expect(popover()).toBeNull()
    expect(screen.queryByRole('alert')).toBeNull()
    expect(heard).toEqual([])

    await user.keyboard('{Escape}')
    expect(heard).toEqual([openFailed])
    expect(popover()).toBeNull()
  })

  it('설정을 먼저 닫았으면 거부를 팝오버로 알린다', async () => {
    const { user, heard, release } = await openSettingsWhileOpening()
    await user.keyboard('{Escape}')
    await settle(release)
    expect(popover()).toContainElement(screen.getByRole('alert'))
    expect(settingsButton()).toHaveFocus()
    expect(heard).toEqual([])
  })

  it('입력하던 글과 초점을 건드리지 않는다', async () => {
    const { become } = await listenFrom('checking')
    const user = userEvent.setup()
    await user.click(urlInput())
    await user.paste('draft')
    await become('ready')
    expect(popover()).toBeVisible()
    expect(urlInput()).toHaveFocus()
    await user.keyboard('!')
    expect(urlInput()).toHaveValue('draft!')
  })
})
