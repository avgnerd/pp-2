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
  templateInput,
} from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const jobs = '동시에 받는 다운로드 작업 수'
const slides = '작업마다 동시에 받는 이미지 수'
const requests = '앱 전체 동시 요청 수'
const names = [jobs, slides, requests]

const jobsHelp =
  '한 번에 함께 진행할 다운로드 작업 수입니다. (1~5) 저장하면 이미 추가된 다운로드 작업에도 바로 적용됩니다. 값을 낮춰도 이미 받고 있는 것은 끊기지 않습니다. 값을 많이 높이면 사이트에서 요청을 제한할 수 있습니다.'
const slidesHelp = '진행 중인 작업 하나에서 동시에 받는 이미지 수입니다. (1~10)'
const requestsHelp =
  '앱 전체에서 동시에 보내는 요청의 최대 수입니다. 위 두 값을 높여도 이 한도를 넘지 않으며, 이미지뿐 아니라 표지와 목록을 불러오는 요청도 함께 셉니다. (8~12)'

const values = () => names.map((name) => limitSelect(name).value)

describe('동시 다운로드 설정', () => {
  it('저장된 값을 보여 주고 허용 범위의 값만 고르게 한다', async () => {
    const backend = new MemoryBackend()
    backend.settings = {
      ...backend.settings,
      maxConcurrentJobs: 5,
      maxConcurrentSlidesPerJob: 10,
      maxConcurrentRequests: 12,
    }
    await startInSettings(backend)

    const group = within(screen.getByRole('region', { name: '동시 다운로드' }))
    expect(group.getAllByRole('combobox')).toEqual(names.map(limitSelect))
    expect(values()).toEqual(['5', '10', '12'])
    const choices = names.map((name) => [...limitSelect(name).options].map(({ text }) => text))
    expect(choices).toEqual([
      ['1', '2', '3', '4', '5'],
      ['1', '2', '3', '4', '5', '6', '7', '8', '9', '10'],
      ['8', '9', '10', '11', '12'],
    ])
    expect(limitSelect(jobs)).toHaveAccessibleDescription(jobsHelp)
    expect(limitSelect(slides)).toHaveAccessibleDescription(slidesHelp)
    expect(limitSelect(requests)).toHaveAccessibleDescription(requestsHelp)
  })

  it.each([
    [jobs, '3', '2'],
    [slides, '1', '4'],
    [requests, '9', '8'],
  ])('%s만 바꿔도 저장할 수 있고, 닫기 전에 묻고, 미리보기는 다시 만들지 않는다', async (name, value, before) => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    const preview = vi.spyOn(backend, 'previewOutputPath')

    await user.selectOptions(limitSelect(name), value)
    expect(button('저장')).toBeEnabled()
    await user.keyboard('{Escape}')
    expect(screen.getByText('저장하지 않은 변경 사항이 있습니다.')).toBeVisible()

    await user.selectOptions(limitSelect(name), before)
    expect(screen.queryByText('저장하지 않은 변경 사항이 있습니다.')).toBeNull()
    expect(limitSelect(name)).toHaveFocus()
    expect(button('저장')).toBeDisabled()
    expect(preview).not.toHaveBeenCalled()

    await user.selectOptions(limitSelect(name), value)
    await user.clear(rootInput())
    expect(button('저장')).toBeDisabled()
  })

  it('폴더를 고르고 저장하는 동안 바꿀 수 없고, 여덟 값을 함께 저장한다', async () => {
    const backend = new MemoryBackend()
    backend.folderToPick = 'E:\\만화'
    const user = await startInSettings(backend)
    await user.selectOptions(limitSelect(jobs), '1')
    await user.selectOptions(limitSelect(slides), '10')
    await user.selectOptions(limitSelect(requests), '12')

    const releasePicker = backend.hold('pickDownloadRoot')
    await user.click(button('찾아보기...'))
    for (const name of names) expect(limitSelect(name)).toBeDisabled()
    await settle(releasePicker)
    expect(values()).toEqual(['1', '10', '12'])

    // 브라우저는 선택 상자에서 누른 Enter로도 폼을 제출한다. jsdom은 흉내 내지 않으므로
    // 기본 동작을 막았는지 본다.
    expect(fireEvent.keyDown(limitSelect(jobs), { key: 'Enter' })).toBe(false)

    const releaseSave = backend.hold('updateSettings')
    await user.click(button('저장'))
    for (const name of names) expect(limitSelect(name)).toBeDisabled()
    await settle(releaseSave)
    expect(settingsDialog()).toBeNull()
    expect(backend.settings).toEqual({
      downloadRoot: 'E:\\만화',
      outputTemplate: '[{artist}] {title} ({id})',
      outputMode: 'folder',
      metadataSidecars: true,
      maxConcurrentJobs: 1,
      maxConcurrentSlidesPerJob: 10,
      maxConcurrentRequests: 12,
      listingBatchPages: 10,
      proxy: { mode: 'system', address: '' },
    })

    await user.click(settingsButton())
    expect(values()).toEqual(['1', '10', '12'])
  })

  it.each([
    ['max_concurrent_jobs_out_of_range', jobs, jobsHelp],
    ['max_concurrent_slides_per_job_out_of_range', slides, slidesHelp],
    ['max_concurrent_requests_out_of_range', requests, requestsHelp],
  ])('%s로 거부되면 그 값만 탓하고, 세 값 가운데 하나를 바꿀 때까지 알린다', async (code, name, help) => {
    const message =
      '동시 다운로드 설정 값이 허용 범위를 벗어났습니다. 각 항목의 허용 범위 안에서 값을 다시 선택해 주세요.'
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.selectOptions(limitSelect(slides), '7')
    backend.failNext('updateSettings', { code, message: 'raw detail' })
    await user.click(button('저장'))

    expect(screen.getByRole('alert').textContent).toBe(message)
    expect(screen.getByRole('region', { name: '동시 다운로드' })).toContainElement(
      screen.getByRole('alert'),
    )
    expect(screen.getByText(`${code} · raw detail`)).toHaveAttribute('lang', 'en')
    expect(values()).toEqual(['2', '7', '8'])
    expect(limitSelect(name)).toHaveFocus()
    expect(limitSelect(name)).toHaveAccessibleDescription(`${message} ${help}`)
    for (const other of names) {
      if (other === name) expect(limitSelect(other)).toBeInvalid()
      else expect(limitSelect(other)).toBeValid()
    }

    // 다른 항목을 고쳐도 값은 그대로이므로 오류도 남는다.
    await user.click(sidecarsCheckbox())
    await user.type(templateInput(), '2')
    expect(screen.getByRole('alert')).toBeVisible()

    await user.selectOptions(limitSelect(jobs), '3')
    expect(screen.queryByRole('alert')).toBeNull()
    expect(limitSelect(name)).toBeValid()
    expect(limitSelect(name)).toHaveAccessibleDescription(help)
  })

  it('저장 폴더의 오류는 동시 다운로드 값을 바꿔도 남고, 일반 저장 오류는 지워진다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.selectOptions(limitSelect(jobs), '3')
    backend.failNext('updateSettings', { code: 'download_root_unavailable', message: 'raw' })
    await user.click(button('저장'))
    await user.selectOptions(limitSelect(jobs), '4')
    expect(screen.getByRole('alert')).toBeVisible()
    expect(rootInput()).toBeInvalid()

    backend.failNext('updateSettings', { code: 'storage_error', message: 'raw' })
    await user.click(button('저장'))
    expect(screen.getByRole('alert')).toBeVisible()
    expect(rootInput()).toBeValid()
    for (const name of names) expect(limitSelect(name)).toBeValid()
    await user.selectOptions(limitSelect(jobs), '5')
    expect(screen.queryByRole('alert')).toBeNull()
  })
})
