import { fireEvent, screen, waitFor } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import {
  button,
  listen,
  modeRadio,
  rootInput,
  settingsButton,
  settingsDialog,
  settle,
  sidecarsCheckbox,
  startInSettings,
} from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const scopeCaption =
  '변경한 저장 설정은 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 설정을 유지합니다.'
const saved = 'C:\\Downloads\\HentaiPaw'
const outputTemplate = '[{artist}] {title} ({id})'
const others = {
  maxConcurrentJobs: 2,
  maxConcurrentSlidesPerJob: 4,
  maxConcurrentRequests: 8,
  listingBatchPages: 10,
  proxy: { mode: 'system', address: '' },
}

/** Opens Settings and replaces the path in the field. */
async function edited(backend: MemoryBackend, path: string) {
  const user = await startInSettings(backend)
  await user.clear(rootInput())
  await user.paste(path)
  return user
}

describe('editing the download root', () => {
  it('can be saved only while it differs from the saved path', async () => {
    const user = await startInSettings(new MemoryBackend())
    await user.type(rootInput(), '2')
    expect(button('저장')).toBeEnabled()
    expect(rootInput()).toHaveAttribute('title', `${saved}2`)

    await user.type(rootInput(), '{Backspace}  ')
    expect(button('저장')).toBeDisabled()

    await user.clear(rootInput())
    await user.type(rootInput(), '   ')
    expect(button('저장')).toBeDisabled()
    await user.keyboard('{Enter}')
    expect(settingsDialog()).toBeVisible()
    expect(rootInput()).not.toHaveAttribute('readonly')
  })
})

describe('저장 형식이나 메타데이터 파일 저장만 바꾸기', () => {
  it('저장된 값과 다르고 경로가 있을 때만 저장할 수 있다', async () => {
    const user = await startInSettings(new MemoryBackend())
    await user.click(sidecarsCheckbox())
    expect(sidecarsCheckbox()).not.toBeChecked()
    expect(button('저장')).toBeEnabled()

    await user.keyboard(' ')
    expect(sidecarsCheckbox()).toBeChecked()
    expect(button('저장')).toBeDisabled()

    await user.click(modeRadio('폴더만'))
    await user.keyboard('{ArrowDown}')
    expect(modeRadio('.cbz 파일만')).toBeChecked()
    expect(modeRadio('.cbz 파일만')).toHaveFocus()
    expect(button('저장')).toBeEnabled()
    await user.keyboard('{ArrowUp}')
    expect(modeRadio('폴더만')).toBeChecked()
    expect(button('저장')).toBeDisabled()

    await user.click(sidecarsCheckbox())
    await user.clear(rootInput())
    expect(button('저장')).toBeDisabled()
  })

  it('경로 입력란의 Enter로는 저장하고 체크 상자와 라디오의 Enter로는 저장하지 않는다', async () => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.click(sidecarsCheckbox())
    await user.click(modeRadio('폴더와 .cbz 둘 다'))
    // 브라우저는 체크 상자나 라디오에서 누른 Enter로도 폼을 제출한다. jsdom은 흉내 내지
    // 않으므로 기본 동작을 막았는지 본다.
    expect(fireEvent.keyDown(sidecarsCheckbox(), { key: 'Enter' })).toBe(false)
    expect(fireEvent.keyDown(modeRadio('폴더와 .cbz 둘 다'), { key: 'Enter' })).toBe(false)
    expect(sidecarsCheckbox()).not.toBeChecked()

    await user.type(rootInput(), '{Enter}')
    expect(settingsDialog()).toBeNull()
    expect(backend.settings).toEqual({ downloadRoot: saved, outputTemplate, outputMode: 'folderAndCbz', metadataSidecars: false, ...others })
    await user.click(settingsButton())
    expect(sidecarsCheckbox()).not.toBeChecked()
    expect(modeRadio('폴더와 .cbz 둘 다')).toBeChecked()
  })
})

describe('saving', () => {
  it.each(['저장', 'Enter'])('saves the trimmed path with %s and says so', async (way) => {
    const backend = new MemoryBackend()
    const user = await edited(backend, '  D:\\Comics ')
    const heard = listen()
    const release = backend.hold('updateSettings')

    if (way === 'Enter') await user.keyboard('{Enter}')
    else await user.click(button(way))

    expect(button('저장 중...')).toBeDisabled()
    expect(rootInput()).toHaveAttribute('readonly')
    expect(rootInput()).toHaveFocus()
    expect(rootInput().closest('form')).toHaveAttribute('aria-busy', 'true')
    for (const name of ['닫기', '찾아보기...', '취소']) expect(button(name)).toBeDisabled()
    expect(sidecarsCheckbox()).toBeDisabled()
    for (const radio of screen.getAllByRole('radio')) expect(radio).toBeDisabled()
    await user.keyboard('{Escape}')
    await user.click(settingsDialog()!.parentElement!)
    expect(settingsDialog()).toBeVisible()

    await settle(release)
    expect(settingsDialog()).toBeNull()
    expect(settingsButton()).toHaveFocus()
    expect(backend.settings).toEqual({ downloadRoot: 'D:\\Comics', outputTemplate, outputMode: 'folder', metadataSidecars: true, ...others })
    await waitFor(() => expect(heard).toEqual(['설정이 저장되었습니다.']))

    await user.click(settingsButton())
    expect(rootInput()).toHaveValue('D:\\Comics')
  })

  it('leaves an Enter that commits a Hangul syllable alone', async () => {
    const backend = new MemoryBackend()
    await edited(backend, 'D:\\만화')
    for (const composing of [{ isComposing: true }, { key: 'Process' }, { keyCode: 229 }]) {
      await settle(() => fireEvent.keyDown(rootInput(), { key: 'Enter', ...composing }))
    }
    expect(settingsDialog()).toBeVisible()
    expect(backend.settings.downloadRoot).toBe(saved)
  })

  it.each([
    [
      'download_root_not_a_folder',
      '지정한 경로는 폴더가 아니라 파일입니다.',
    ],
    [
      'download_root_unavailable',
      '지정한 저장 폴더에 접근할 수 없습니다. 드라이브 연결 상태나 폴더 경로를 확인해 주세요.',
    ],
    [
      'download_root_not_writable',
      '지정한 저장 폴더에 파일을 쓸 수 없습니다. 폴더 권한이나 디스크 공간을 확인해 주세요.',
    ],
  ])('explains %s and lets the user correct the path', async (code, message) => {
    const backend = new MemoryBackend()
    const user = await edited(backend, 'Z:\\Archive ')
    await user.click(sidecarsCheckbox())
    backend.failNext('updateSettings', { code, message: 'raw detail', path: 'Z:\\Problem' })
    await user.click(button('저장'))

    expect(screen.getByRole('alert').textContent).toBe(message)
    expect(settingsDialog()).toHaveTextContent('문제 경로: Z:\\Problem')
    expect(screen.getByText(`${code} · raw detail`)).toHaveAttribute('lang', 'en')
    expect(rootInput()).toHaveValue('Z:\\Archive ')
    expect(rootInput()).toHaveFocus()
    expect(rootInput()).toBeInvalid()
    expect(rootInput()).toHaveAccessibleDescription(`${message} ${scopeCaption}`)
    expect(screen.getByText(scopeCaption)).toBeVisible()
    expect(backend.settings).toEqual({ downloadRoot: saved, outputTemplate, outputMode: 'folder', metadataSidecars: true, ...others })

    // 경로는 그대로이므로 경로 오류도 남는다.
    expect(sidecarsCheckbox()).not.toBeChecked()
    await user.click(sidecarsCheckbox())
    expect(screen.getByRole('alert').textContent).toBe(message)
    expect(rootInput()).toBeInvalid()

    await user.type(rootInput(), '2')
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(rootInput()).toBeValid()
    expect(rootInput()).toHaveAccessibleDescription(scopeCaption)
  })

  it('announces the same refusal again', async () => {
    const backend = new MemoryBackend()
    const user = await edited(backend, 'Comics')
    await user.keyboard('{Enter}')
    const first = screen.getByRole('alert')
    expect(first.textContent).toBe('저장 폴더는 전체 경로여야 합니다. (예: C:\\Downloads)')

    await user.keyboard('{Enter}')
    expect(screen.getByRole('alert')).not.toBe(first)
    expect(screen.getByRole('alert').textContent).toBe(first.textContent)
  })

  it.each([
    [
      { code: 'storage_error', message: 'database is locked', path: 'C:\\Data\\state.sqlite' },
      '설정을 읽거나 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
      'storage_error · database is locked',
    ],
    [
      { code: 'brand_new_code', message: 'raw detail' },
      '알 수 없는 오류로 설정을 저장하지 못했습니다.',
      'brand_new_code · raw detail',
    ],
    [
      new Error('IPC error: no answer'),
      '다운로더 서비스가 응답하지 않습니다.',
      'IPC error: no answer',
    ],
  ])('저장 실패 %#: 경로를 탓하지 않고 다시 저장할 수 있게 한다', async (reason, message, detail) => {
    const backend = new MemoryBackend()
    const user = await startInSettings(backend)
    await user.click(sidecarsCheckbox())
    backend.failNext('updateSettings', reason)
    await user.click(button('저장'))

    const alert = screen.getByRole('alert')
    expect(alert.textContent).toBe(message)
    expect(screen.getByText(detail)).toHaveAttribute('lang', 'en')
    if ('path' in reason) expect(settingsDialog()).toHaveTextContent(`문제 경로: ${reason.path}`)
    else expect(settingsDialog()).not.toHaveTextContent('문제 경로:')
    expect(rootInput()).toBeValid()
    expect(rootInput()).toHaveAccessibleDescription(scopeCaption)
    expect(sidecarsCheckbox()).not.toBeChecked()
    expect(button('저장')).toHaveFocus()

    backend.failNext('updateSettings', reason)
    await user.keyboard('{Enter}')
    expect(screen.getByRole('alert')).not.toBe(alert)
    expect(button('저장')).toHaveFocus()

    await user.click(sidecarsCheckbox())
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
  })
})

describe('choosing a folder', () => {
  const browse = () => button('찾아보기...')

  it('puts the chosen folder into the field without saving it', async () => {
    const backend = new MemoryBackend()
    backend.folderToPick = 'E:\\보관함\\만화'
    const user = await edited(backend, 'Comics')
    await user.keyboard('{Enter}')
    expect(screen.getByRole('alert')).toBeVisible()
    await user.click(sidecarsCheckbox())

    const release = backend.hold('pickDownloadRoot')
    await user.click(browse())
    expect(rootInput()).toHaveAttribute('readonly')
    expect(rootInput().closest('form')).toHaveAttribute('aria-busy', 'true')
    for (const name of ['닫기', '찾아보기...', '취소', '저장']) expect(button(name)).toBeDisabled()
    expect(sidecarsCheckbox()).toBeDisabled()
    for (const radio of screen.getAllByRole('radio')) expect(radio).toBeDisabled()
    await user.keyboard('{Escape}')
    await user.click(settingsDialog()!.parentElement!)
    expect(settingsDialog()).toBeVisible()

    await settle(release)
    expect(rootInput()).toHaveValue('E:\\보관함\\만화')
    expect(rootInput()).toHaveFocus()
    expect((rootInput() as HTMLInputElement).selectionStart).toBe('E:\\보관함\\만화'.length)
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(rootInput()).toBeValid()
    expect(sidecarsCheckbox()).not.toBeChecked()
    expect(button('저장')).toBeEnabled()
    expect(backend.settings).toEqual({ downloadRoot: saved, outputTemplate, outputMode: 'folder', metadataSidecars: true, ...others })
  })

  it('changes nothing when the user cancels', async () => {
    const backend = new MemoryBackend()
    const user = await edited(backend, 'Comics')
    await user.keyboard('{Enter}')

    await user.click(browse())
    expect(rootInput()).toHaveValue('Comics')
    expect(screen.getByRole('alert')).toBeVisible()
    expect(rootInput()).toBeInvalid()
    expect(browse()).toHaveFocus()
  })

  it('asks for the path to be typed when the picker does not open', async () => {
    const backend = new MemoryBackend()
    backend.failNext('pickDownloadRoot', 'no window handle')
    const user = await startInSettings(backend)

    await user.click(browse())
    expect(screen.getByRole('alert').textContent).toBe(
      '폴더 선택 창을 열지 못했습니다. 경로를 직접 입력해 주세요.',
    )
    expect(screen.getByText('no window handle')).toHaveAttribute('lang', 'en')
    expect(rootInput()).toHaveValue(saved)
    expect(rootInput()).toHaveFocus()
    expect(rootInput()).toBeValid()
  })
})
