import { screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import {
  button,
  modeRadio,
  rootInput,
  rows,
  settingsButton,
  settingsDialog,
  sidecarsCheckbox,
  settle,
  start,
  startInSettings,
  urlInput,
} from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const scopeCaption =
  '변경한 저장 설정은 새로 추가하는 다운로드 작업부터 적용됩니다. 이미 추가된 작업은 기존 설정을 유지합니다.'

describe('the settings button', () => {
  it('waits for the backend', async () => {
    const backend = new MemoryBackend()
    const release = backend.hold('listJobs')
    backend.failNext('listJobs', 'backend service unreachable')
    const user = await start(backend)
    expect(settingsButton()).toBeDisabled()

    await settle(release)
    expect(button('다시 연결')).toBeVisible()
    expect(settingsButton()).toBeDisabled()

    await user.click(button('다시 연결'))
    expect(settingsButton()).toBeEnabled()
    expect(settingsButton()).toHaveAttribute('aria-haspopup', 'dialog')
    expect(urlInput()).toHaveFocus()

    await user.tab({ shift: true })
    expect(settingsButton()).toHaveFocus()
  })
})

describe('opening Settings', () => {
  it('메인 창을 가리고 저장된 설정을 보여 준다', async () => {
    const backend = new MemoryBackend()
    backend.addJob()
    backend.settings = {
      ...backend.settings,
      downloadRoot: 'D:\\Comics',
      outputMode: 'cbz',
      metadataSidecars: false,
    }
    const release = backend.hold('getSettings')
    await startInSettings(backend)

    const dialog = settingsDialog()!
    expect(dialog).toHaveAttribute('aria-modal', 'true')
    expect(dialog).toHaveFocus()
    expect(within(dialog).getByText('설정을 불러오는 중...')).toHaveAttribute('aria-busy', 'true')
    expect(button('저장')).toBeDisabled()
    // Neither a pointer, nor Tab, nor a screen reader gets behind the dialog.
    const behind = screen.getByRole('heading', { level: 1, hidden: true }).closest('[inert]')
    expect(behind).toHaveAttribute('aria-hidden', 'true')
    expect(behind).not.toContainElement(dialog)
    expect(behind).not.toContainElement(screen.getByRole('status'))
    expect(screen.queryByRole('listitem')).not.toBeInTheDocument()

    await settle(release)
    expect(rootInput()).toHaveValue('D:\\Comics')
    expect(rootInput()).toHaveFocus()
    expect(rootInput()).toHaveAccessibleDescription(scopeCaption)
    expect(screen.getByText(scopeCaption)).toBeVisible()
    const modes = within(screen.getByRole('group', { name: '저장 형식' })).getAllByRole('radio')
    expect(modes).toEqual(['폴더만', '.cbz 파일만', '폴더와 .cbz 둘 다'].map(modeRadio))
    expect(modes.map((radio) => (radio as HTMLInputElement).value)).toEqual([
      'folder',
      'cbz',
      'folderAndCbz',
    ])
    expect(modeRadio('.cbz 파일만')).toBeChecked()
    expect(modeRadio('.cbz 파일만')).toHaveAccessibleDescription(
      '이미지를 만화 리더에서 열 수 있는 .cbz 파일 하나로 묶어 저장합니다.',
    )
    expect(modeRadio('폴더와 .cbz 둘 다')).toHaveAccessibleDescription(
      '작품 폴더와 .cbz 파일을 함께 저장합니다. 저장 공간을 약 두 배 사용합니다.',
    )
    expect(sidecarsCheckbox()).not.toBeChecked()
    expect(sidecarsCheckbox()).toHaveAccessibleDescription(
      '완료된 작품의 폴더나 .cbz 파일 안에 제목과 작가 같은 작품 정보를 ComicInfo.xml과 info.json으로 함께 저장합니다. 이 파일을 지원하는 만화 리더나 미디어 서버에서 작품 정보를 볼 수 있습니다.',
    )
    expect(screen.queryByText('설정을 불러오는 중...')).not.toBeInTheDocument()
    expect(button('저장')).toBeDisabled()
  })

  it('ignores settings that arrive after closing', async () => {
    const backend = new MemoryBackend()
    backend.settings = { ...backend.settings, downloadRoot: 'C:\\Old', metadataSidecars: true }
    const releaseOld = backend.hold('getSettings')
    const user = await startInSettings(backend)
    await user.click(button('취소'))
    expect(settingsDialog()).toBeNull()
    expect(settingsButton()).toHaveFocus()

    backend.settings = { ...backend.settings, downloadRoot: 'C:\\New', metadataSidecars: true }
    const releaseNew = backend.hold('getSettings')
    await user.click(settingsButton())
    await settle(releaseOld)
    expect(screen.getByText('설정을 불러오는 중...')).toBeVisible()

    await settle(releaseNew)
    expect(rootInput()).toHaveValue('C:\\New')
  })

  it('explains a storage error, and loads again on request', async () => {
    const backend = new MemoryBackend()
    const path = 'C:\\Data\\state.sqlite'
    backend.failNext('getSettings', { code: 'storage_error', message: 'database is locked', path })
    const user = await startInSettings(backend)

    const alert = screen.getByRole('alert')
    expect(alert).toHaveTextContent(
      /^설정을 읽거나 저장하지 못했습니다\. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요\.$/,
    )
    expect(settingsDialog()).toHaveTextContent(`문제 경로: ${path}`)
    expect(screen.getByText('storage_error · database is locked')).toHaveAttribute('lang', 'en')
    expect(button('다시 불러오기')).toHaveFocus()
    expect(button('저장')).toBeDisabled()

    const release = backend.hold('getSettings')
    await user.click(button('다시 불러오기'))
    expect(button('불러오는 중...')).toBeDisabled()
    expect(settingsDialog()).toHaveFocus()

    await settle(release)
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(rootInput()).toHaveFocus()
  })

  it.each([
    ['IPC error: no answer', '다운로더 서비스가 응답하지 않습니다.', 'IPC error: no answer'],
    [
      { code: 'brand_new_code', message: 'raw' },
      '알 수 없는 오류로 설정을 불러오지 못했습니다.',
      'brand_new_code · raw',
    ],
    // The wording of this code is about a Download Job.
    [
      { code: 'internal_error', message: 'raw' },
      '알 수 없는 오류로 설정을 불러오지 못했습니다.',
      'internal_error · raw',
    ],
  ])('explains the load failure %j', async (reason, message, detail) => {
    const backend = new MemoryBackend()
    backend.failNext('getSettings', reason)
    const user = await startInSettings(backend)
    expect(screen.getByRole('alert').textContent).toBe(message)
    expect(screen.getByText(detail)).toHaveAttribute('lang', 'en')
    expect(settingsDialog()).not.toHaveTextContent('문제 경로:')

    // Failing again is announced again, and gives the focus back.
    backend.failNext('getSettings', reason)
    const before = screen.getByRole('alert')
    await user.click(button('다시 불러오기'))
    expect(screen.getByRole('alert')).not.toBe(before)
    expect(button('다시 불러오기')).toHaveFocus()
  })
})

describe('closing Settings without changes', () => {
  it.each(['취소', '닫기', 'Escape', 'the backdrop'])('closes at once with %s', async (way) => {
    const backend = new MemoryBackend()
    backend.addJob()
    const user = await startInSettings(backend)

    if (way === 'Escape') await user.keyboard('{Escape}')
    else if (way === 'the backdrop') await user.click(settingsDialog()!.parentElement!)
    else await user.click(button(way))

    expect(settingsDialog()).toBeNull()
    expect(settingsButton()).toHaveFocus()
    expect(rows()).toHaveLength(1)
  })

  it('stays open when a press inside only ends on the backdrop', async () => {
    const user = await startInSettings(new MemoryBackend())
    const backdrop = settingsDialog()!.parentElement!
    // Like a browser, this sends the click to what both elements have in common.
    await user.pointer([
      { keys: '[MouseLeft>]', target: rootInput() },
      { keys: '[/MouseLeft]', target: backdrop },
    ])
    expect(settingsDialog()).toBeVisible()
  })
})
