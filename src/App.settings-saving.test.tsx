import { fireEvent, screen, waitFor } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import {
  button,
  listen,
  rootInput,
  settingsButton,
  settingsDialog,
  settle,
  startInSettings,
} from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const scopeCaption =
  '변경한 저장 폴더는 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 저장 폴더를 유지합니다.'
const saved = 'C:\\Downloads\\HentaiPaw'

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
    await user.keyboard('{Escape}')
    await user.click(settingsDialog()!.parentElement!)
    expect(settingsDialog()).toBeVisible()

    await settle(release)
    expect(settingsDialog()).toBeNull()
    expect(settingsButton()).toHaveFocus()
    expect(backend.settings).toEqual({ downloadRoot: 'D:\\Comics' })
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
    [
      'storage_error',
      '설정을 읽거나 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
    ],
    ['brand_new_code', '알 수 없는 오류로 설정을 저장하지 못했습니다.'],
  ])('explains %s and lets the user correct the path', async (code, message) => {
    const backend = new MemoryBackend()
    const user = await edited(backend, 'Z:\\Archive ')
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
    expect(backend.settings.downloadRoot).toBe(saved)

    await user.keyboard('2')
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

  it('explains a backend that does not answer', async () => {
    const backend = new MemoryBackend()
    const user = await edited(backend, 'D:\\Comics')
    backend.failNext('updateSettings', new Error('IPC error: no answer'))
    await user.keyboard('{Enter}')

    expect(screen.getByRole('alert').textContent).toBe('다운로더 서비스가 응답하지 않습니다.')
    expect(screen.getByText('IPC error: no answer')).toHaveAttribute('lang', 'en')
    expect(settingsDialog()).not.toHaveTextContent('문제 경로:')
    expect(rootInput()).toHaveValue('D:\\Comics')
    expect(rootInput()).toBeInvalid()
    expect(rootInput()).toHaveFocus()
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

    const release = backend.hold('pickDownloadRoot')
    await user.click(browse())
    expect(rootInput()).toHaveAttribute('readonly')
    expect(rootInput().closest('form')).toHaveAttribute('aria-busy', 'true')
    for (const name of ['닫기', '찾아보기...', '취소', '저장']) expect(button(name)).toBeDisabled()
    await user.keyboard('{Escape}')
    await user.click(settingsDialog()!.parentElement!)
    expect(settingsDialog()).toBeVisible()

    await settle(release)
    expect(rootInput()).toHaveValue('E:\\보관함\\만화')
    expect(rootInput()).toHaveFocus()
    expect((rootInput() as HTMLInputElement).selectionStart).toBe('E:\\보관함\\만화'.length)
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(rootInput()).toBeValid()
    expect(button('저장')).toBeEnabled()
    expect(backend.settings.downloadRoot).toBe(saved)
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
