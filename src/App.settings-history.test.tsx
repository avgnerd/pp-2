import { fireEvent, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import {
  button,
  click,
  listen,
  modeRadio,
  rootInput,
  settingsDialog,
  settle,
  startInSettings,
  type,
} from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const prompt =
  '완료 기록을 모두 지웁니다. 저장된 파일과 다운로드 작업 목록은 그대로 남지만, 앞으로는 이미 받은 작품을 다시 추가해도 묻지 않고 새로 받습니다. 되돌릴 수 없습니다.'
const done = '완료 기록을 초기화했습니다.'
const reset = () => button('완료 기록 초기화')
const asking = () => screen.queryByText(prompt)

/** 완료된 작업 하나를 둔 채 설정을 연다. */
async function open() {
  const backend = new MemoryBackend()
  backend.addJob({ status: 'completed' })
  const user = await startInSettings(backend)
  return { backend, user, heard: listen() }
}

describe('완료 기록 초기화', () => {
  it('저장 폼 밖에 있고, 물은 뒤에만 지우며, 저장하지 않은 변경은 그대로 둔다', async () => {
    const { backend, user, heard } = await open()
    const group = screen.getByRole('region', { name: '완료 기록' })
    expect(group.closest('form')).toBeNull()
    expect(reset()).toHaveAccessibleDescription(
      '이미 받은 작품을 다시 추가할 때 중복을 알려 주는 기록입니다. 초기화해도 저장된 파일과 다운로드 작업 목록은 그대로 남습니다.',
    )
    expect(button('저장')).toBeDisabled()
    await user.type(rootInput(), '2')

    await click(user, reset())
    expect(screen.getByRole('alert')).toHaveTextContent(prompt)
    expect(reset()).toHaveAttribute('aria-expanded', 'true')
    expect(button('기록 유지')).toHaveFocus()
    expect(backend.history.size).toBe(1)

    await click(user, button('완료 기록 지우기'))
    expect(backend.history.size).toBe(0)
    expect(backend.snapshot().jobs).toHaveLength(1)
    expect(asking()).toBeNull()
    expect(group).toHaveTextContent(done)
    expect(heard).toEqual([done])
    expect(reset()).toHaveFocus()
    expect(rootInput()).toHaveValue('C:\\Downloads\\HentaiPaw2')
    expect(button('저장')).toBeEnabled()
  })

  it.each(['기록 유지', 'Escape', '완료 기록 초기화'])('%s: 묻는 것만 닫는다', async (way) => {
    const { backend, user } = await open()
    await click(user, reset())
    fireEvent.keyDown(button('기록 유지'), { key: 'Escape', isComposing: true })
    expect(asking()).toBeVisible()
    if (way === 'Escape') await type(user, '{Escape}')
    else await click(user, button(way))
    expect(asking()).toBeNull()
    expect(settingsDialog()).toBeVisible()
    expect(reset()).toHaveFocus()
    expect(backend.history.size).toBe(1)
    await type(user, '{Escape}')
    expect(settingsDialog()).toBeNull()
  })

  it('저장하지 않은 변경을 묻기 시작하면 닫는다', async () => {
    const { user } = await open()
    await user.type(rootInput(), '2')
    await click(user, reset())
    await click(user, button('취소'))
    expect(asking()).toBeNull()
    expect(button('계속 편집')).toHaveFocus()
  })

  it('기다리는 동안 아무것도 바꾸거나 닫을 수 없다', async () => {
    const { backend, user } = await open()
    await user.type(rootInput(), '2')
    const release = backend.hold('resetCompletedHistory')
    await click(user, reset())
    await click(user, button('완료 기록 지우기'))
    expect(button('초기화 중...')).toHaveAttribute('aria-busy', 'true')
    expect(button('초기화 중...')).toHaveFocus()
    for (const label of ['기록 유지', '완료 기록 초기화', '취소', '저장', '닫기']) {
      expect(button(label)).toBeDisabled()
    }
    expect(rootInput()).toHaveAttribute('readonly')
    expect(modeRadio('폴더만')).toBeDisabled()
    await type(user, '{Escape}')
    await click(user, settingsDialog()!.parentElement!)
    expect(asking()).toBeVisible()
    await settle(release)
    expect(reset()).toHaveFocus()
  })

  it.each([
    [
      { code: 'storage_error', message: 'locked' },
      '완료 기록을 초기화하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
    ],
    [{ code: 'new_code', message: '' }, '알 수 없는 오류로 완료 기록을 초기화하지 못했습니다.'],
    ['IPC gone', '다운로더 서비스가 응답하지 않습니다.'],
  ])('거부되면 이유를 알리고 버튼으로 돌아간다: %o', async (reason, message) => {
    const { backend, user, heard } = await open()
    backend.failNext('resetCompletedHistory', reason)
    await click(user, reset())
    await click(user, button('완료 기록 지우기'))
    expect(screen.getByRole('alert')).toHaveTextContent(message)
    expect(reset()).toHaveFocus()
    expect(heard).toEqual([])
    expect(backend.history.size).toBe(1)

    await click(user, reset())
    expect(screen.queryByText(message)).toBeNull()
  })
})
