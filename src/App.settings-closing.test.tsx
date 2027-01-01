import { fireEvent, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import {
  button,
  limitSelect,
  modeRadio,
  rootInput,
  settingsButton,
  settingsDialog,
  settle,
  sidecarsCheckbox,
  start,
  startInSettings,
  templateInput,
  urlInput,
} from './test/app'
import { MemoryBackend } from './test/memoryBackend'

const prompt = () => screen.queryByText('저장하지 않은 변경 사항이 있습니다.')
const backdrop = () => settingsDialog()!.parentElement!

/** Opens Settings and changes the path to `D:\Comics`. */
async function edited(backend = new MemoryBackend()) {
  const user = await startInSettings(backend)
  await user.clear(rootInput())
  await user.paste('D:\\Comics')
  return user
}

describe('closing Settings with unsaved changes', () => {
  it.each(['취소', '닫기', 'Escape', 'the backdrop'])('asks first with %s', async (way) => {
    const user = await edited()
    if (way === 'Escape') await user.keyboard('{Escape}')
    else if (way === 'the backdrop') await user.click(backdrop())
    else await user.click(button(way))

    expect(screen.getByRole('alert')).toBe(prompt())
    expect(button('계속 편집')).toHaveFocus()
    expect(screen.queryByRole('button', { name: '저장' })).not.toBeInTheDocument()
    expect(screen.queryByRole('button', { name: '취소' })).not.toBeInTheDocument()

    // The second click of a double-click must not discard anything.
    await user.click(backdrop())
    expect(prompt()).toBeVisible()
    expect(button('계속 편집')).toHaveFocus()
  })

  it('asks about a cleared field too', async () => {
    const user = await startInSettings(new MemoryBackend())
    await user.clear(rootInput())
    await user.keyboard('{Escape}')
    expect(prompt()).toBeVisible()
  })

  it.each([
    ['메타데이터 파일 저장', sidecarsCheckbox, sidecarsCheckbox],
    ['저장 형식', () => modeRadio('.cbz 파일만'), () => modeRadio('폴더만')],
    ['프록시', () => modeRadio('직접 연결'), () => modeRadio('시스템 기본값')],
  ])('%s만 바꿔도 묻고, 되돌리면 묻기를 그만둔다', async (_, change, restore) => {
    const user = await startInSettings(new MemoryBackend())
    const before = (change() as HTMLInputElement).checked
    await user.click(change())
    await user.keyboard('{Escape}')
    expect(prompt()).toBeVisible()

    await user.click(button('계속 편집'))
    expect(change()).toHaveProperty('checked', !before)

    await user.keyboard('{Escape}')
    await user.click(restore())
    expect(prompt()).toBeNull()
    expect(restore()).toHaveFocus()
    expect(button('저장')).toBeDisabled()
  })

  it.each(['계속 편집', 'Escape'])('goes back to the draft with %s', async (way) => {
    const user = await edited()
    await user.keyboard('{Escape}')
    if (way === 'Escape') await user.keyboard('{Escape}')
    else await user.click(button(way))

    expect(prompt()).toBeNull()
    expect(rootInput()).toHaveValue('D:\\Comics')
    expect(rootInput()).toHaveFocus()
    expect(button('저장')).toBeEnabled()
  })

  it('goes back to editing as soon as the path is edited', async () => {
    const user = await edited()
    await user.keyboard('{Escape}')
    await user.type(rootInput(), '2')
    expect(prompt()).toBeNull()
    expect(rootInput()).toHaveValue('D:\\Comics2')
    expect(rootInput()).toHaveFocus()
  })

  it('goes back to editing when another folder is chosen', async () => {
    const backend = new MemoryBackend()
    const user = await edited(backend)
    await user.keyboard('{Escape}')
    const release = backend.hold('pickDownloadRoot')
    await user.click(button('찾아보기...'))
    expect(prompt()).toBeNull()
    expect(button('취소')).toBeDisabled()
    await settle(release)
    expect(rootInput()).toHaveValue('D:\\Comics')
  })

  it('still saves with Enter in the field', async () => {
    const backend = new MemoryBackend()
    const user = await edited(backend)
    await user.keyboard('{Escape}')
    await user.click(rootInput())
    await user.keyboard('{Enter}')
    expect(settingsDialog()).toBeNull()
    expect(backend.settings.downloadRoot).toBe('D:\\Comics')
  })

  it('discards the draft on request', async () => {
    const backend = new MemoryBackend()
    const user = await edited(backend)
    await user.click(sidecarsCheckbox())
    await user.keyboard('{Escape}')
    await user.click(button('저장하지 않고 닫기'))
    expect(settingsDialog()).toBeNull()
    expect(settingsButton()).toHaveFocus()

    await user.click(settingsButton())
    expect(rootInput()).toHaveValue('C:\\Downloads\\HentaiPaw')
    expect(sidecarsCheckbox()).toBeChecked()
  })

  it('leaves an Escape that cancels a Hangul syllable alone', async () => {
    await edited()
    for (const composing of [{ isComposing: true }, { key: 'Process' }, { keyCode: 229 }]) {
      await settle(() => fireEvent.keyDown(rootInput(), { key: 'Escape', ...composing }))
    }
    expect(prompt()).toBeNull()
    expect(settingsDialog()).toBeVisible()
  })
})

describe('the keyboard in Settings', () => {
  /**
   * Presses Tab, or Shift+Tab, once per stop. Going round is complete when the
   * last stop is the one the focus started from.
   */
  async function goesThrough(
    user: Awaited<ReturnType<typeof start>>,
    stops: (() => HTMLElement)[],
    { shift = false } = {},
  ) {
    expect(stops.at(-1)!()).toHaveFocus()
    for (const stop of stops) {
      await user.tab({ shift })
      expect(stop()).toHaveFocus()
    }
  }
  const close = () => button('닫기')
  const browse = () => button('찾아보기...')
  const reset = () => button('기본값으로 되돌리기')
  const token = () => button('{artist} 작가')
  const mode = () => modeRadio('폴더만')
  const selects = [
    '동시에 받는 다운로드 작업 수',
    '작업마다 동시에 받는 이미지 수',
    '앱 전체 동시 요청 수',
    '한 번에 불러올 페이지 수',
  ].map((name) => () => limitSelect(name))
  const proxy = () => modeRadio('시스템 기본값')
  const proxyAddress = () => screen.getByRole('textbox', { name: '프록시 주소' })
  const resetHistory = () => button('완료 기록 초기화')
  const cancel = () => button('취소')
  const save = () => button('저장')
  const retry = () => button('다시 불러오기')
  const keepEditing = () => button('계속 편집')
  const discard = () => button('저장하지 않고 닫기')

  it('stays inside, whichever controls there are', async () => {
    const backend = new MemoryBackend()
    backend.addJob()
    backend.failNext('getSettings', 'no answer')
    const user = await startInSettings(backend)
    await goesThrough(user, [cancel, close, retry])

    await user.click(retry())
    await goesThrough(user, [browse, templateInput, token, mode, sidecarsCheckbox, ...selects, proxy, resetHistory, cancel, close, rootInput])

    await user.keyboard('2')
    const forwards = [browse, templateInput, token, mode, sidecarsCheckbox, ...selects, proxy, resetHistory, cancel, save, close]
    await goesThrough(user, [...forwards, rootInput])
    await goesThrough(user, [...forwards.reverse(), rootInput], { shift: true })

    await user.click(modeRadio('HTTP'))
    await user.type(templateInput(), '2')
    await user.keyboard('{Escape}')
    await goesThrough(user, [
      discard,
      close,
      rootInput,
      browse,
      reset,
      templateInput,
      token,
      mode,
      sidecarsCheckbox,
      ...selects,
      () => modeRadio('HTTP'),
      proxyAddress,
      resetHistory,
      keepEditing,
    ])
    // 설정의 모든 컨트롤을 네 번 돌아 기본 제한 5초에 가깝다.
  }, 15_000)

  it('starts from either end while the dialog itself has the focus', async () => {
    const backend = new MemoryBackend()
    backend.hold('getSettings')
    const user = await startInSettings(backend)
    await user.tab({ shift: true })
    expect(button('취소')).toHaveFocus()
    settingsDialog()!.focus()
    await user.tab()
    expect(button('닫기')).toHaveFocus()
  })

  it('has nowhere else to go while saving', async () => {
    const backend = new MemoryBackend()
    const user = await edited(backend)
    backend.hold('updateSettings')
    await user.keyboard('{Enter}')
    await goesThrough(user, [templateInput, rootInput])
    await goesThrough(user, [templateInput, rootInput], { shift: true })
  })

  it('does not jump to the URL input behind the dialog', async () => {
    const user = await startInSettings(new MemoryBackend())
    await user.keyboard('{Control>}l{/Control}')
    expect(rootInput()).toHaveFocus()

    await user.keyboard('{Escape}{Control>}l{/Control}')
    expect(urlInput()).toHaveFocus()
  })
})
