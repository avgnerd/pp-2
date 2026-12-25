import { fireEvent, screen } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import {
  button,
  rootInput,
  settingsButton,
  settingsDialog,
  settle,
  start,
  startInSettings,
  urlInput,
} from './test/app'
import { dragOnto, linkDrag, send } from './test/drag'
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
    await user.keyboard('{Escape}')
    await user.click(button('저장하지 않고 닫기'))
    expect(settingsDialog()).toBeNull()
    expect(settingsButton()).toHaveFocus()

    await user.click(settingsButton())
    expect(rootInput()).toHaveValue('C:\\Downloads\\HentaiPaw')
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
  /** Presses Tab until the focus has been everywhere, and tells where it was. */
  async function round(user: Awaited<ReturnType<typeof start>>, shift = false) {
    const start = document.activeElement
    const names: (string | null)[] = []
    do {
      await user.tab({ shift })
      const focused = document.activeElement!
      names.push(focused.getAttribute('aria-label') ?? (focused.textContent || focused.id))
    } while (document.activeElement !== start && names.length < 20)
    return names
  }
  const input = 'settings-download-root-input'

  it('stays inside, whichever controls there are', async () => {
    const backend = new MemoryBackend()
    backend.addJob()
    backend.failNext('getSettings', 'no answer')
    const user = await startInSettings(backend)
    expect(await round(user)).toEqual(['취소', '닫기', '다시 불러오기'])

    await user.click(button('다시 불러오기'))
    expect(await round(user)).toEqual(['찾아보기...', '취소', '닫기', input])

    await user.keyboard('2')
    expect(await round(user)).toEqual(['찾아보기...', '취소', '저장', '닫기', input])
    expect(await round(user, true)).toEqual(['닫기', '저장', '취소', '찾아보기...', input])

    await user.keyboard('{Escape}')
    expect(await round(user)).toEqual([
      '저장하지 않고 닫기',
      '닫기',
      input,
      '찾아보기...',
      '계속 편집',
    ])
  })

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
    await user.tab()
    expect(rootInput()).toHaveFocus()
    await user.tab({ shift: true })
    expect(rootInput()).toHaveFocus()
  })

  it('does not jump to the URL input behind the dialog', async () => {
    const user = await startInSettings(new MemoryBackend())
    await user.keyboard('{Control>}l{/Control}')
    expect(rootInput()).toHaveFocus()

    await user.keyboard('{Escape}{Control>}l{/Control}')
    expect(urlInput()).toHaveFocus()
  })
})

describe('dropping a link while Settings is open', () => {
  it('is refused, without any sign or navigation', async () => {
    const backend = new MemoryBackend()
    await startInSettings(backend)
    const drag = linkDrag('https://hentaipaw.com/articles/5')

    expect(await dragOnto(rootInput(), drag)).toBe(true)
    expect(drag.dropEffect).toBe('none')
    expect(screen.queryByText('여기에 놓아 다운로드 작업 추가')).not.toBeInTheDocument()
    expect(await send('drop', rootInput(), drag)).toBe(true)
    expect(backend.submissions).toEqual([])
    expect(settingsDialog()).toBeVisible()
  })
})
