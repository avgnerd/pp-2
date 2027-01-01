import { fireEvent, screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import type { ProxySettings } from './backend'
import {
  button,
  limitSelect,
  modeRadio,
  rootInput,
  settingsButton,
  settingsDialog,
  settle,
  sidecarsCheckbox,
  startInSettings,
  templateInput,
} from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const scopeHelp =
  '프록시 설정을 바꿔 저장하면 바로 적용되며, 진행 중인 요청은 새 설정으로 다시 보냅니다. 열려 있던 인증 창은 닫히고, 보안 인증이 다시 필요할 수 있습니다.'
const addressHelp =
  '호스트:포트 형식으로 입력해 주세요. (예: 127.0.0.1:7890, IPv6는 [::1]:7890) 계정이 필요한 프록시는 지원하지 않습니다.'
const unsaved = '저장하지 않은 변경 사항이 있습니다.'

const system = () => modeRadio('시스템 기본값')
const direct = () => modeRadio('직접 연결')
const http = () => modeRadio('HTTP')
const socks5 = () => modeRadio('SOCKS5')
const address = () => screen.getByRole('textbox', { name: '프록시 주소' })
const noAddress = () =>
  expect(screen.queryByRole('textbox', { name: '프록시 주소' })).not.toBeInTheDocument()

function saved(proxy: ProxySettings) {
  const backend = new MemoryBackend()
  backend.settings = { ...backend.settings, proxy }
  return backend
}

describe('프록시 설정', () => {
  it('네 방식과 안내를 보여 주고, 기본은 시스템 기본값이며 주소를 묻지 않는다', async () => {
    await startInSettings(new MemoryBackend())

    const region = within(screen.getByRole('region', { name: '프록시' }))
    const group = region.getByRole('group', { name: '연결 방식' })
    expect(group).toHaveAccessibleDescription(scopeHelp)
    expect(region.getByText(scopeHelp)).toBeVisible()
    expect(within(group).getAllByRole('radio')).toEqual([system(), direct(), http(), socks5()])
    expect(system()).toBeChecked()
    expect(system()).toHaveAccessibleDescription(
      'Windows에 수동으로 설정한 프록시와 예외 목록을 따릅니다. 자동 프록시 설정은 지원하지 않습니다.',
    )
    expect(direct()).toHaveAccessibleDescription(
      '시스템 프록시 설정을 무시하고 사이트에 직접 연결합니다.',
    )
    for (const radio of [http(), socks5()]) expect(radio).not.toHaveAttribute('aria-describedby')
    noAddress()
  })

  it('저장된 방식과 주소를 보여 준다', async () => {
    await startInSettings(saved({ mode: 'socks5', address: '[::1]:7890' }))

    expect(socks5()).toBeChecked()
    expect(address()).toHaveValue('[::1]:7890')
    expect(address()).toHaveAttribute('dir', 'ltr')
    expect(address()).toHaveAttribute('placeholder', '127.0.0.1:7890')
    expect(address()).toHaveAccessibleDescription(addressHelp)
    expect(button('저장')).toBeDisabled()
  })

  it('화살표로 골라도 초점은 라디오에 남고, 미리보기는 다시 만들지 않는다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    const preview = vi.spyOn(backend, 'previewOutputPath')

    await user.click(system())
    await user.keyboard('{ArrowDown}')
    expect(direct()).toBeChecked()
    expect(button('저장')).toBeEnabled()
    await user.keyboard('{ArrowDown}')
    expect(http()).toBeChecked()
    expect(http()).toHaveFocus()
    expect(address()).toHaveValue('')
    await user.type(address(), 'a')
    await user.click(system())
    expect(button('저장')).toBeDisabled()
    expect(preview).not.toHaveBeenCalled()
  })

  it('주소가 비어 있으면 저장할 수 없지만, 닫기 전에는 묻는다', async () => {
    const backend = new MemoryBackend()
    const update = vi.spyOn(backend, 'updateSettings')
    const user = await startInSettings(backend)
    await user.click(http())
    await user.click(sidecarsCheckbox())
    await user.type(address(), '  ')
    expect(button('저장')).toBeDisabled()
    await user.keyboard('{Enter}')
    expect(update).not.toHaveBeenCalled()

    await user.keyboard('{Escape}')
    expect(screen.getByText(unsaved)).toBeVisible()
    await user.type(address(), '프록시')
    expect(screen.queryByText(unsaved)).toBeNull()
    expect(address()).toHaveFocus()
    // 형식은 엔진이 판정하므로 빈 값만 막는다.
    expect(button('저장')).toBeEnabled()

    await user.clear(rootInput())
    expect(button('저장')).toBeDisabled()
  })

  it('방식을 바꿨다가 돌아와도 입력하던 주소가 남고, 닫으면 잊는다', async () => {
    const backend = saved({ mode: 'http', address: 'proxy.example:80' })
    const user = await startInSettings(backend)

    await user.click(direct())
    noAddress()
    expect(button('저장')).toBeEnabled()
    await user.click(http())
    expect(address()).toHaveValue('proxy.example:80')
    expect(button('저장')).toBeDisabled()

    await user.type(address(), '80')
    for (const other of [socks5, system, direct]) {
      await user.click(other())
      await user.click(http())
      expect(address()).toHaveValue('proxy.example:8080')
    }

    await user.keyboard('{Escape}')
    await user.click(button('저장하지 않고 닫기'))
    await user.click(settingsButton())
    expect(address()).toHaveValue('proxy.example:80')
  })

  it('숨긴 주소는 변경으로 치지 않고 저장할 때도 보내지 않는다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.click(http())
    await user.type(address(), '127.0.0.1:7890')
    await user.click(system())
    expect(button('저장')).toBeDisabled()
    await user.keyboard('{Escape}')
    expect(settingsDialog()).toBeNull()

    await user.click(settingsButton())
    await user.click(http())
    await user.type(address(), '127.0.0.1:7890')
    await user.click(direct())
    await user.click(button('저장'))
    expect(backend.settings.proxy).toEqual({ mode: 'direct', address: '' })
    await user.click(settingsButton())
    expect(direct()).toBeChecked()
    await user.click(http())
    expect(address()).toHaveValue('')
  })

  it('폴더를 고르고 저장하는 동안 바꿀 수 없고, 아홉 값을 함께 저장한다', async () => {
    const backend = new MemoryBackend()
    backend.folderToPick = 'E:\\만화'
    const user = await startInSettings(backend)
    const locked = () => {
      for (const radio of [system(), direct(), http(), socks5()]) expect(radio).toBeDisabled()
      expect(address()).toHaveAttribute('readonly')
      expect(address()).toBeEnabled()
    }
    await user.click(socks5())
    await user.click(address())
    await user.paste(' [::1]:7890 ')

    const releasePicker = backend.hold('pickDownloadRoot')
    await user.click(button('찾아보기...'))
    locked()
    await settle(releasePicker)
    expect(socks5()).toBeChecked()
    expect(address()).toHaveValue(' [::1]:7890 ')

    // jsdom은 라디오의 Enter로 폼을 제출하지 않으므로 기본 동작을 막았는지 본다.
    expect(fireEvent.keyDown(socks5(), { key: 'Enter' })).toBe(false)
    await settle(() => fireEvent.keyDown(address(), { key: 'Enter', isComposing: true }))
    expect(address()).not.toHaveAttribute('readonly')

    const releaseSave = backend.hold('updateSettings')
    await user.click(address())
    await user.keyboard('{Enter}')
    locked()
    await settle(releaseSave)
    expect(settingsDialog()).toBeNull()
    expect(backend.settings).toEqual({
      downloadRoot: 'E:\\만화',
      outputTemplate: '[{artist}] {title} ({id})',
      outputMode: 'folder',
      metadataSidecars: true,
      maxConcurrentJobs: 2,
      maxConcurrentSlidesPerJob: 4,
      maxConcurrentRequests: 8,
      listingBatchPages: 10,
      proxy: { mode: 'socks5', address: '[::1]:7890' },
    })
  })

  it.each([
    [
      'proxy_address_invalid',
      '프록시 주소 형식이 올바르지 않습니다. 호스트:포트 형식으로 입력해 주세요. (예: 127.0.0.1:7890, IPv6는 [::1]:7890)',
    ],
    [
      'proxy_port_invalid',
      '프록시 포트 번호가 없거나 올바르지 않습니다. 1~65535 사이의 포트 번호를 함께 입력해 주세요. (예: 127.0.0.1:7890)',
    ],
    [
      'proxy_credentials_unsupported',
      '아이디나 비밀번호가 포함된 프록시 주소는 지원하지 않습니다. 계정 정보를 빼고 호스트:포트만 입력해 주세요.',
    ],
  ])('%s로 거부되면 주소를 탓하고, 프록시 설정을 바꿀 때까지 알린다', async (code, message) => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    const refuse = async () => {
      backend.failNext('updateSettings', { code, message: 'raw detail' })
      await user.click(button('저장'))
      expect(screen.getByRole('alert').textContent).toBe(message)
    }
    await user.click(http())
    await user.type(address(), 'user:secret@host')
    await refuse()

    expect(screen.getByRole('region', { name: '프록시' })).toContainElement(
      screen.getByRole('alert'),
    )
    expect(screen.getByText(`${code} · raw detail`)).toHaveAttribute('lang', 'en')
    expect(http()).toBeChecked()
    expect(address()).toHaveValue('user:secret@host')
    expect(address()).toHaveFocus()
    expect(address()).toBeInvalid()
    expect(address()).toHaveAccessibleDescription(`${message} ${addressHelp}`)
    expect(rootInput()).toBeValid()

    // 다른 항목을 고쳐도 주소는 그대로이므로 오류도 남는다.
    await user.type(rootInput(), '2')
    await user.type(templateInput(), '2')
    await user.click(modeRadio('.cbz 파일만'))
    await user.click(sidecarsCheckbox())
    await user.selectOptions(limitSelect('앱 전체 동시 요청 수'), '9')
    await user.selectOptions(limitSelect('한 번에 불러올 페이지 수'), '20')
    expect(screen.getByRole('alert').textContent).toBe(message)
    expect(address()).toBeInvalid()

    await user.type(address(), '1')
    expect(screen.queryByRole('alert')).toBeNull()
    expect(address()).toBeValid()
    expect(address()).toHaveAccessibleDescription(addressHelp)

    await refuse()
    await user.click(socks5())
    expect(screen.queryByRole('alert')).toBeNull()
    expect(address()).toBeValid()
  })

  it.each([
    ['방식', () => socks5()],
    ['주소', () => address()],
  ])('%s을 바꾸면 일반 저장 오류는 지워지고 다른 항목의 오류는 남는다', async (_, control) => {
    const backend = saved({ mode: 'http', address: 'proxy.example:80' })
    const user = await startInSettings(backend)
    const change = async () => {
      if (control() === socks5()) {
        await user.click(http())
        await user.click(socks5())
      } else await user.type(control(), '1')
    }
    await user.click(sidecarsCheckbox())
    for (const [code, blamed] of [
      ['download_root_unavailable', rootInput],
      ['output_path_too_long', templateInput],
      ['listing_batch_pages_out_of_range', () => limitSelect('한 번에 불러올 페이지 수')],
    ] as const) {
      backend.failNext('updateSettings', { code, message: 'raw' })
      await user.click(button('저장'))
      await change()
      expect(screen.getByRole('alert')).toBeVisible()
      expect(blamed()).toBeInvalid()
    }

    backend.failNext('updateSettings', { code: 'storage_error', message: 'raw' })
    await user.click(button('저장'))
    expect(screen.getByRole('alert')).toBeVisible()
    expect(address()).toBeValid()
    await change()
    expect(screen.queryByRole('alert')).toBeNull()
  })
})
