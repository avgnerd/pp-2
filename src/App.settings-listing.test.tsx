import { fireEvent, screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import {
  button,
  limitSelect,
  rootInput,
  settingsButton,
  settingsDialog,
  settle,
  sidecarsCheckbox,
  startInSettings,
} from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const help =
  '목록 선택 창에서 한 번에 불러오는 최대 페이지 수입니다. 저장한 뒤 새로 시작하는 불러오기부터 적용됩니다. (1~50)'
const unsaved = '저장하지 않은 변경 사항이 있습니다.'

const pages = () => limitSelect('한 번에 불러올 페이지 수')
const requests = () => limitSelect('앱 전체 동시 요청 수')

describe('목록 설정', () => {
  it('저장된 값을 보여 주고 1~50만 고르게 한다', async () => {
    const backend = new MemoryBackend()
    backend.settings = { ...backend.settings, listingBatchPages: 37 }
    await startInSettings(backend)

    const group = within(screen.getByRole('region', { name: '목록' }))
    expect(group.getAllByRole('combobox')).toEqual([pages()])
    expect(pages()).toHaveValue('37')
    const choices = [...pages().options].map(({ text }) => text)
    expect(choices).toHaveLength(50)
    expect([choices[0], choices[49]]).toEqual(['1', '50'])
    expect(pages()).toHaveAccessibleDescription(help)
  })

  it('이 값만 바꿔도 저장할 수 있고, 닫기 전에 묻고, 미리보기는 다시 만들지 않는다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    const preview = vi.spyOn(backend, 'previewOutputPath')

    await user.selectOptions(pages(), '25')
    expect(button('저장')).toBeEnabled()
    await user.keyboard('{Escape}')
    expect(screen.getByText(unsaved)).toBeVisible()

    await user.selectOptions(pages(), '10')
    expect(screen.queryByText(unsaved)).toBeNull()
    expect(pages()).toHaveFocus()
    expect(button('저장')).toBeDisabled()
    expect(preview).not.toHaveBeenCalled()
  })

  it('폴더를 고르고 저장하는 동안 바꿀 수 없고, 아홉 값을 함께 저장한다', async () => {
    const backend = new MemoryBackend()
    backend.folderToPick = 'E:\\만화'
    const user = await startInSettings(backend)
    await user.selectOptions(pages(), '50')

    const releasePicker = backend.hold('pickDownloadRoot')
    await user.click(button('찾아보기...'))
    expect(pages()).toBeDisabled()
    await settle(releasePicker)
    expect(pages()).toHaveValue('50')

    // jsdom은 선택 상자의 Enter로 폼을 제출하지 않으므로 기본 동작을 막았는지 본다.
    expect(fireEvent.keyDown(pages(), { key: 'Enter' })).toBe(false)

    const releaseSave = backend.hold('updateSettings')
    await user.click(button('저장'))
    expect(pages()).toBeDisabled()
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
      listingBatchPages: 50,
      proxy: { mode: 'system', address: '' },
    })

    await user.click(settingsButton())
    expect(pages()).toHaveValue('50')
  })

  it('범위 오류로 거부되면 이 값만 탓하고, 이 값을 바꿀 때까지 알린다', async () => {
    const message =
      '한 번에 불러올 페이지 수는 1~50 사이여야 합니다. 허용 범위 안에서 값을 다시 선택해 주세요.'
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.selectOptions(pages(), '20')
    backend.failNext('updateSettings', {
      code: 'listing_batch_pages_out_of_range',
      message: 'raw detail',
    })
    await user.click(button('저장'))

    expect(screen.getByRole('alert').textContent).toBe(message)
    expect(screen.getByRole('region', { name: '목록' })).toContainElement(screen.getByRole('alert'))
    expect(screen.getByText('listing_batch_pages_out_of_range · raw detail')).toHaveAttribute(
      'lang',
      'en',
    )
    expect(pages()).toHaveValue('20')
    expect(pages()).toHaveFocus()
    expect(pages()).toBeInvalid()
    expect(pages()).toHaveAccessibleDescription(`${message} ${help}`)
    expect(requests()).toBeValid()

    // 다른 항목을 고쳐도 값은 그대로이므로 오류도 남는다.
    await user.click(sidecarsCheckbox())
    await user.selectOptions(requests(), '9')
    expect(screen.getByRole('alert')).toBeVisible()

    await user.selectOptions(pages(), '30')
    expect(screen.queryByRole('alert')).toBeNull()
    expect(pages()).toBeValid()
    expect(pages()).toHaveAccessibleDescription(help)
  })

  it('다른 항목의 오류는 이 값을 바꿔도 남고, 일반 저장 오류는 지워진다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.selectOptions(pages(), '20')
    for (const [code, blamed] of [
      ['download_root_unavailable', rootInput],
      ['max_concurrent_requests_out_of_range', requests],
    ] as const) {
      backend.failNext('updateSettings', { code, message: 'raw' })
      await user.click(button('저장'))
      await user.selectOptions(pages(), pages().value === '20' ? '21' : '20')
      expect(screen.getByRole('alert')).toBeVisible()
      expect(blamed()).toBeInvalid()
    }

    backend.failNext('updateSettings', { code: 'storage_error', message: 'raw' })
    await user.click(button('저장'))
    expect(screen.getByRole('alert')).toBeVisible()
    expect(pages()).toBeValid()
    await user.selectOptions(pages(), '30')
    expect(screen.queryByRole('alert')).toBeNull()
  })
})
