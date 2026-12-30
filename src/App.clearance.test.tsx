import { cleanup, fireEvent, screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import type { ClearanceState, EngineError } from './backend'
import {
  badge,
  button,
  popover,
  settingsButton,
  settingsDialog,
  settle,
  start,
  submitButton,
  urlInput,
} from './test/app'
import { dragOnto, linkDrag, send } from './test/drag'
import { MemoryBackend } from './test/memoryBackend'

const refused: EngineError = { code: 'internal_error', message: 'raw detail' }
const failure: EngineError = { code: 'network_error', message: 'timed out' }

async function startIn(state: ClearanceState, error?: EngineError) {
  const backend = new MemoryBackend()
  if (state !== 'idle') backend.setClearance(state, error)
  const user = await start(backend)
  return { backend, user }
}

/** 배지로 팝오버를 열어 둔 채 시작한다. */
async function startOpen(state: ClearanceState, error?: EngineError) {
  const started = await startIn(state, error)
  await started.user.click(badge())
  return started
}

describe('보안 인증 배지', () => {
  it.each([
    ['idle', '보안 인증', '보안 인증'],
    ['required', '보안 인증 필요', '보안 인증 필요'],
    ['verifying', '인증 창 열림', '보안 인증: 인증 창 열림'],
    ['checking', '보안 인증 확인 중', '보안 인증 확인 중'],
    ['ready', '보안 인증 완료', '보안 인증 완료'],
    ['failed', '보안 인증 실패', '보안 인증 실패'],
  ] as const)('%s 상태를 시작할 때 읽어 "%s"로 보여 준다', async (state, label, name) => {
    await startIn(state, state === 'failed' ? failure : undefined)

    expect(badge()).toHaveTextContent(new RegExp(`^${label}$`))
    expect(badge()).toHaveAccessibleName(name)
    expect(badge().querySelector('[aria-hidden="true"]')).not.toBeNull()
    expect(badge()).toHaveAttribute('aria-expanded', 'false')
    expect(popover()).toBeNull()
    expect(urlInput()).toHaveFocus()
  })

  it('화면이 준비될 때까지 기본 문구로 비활성이다', async () => {
    const backend = new MemoryBackend()
    backend.setClearance('required')
    const release = backend.hold('listJobs')
    await start(backend)
    expect(badge()).toHaveTextContent(/^보안 인증$/)
    expect(badge()).toBeDisabled()

    await settle(release)
    expect(badge()).toHaveTextContent('보안 인증 필요')
    expect(badge()).toBeEnabled()
  })

  it('시작 오류에서는 비활성이고, 다시 연결하면 상태를 읽는다', async () => {
    const backend = new MemoryBackend()
    backend.setClearance('required')
    backend.failNext('listJobs', 'IPC error')
    const user = await start(backend)
    expect(badge()).toHaveTextContent(/^보안 인증$/)
    expect(badge()).toBeDisabled()

    await user.click(button('다시 연결'))
    await settle(() => {})
    expect(badge()).toHaveTextContent('보안 인증 필요')
  })

  it('상태를 읽지 못해도 다운로드 화면은 뜨고, 이후의 변화를 따른다', async () => {
    const backend = new MemoryBackend()
    backend.setClearance('required')
    backend.failNext('getClearanceStatus', 'IPC error')
    await start(backend)
    expect(urlInput()).toHaveFocus()
    expect(screen.queryByRole('alert')).toBeNull()
    expect(badge()).toHaveTextContent(/^보안 인증$/)
    expect(badge()).toBeEnabled()

    await settle(() => backend.setClearance('ready'))
    expect(badge()).toHaveTextContent('보안 인증 완료')
  })

  it('구독하지 못해도 첫 상태를 읽고, 배지를 누르면 다시 구독한다', async () => {
    const backend = new MemoryBackend()
    backend.setClearance('required')
    backend.failNext('onClearanceChanged', 'IPC error')
    const user = await start(backend)
    expect(badge()).toHaveTextContent('보안 인증 필요')
    expect(backend.clearanceSubscriptions).toBe(0)

    // 듣지 못한 변화는 다시 조회해야 알 수 있다.
    await settle(() => backend.setClearance('verifying'))
    expect(badge()).toHaveTextContent('보안 인증 필요')
    await user.click(badge())
    await settle(() => {})
    expect(badge()).toHaveTextContent('인증 창 열림')
    expect(popover()).toHaveAccessibleName('인증 창 열림')

    await settle(() => backend.setClearance('ready'))
    expect(badge()).toHaveTextContent('보안 인증 완료')
  })

  it('조회만 실패했으면 배지를 누를 때 조회만 다시 한다', async () => {
    const backend = new MemoryBackend()
    backend.setClearance('required')
    backend.failNext('getClearanceStatus', 'IPC error')
    const user = await start(backend)
    await user.click(badge())
    await settle(() => {})
    expect(badge()).toHaveTextContent('보안 인증 필요')
    expect(backend.clearanceSubscriptions).toBe(1)
  })

  it('배지를 여러 번 눌러도 구독은 하나다', async () => {
    const backend = new MemoryBackend()
    backend.failNext('onClearanceChanged', 'IPC error')
    const user = await start(backend)
    const release = backend.hold('onClearanceChanged')
    await user.click(badge())
    await user.click(badge())
    await settle(release)
    await user.click(badge())
    await settle(() => {})
    expect(backend.clearanceSubscriptions).toBe(1)
  })

  it('구독에 실패하고 첫 조회를 기다리는 동안 누른 배지도 다시 구독한다', async () => {
    const backend = new MemoryBackend()
    backend.setClearance('required')
    backend.failNext('onClearanceChanged', 'IPC error')
    const release = backend.hold('getClearanceStatus')
    const user = await start(backend)
    // 보류한 응답은 이보다 오래된 상태를 담고 있다.
    await settle(() => backend.setClearance('verifying'))
    await user.click(badge())
    await settle(release)
    expect(badge()).toHaveTextContent('인증 창 열림')
    expect(backend.clearanceSubscriptions).toBe(1)

    await settle(() => backend.setClearance('ready'))
    expect(badge()).toHaveTextContent('보안 인증 완료')

    cleanup()
    expect(backend.clearanceSubscriptions).toBe(0)
  })

  it('구독이 거부되기 전에 누른 배지도 다시 구독한다', async () => {
    const backend = new MemoryBackend()
    backend.failNext('onClearanceChanged', 'IPC error')
    const release = backend.hold('onClearanceChanged')
    const user = await start(backend)
    await user.click(badge())
    await settle(release)
    expect(backend.clearanceSubscriptions).toBe(1)
    await settle(() => backend.setClearance('required'))
    expect(badge()).toHaveTextContent('보안 인증 필요')
  })

  it('다시 시도하기 전에 화면이 사라지면 구독하지 않는다', async () => {
    const backend = new MemoryBackend()
    backend.failNext('onClearanceChanged', 'IPC error')
    const subscribe = vi.spyOn(backend, 'onClearanceChanged')
    const release = backend.hold('getClearanceStatus')
    const user = await start(backend)
    await user.click(badge())
    cleanup()
    await settle(release)
    // 구독했다가 바로 끝내도 남은 수는 0이므로, 부른 횟수를 본다.
    expect(subscribe).toHaveBeenCalledTimes(1)
    expect(backend.clearanceSubscriptions).toBe(0)
  })

  it('화면이 사라지면 구독을 끝낸다', async () => {
    const backend = new MemoryBackend()
    await start(backend)
    expect(backend.clearanceSubscriptions).toBe(1)
    cleanup()
    expect(backend.clearanceSubscriptions).toBe(0)
  })

  it('구독이 끝나기 전에 화면이 사라져도 구독을 남기지 않는다', async () => {
    const backend = new MemoryBackend()
    const release = backend.hold('onClearanceChanged')
    await start(backend)
    expect(backend.clearanceSubscriptions).toBe(1)
    cleanup()
    await settle(release)
    expect(backend.clearanceSubscriptions).toBe(0)
  })

  it('늦게 도착한 첫 응답보다 먼저 온 이벤트를 따른다', async () => {
    const backend = new MemoryBackend()
    backend.setClearance('required')
    const release = backend.hold('getClearanceStatus')
    await start(backend)
    await settle(() => backend.setClearance('verifying'))
    await settle(release)
    expect(badge()).toHaveTextContent('인증 창 열림')
  })

  it('같거나 오래된 revision은 무시한다', async () => {
    const { backend } = await startIn('required')
    await settle(() => backend.setClearance('checking'))
    for (const revision of [1, 2]) {
      await settle(() => backend.deliverClearance({ revision, state: 'ready' }))
      expect(badge()).toHaveTextContent('보안 인증 확인 중')
    }
    expect(popover()).toBeNull()
  })
})

describe('보안 인증 팝오버', () => {
  it.each([
    [
      'idle',
      '보안 인증',
      [
        '아직 사이트에서 보안 인증을 요청하지 않았습니다. 필요하면 인증 창을 미리 열어 사이트 접속을 확인할 수 있습니다.',
      ],
      '인증 창 열기',
    ],
    [
      'required',
      '보안 인증 필요',
      [
        '사이트에서 보안 인증을 요청했습니다. 인증 창에서 인증을 마쳐 주세요. 완료되면 보류된 다운로드 작업이 자동으로 이어집니다.',
      ],
      '인증 창 열기',
    ],
    [
      'verifying',
      '인증 창 열림',
      [
        '열린 인증 창에서 보안 인증을 마쳐 주세요. 그다음 앱이 결과를 확인합니다.',
        '인증 요청으로 열린 창은 통과하면 자동으로 닫힙니다. 직접 연 창은 인증을 마친 뒤 닫아 주세요.',
      ],
      '인증 창 앞으로 가져오기',
    ],
    [
      'checking',
      '보안 인증 확인 중',
      [
        '사이트에 정상적으로 접속할 수 있는지 확인하는 중입니다. 네트워크 상태에 따라 시간이 조금 걸릴 수 있습니다.',
      ],
      '확인 중...',
    ],
    [
      'ready',
      '보안 인증 완료',
      [
        '이제 사이트에 접속할 수 있습니다. 보류된 다운로드 작업이 있으면 자동으로 이어집니다.',
      ],
      '인증 창 열기',
    ],
    [
      'failed',
      '보안 인증 실패',
      [
        '네트워크 연결 문제나 시간 초과로 보안 인증을 확인하지 못했습니다.',
        '인증 창을 다시 열어 보안 인증을 마쳐 주세요. 완료되면 보류된 다운로드 작업이 자동으로 이어집니다.',
      ],
      '인증 창 다시 열기',
    ],
  ] as const)('%s 상태를 설명하고 할 일을 준다', async (state, title, body, action) => {
    await startOpen(state, state === 'failed' ? failure : undefined)

    const region = screen.getByRole('region', { name: title })
    expect(region).toBe(popover())
    expect(region).toHaveFocus()
    expect(region).toHaveAccessibleDescription(body.join(' '))
    expect(within(region).getByRole('heading', { name: title })).toBeVisible()
    for (const paragraph of body) expect(within(region).getByText(paragraph)).toBeVisible()
    expect(within(region).getAllByRole('button').map((item) => item.textContent)).toEqual(['', action])
    expect(badge()).toHaveAttribute('aria-expanded', 'true')
  })

  it.each([
    ['challenge_required', {}, '앱으로 접속하자 사이트에서 보안 인증을 다시 요청했습니다.'],
    ['access_denied', {}, '사이트에서 접근을 거부했습니다. 보안 인증 문제가 아닌 접근 차단일 수 있습니다.'],
    [
      'connection_reset_exhausted',
      {},
      '보안 인증을 확인하는 동안 서버 연결이 계속 끊어졌습니다. 네트워크 상태를 확인한 뒤 다시 시도해 주세요.',
    ],
    ['network_error', {}, '네트워크 연결 문제나 시간 초과로 보안 인증을 확인하지 못했습니다.'],
    [
      'rate_limited',
      { retryAfterSeconds: 30 },
      '서버 요청 제한으로 보안 인증을 확인하지 못했습니다. 약 30초 후 다시 시도해 주세요.',
    ],
    [
      'rate_limited',
      { retryAfterSeconds: 3600 },
      '서버 요청 제한으로 보안 인증을 확인하지 못했습니다. 약 1시간 후 다시 시도해 주세요.',
    ],
    [
      'rate_limited',
      { retryAfterSeconds: 0 },
      '서버 요청 제한으로 보안 인증을 확인하지 못했습니다. 잠시 후 다시 시도해 주세요.',
    ],
    [
      'http_error',
      { status: 502 },
      '보안 인증을 확인하는 중 서버가 오류로 응답했습니다. (HTTP 502)',
    ],
    ['http_error', {}, '보안 인증을 확인하는 중 서버가 오류로 응답했습니다.'],
    ['not_found', {}, '보안 인증 확인 주소를 사이트에서 찾을 수 없습니다.'],
    ['unexpected_content', {}, '보안 인증을 확인하는 중 서버에서 예상과 다른 형식의 응답을 받았습니다.'],
    ['configuration_error', {}, '앱의 사이트 주소 설정이 올바르지 않아 보안 인증을 확인할 수 없습니다.'],
    ['internal_error', {}, '앱 내부 오류로 보안 인증을 확인하지 못했습니다.'],
    ['brand_new_code', {}, '알 수 없는 오류로 보안 인증을 확인하지 못했습니다.'],
    ['toString', {}, '알 수 없는 오류로 보안 인증을 확인하지 못했습니다.'],
  ])('확인 실패 %s %j의 이유를 알려 준다', async (code, fields, message) => {
    await startOpen('failed', { code, message: 'raw detail', path: 'C:\\clearance', ...fields })

    const region = within(popover()!)
    expect(region.getByText(message)).toBeVisible()
    expect(region.getByText(`${code} · raw detail`)).toHaveAttribute('lang', 'en')
    expect(region.getByText('C:\\clearance').parentElement).toHaveTextContent('문제 경로:')
    expect(popover()).not.toHaveAccessibleDescription(expect.stringContaining('raw detail'))
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('오류 없이 온 실패도 설명한다', async () => {
    await startOpen('failed')
    expect(popover()).toHaveTextContent('알 수 없는 오류로 보안 인증을 확인하지 못했습니다.')
    expect(popover()!.querySelector('[lang="en"]')).toBeNull()
  })

  it('배지 다음, 설정 앞에서 Tab으로 지나간다', async () => {
    const { user } = await startOpen('required')
    badge().focus()
    for (const next of ['닫기', '인증 창 열기', '설정']) {
      await user.tab()
      expect(button(next)).toHaveFocus()
    }
    await user.tab()
    expect(urlInput()).toHaveFocus()
    expect(popover()).toBeVisible()
  })

  describe('닫기', () => {
    it.each(['{Enter}', ' '])('배지에서 %j 키로 열고 닫는다', async (key) => {
      const { user } = await startIn('idle')
      await user.tab({ shift: true })
      await user.tab({ shift: true })
      expect(badge()).toHaveFocus()

      await user.keyboard(key)
      expect(popover()).toHaveFocus()

      await user.tab({ shift: true })
      expect(badge()).toHaveFocus()
      await user.keyboard(key)
      expect(popover()).toBeNull()
      expect(badge()).toHaveFocus()
    })

    it('배지를 다시 눌러 닫는다', async () => {
      const { user } = await startOpen('idle')
      await user.click(badge())
      expect(popover()).toBeNull()
      expect(badge()).toHaveFocus()
      expect(badge()).toHaveAttribute('aria-expanded', 'false')
    })

    it('닫기 버튼과 Escape는 초점을 배지로 돌려준다', async () => {
      const { user } = await startOpen('idle')
      await user.click(button('닫기'))
      expect(popover()).toBeNull()
      expect(badge()).toHaveFocus()

      await user.keyboard('{Enter}')
      expect(popover()).toHaveFocus()
      await user.keyboard('{Escape}')
      expect(popover()).toBeNull()
      expect(badge()).toHaveFocus()
    })

    it('입력란에서 누른 Escape는 초점과 글을 그대로 두고 결과까지 닫는다', async () => {
      const { user, backend } = await startIn('verifying')
      await user.paste('nothing here')
      await user.keyboard('{Enter}')
      expect(button('결과 닫기')).toBeVisible()
      await settle(() => backend.setClearance('ready'))
      expect(popover()).toBeVisible()

      await user.keyboard('{Escape}')
      expect(popover()).toBeNull()
      expect(screen.queryByRole('button', { name: '결과 닫기' })).toBeNull()
      expect(urlInput()).toHaveFocus()
      expect(urlInput()).toHaveValue('nothing here')
    })

    it('한글 조합을 끝내는 Escape에는 닫히지 않는다', async () => {
      await startOpen('idle')
      for (const composing of [{ isComposing: true }, { keyCode: 229 }]) {
        await settle(() => fireEvent.keyDown(popover()!, { key: 'Escape', ...composing }))
        expect(popover()).toBeVisible()
      }
    })

    it('바깥을 누르면 닫히고, 누른 것은 그대로 동작한다', async () => {
      const { user, backend } = await startIn('idle')
      await user.paste('https://hentaipaw.com/articles/5')
      await user.click(badge())
      await user.click(popover()!)
      expect(popover()).toBeVisible()

      await user.click(submitButton())
      expect(popover()).toBeNull()
      expect(backend.submissions).toEqual(['https://hentaipaw.com/articles/5'])

      await user.click(badge())
      await user.click(urlInput())
      expect(popover()).toBeNull()
      expect(urlInput()).toHaveFocus()
    })

    it('Ctrl+L은 닫고 입력란의 글을 모두 선택한다', async () => {
      const { user } = await startIn('idle')
      await user.paste('draft')
      await user.click(badge())
      await user.keyboard('{Control>}l{/Control}')
      expect(popover()).toBeNull()
      expect(urlInput()).toHaveFocus()
      expect((urlInput() as HTMLTextAreaElement).selectionEnd).toBe(5)
      expect((urlInput() as HTMLTextAreaElement).selectionStart).toBe(0)
    })

    it('설정을 열면 닫히고, 설정을 닫아도 다시 열리지 않는다', async () => {
      const { user } = await startOpen('required')
      settingsButton().focus()
      await user.keyboard('{Enter}')
      expect(settingsDialog()).toBeVisible()
      expect(popover()).toBeNull()

      await user.keyboard('{Escape}')
      expect(popover()).toBeNull()
      expect(settingsButton()).toHaveFocus()
    })

    it('창 위로 무언가를 끌어오면 닫힌다', async () => {
      await startOpen('idle')
      await dragOnto(document.body, linkDrag('https://hentaipaw.com/articles/5'))
      expect(popover()).toBeNull()
    })

    it('끌어오는 동안 저절로 열렸으면 놓을 때 닫힌다', async () => {
      const { backend } = await startIn('checking')
      const drag = linkDrag('https://hentaipaw.com/articles/5')
      await dragOnto(document.body, drag)
      await settle(() => backend.setClearance('ready'))
      expect(popover()).toBeVisible()
      await send('drop', document.body, drag)
      expect(popover()).toBeNull()
      expect(backend.submissions).toHaveLength(1)
    })

    it('다른 창으로 옮겨 가도 닫히지 않는다', async () => {
      await startOpen('required')
      await settle(() => fireEvent.blur(window))
      expect(popover()).toBeVisible()
    })
  })

  describe('저절로 열기', () => {
    it.each([
      ['verifying', 'ready'],
      ['verifying', 'failed'],
      ['checking', 'ready'],
      ['checking', 'failed'],
    ] as const)('%s에서 %s가 되면 초점을 두고 연다', async (from, to) => {
      const { backend } = await startIn(from)
      await settle(() => backend.setClearance(to))
      expect(popover()).toBeVisible()
      expect(urlInput()).toHaveFocus()
    })

    it.each([
      ['idle', 'required'],
      ['ready', 'required'],
      ['failed', 'required'],
      ['checking', 'required'],
      ['required', 'verifying'],
      ['verifying', 'checking'],
      ['verifying', 'idle'],
    ] as const)('%s에서 %s가 될 때는 열지 않는다', async (from, to) => {
      const { backend } = await startIn(from)
      await settle(() => backend.setClearance(to))
      expect(popover()).toBeNull()
    })
  })
})

describe('인증 창 열기', () => {
  it('요청하는 동안 한 번만 부르고, 열리면 팝오버가 진행 상황을 따른다', async () => {
    const { backend, user } = await startOpen('required')
    const release = backend.hold('openClearanceWindow')
    await user.click(button('인증 창 열기'))

    const waiting = button('창 여는 중...')
    expect(waiting).toHaveAttribute('aria-disabled', 'true')
    expect(waiting).toHaveAttribute('aria-busy', 'true')
    expect(waiting).toHaveFocus()
    await user.click(waiting)
    await user.keyboard('{Enter}')
    expect(backend.clearanceWindowRequests).toBe(1)

    await settle(release)
    expect(popover()).toHaveAccessibleName('인증 창 열림')
    const bringForward = button('인증 창 앞으로 가져오기')
    expect(bringForward).toHaveFocus()
    expect(bringForward).not.toHaveAttribute('aria-disabled')
    await user.click(bringForward)
    expect(backend.clearanceWindowRequests).toBe(2)

    await settle(() => backend.setClearance('checking'))
    expect(button('확인 중...')).toHaveFocus()
    await settle(() => backend.setClearance('ready'))
    expect(popover()).toHaveAccessibleName('보안 인증 완료')
    expect(button('인증 창 열기')).toHaveFocus()
  })

  it('확인하는 동안에는 열지 않는다', async () => {
    const { backend, user } = await startOpen('checking')
    expect(button('확인 중...')).toHaveAttribute('aria-disabled', 'true')
    expect(button('확인 중...')).toHaveAttribute('aria-busy', 'true')
    await user.click(button('확인 중...'))
    expect(backend.clearanceWindowRequests).toBe(0)
  })

  it.each([
    ['configuration_error', '앱의 사이트 주소 설정이 올바르지 않아 인증 창을 열 수 없습니다.'],
    [
      'io_error',
      '인증 창 데이터 폴더에 접근하지 못해 창을 열 수 없습니다. 폴더 권한이나 디스크 공간을 확인해 주세요.',
    ],
    [
      'storage_error',
      '앱 데이터에 접근하지 못해 인증 창을 열 수 없습니다. 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
    ],
    ['clearance_unavailable', '이 환경에서는 보안 인증 창을 열 수 없습니다.'],
    ['internal_error', '앱 내부 오류로 인증 창을 열지 못했습니다.'],
    ['network_error', '인증 창을 열지 못했습니다.'],
  ])('%s로 거부되면 상태를 바꾸지 않고 이유를 알린다', async (code, message) => {
    const { backend, user } = await startOpen('required')
    backend.failNext('openClearanceWindow', { code, message: 'raw detail', path: 'C:\\clearance' })
    await user.click(button('인증 창 열기'))

    expect(screen.getByRole('alert')).toHaveTextContent(message, { normalizeWhitespace: true })
    expect(popover()).toContainElement(screen.getByRole('alert'))
    expect(screen.getByText('C:\\clearance')).toBeVisible()
    expect(screen.getByText(`${code} · raw detail`)).toHaveAttribute('lang', 'en')
    expect(badge()).toHaveTextContent('보안 인증 필요')
    expect(button('인증 창 열기')).toHaveFocus()
  })

  it('서비스가 응답하지 않으면 그렇게 알린다', async () => {
    const { backend, user } = await startOpen('required')
    backend.failNext('openClearanceWindow', 'IPC error: no answer')
    await user.click(button('인증 창 열기'))
    expect(screen.getByRole('alert')).toHaveTextContent('다운로더 서비스가 응답하지 않습니다.')
    expect(screen.getByText('IPC error: no answer')).toHaveAttribute('lang', 'en')
  })

  it('다시 시도하면 오류를 지우고, 같은 오류도 새로 알린다', async () => {
    const { backend, user } = await startOpen('required')
    backend.failNext('openClearanceWindow', refused)
    backend.failNext('openClearanceWindow', refused)
    await user.click(button('인증 창 열기'))
    const first = screen.getByRole('alert')

    const release = backend.hold('openClearanceWindow')
    await user.click(button('인증 창 열기'))
    expect(screen.queryByRole('alert')).toBeNull()
    await settle(release)
    expect(screen.getByRole('alert')).not.toBe(first)
  })

  it.each([
    ['verifying', false],
    ['checking', false],
    ['ready', false],
    ['failed', true],
    ['idle', true],
  ] as const)('거부 오류가 있을 때 %s가 되면 오류가 남는지: %s', async (state, stays) => {
    const { backend, user } = await startOpen('required')
    backend.failNext('openClearanceWindow', refused)
    await user.click(button('인증 창 열기'))
    await settle(() => backend.setClearance(state))
    expect(screen.queryAllByRole('alert')).toHaveLength(stays ? 1 : 0)
  })

  it('팝오버를 닫으면 오류를 지운다', async () => {
    const { backend, user } = await startOpen('required')
    backend.failNext('openClearanceWindow', refused)
    await user.click(button('인증 창 열기'))
    await user.keyboard('{Escape}')
    await user.click(badge())
    expect(popover()).toBeVisible()
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('응답 전에 닫혔으면 초점을 두고 다시 열어 알린다', async () => {
    const { backend, user } = await startOpen('required')
    backend.failNext('openClearanceWindow', refused)
    const release = backend.hold('openClearanceWindow')
    await user.click(button('인증 창 열기'))
    await user.click(urlInput())
    expect(popover()).toBeNull()

    await settle(release)
    expect(popover()).toContainElement(screen.getByRole('alert'))
    expect(urlInput()).toHaveFocus()
  })
})
