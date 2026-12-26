import { screen, waitFor } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import {
  button,
  listen,
  rootInput,
  rows,
  settingsButton,
  settingsDialog,
  settle,
  start,
  summary,
  urlInput,
} from './test/app'
import { dragOnto, fileDrag, linkDrag, send } from './test/drag'
import { MemoryBackend } from './test/memoryBackend'

const article = 'https://hentaipaw.com/articles/5'
const unavailable = '다운로더 서비스가 응답하지 않습니다.'

/** Submits an Article, and opens Settings before the answer arrives. */
async function submitThenOpenSettings(way: 'draft' | 'drop', failure?: unknown) {
  const backend = new MemoryBackend()
  const user = await start(backend)
  if (failure) backend.failNext('submitText', failure)
  const release = backend.hold('submitText')
  if (way === 'draft') {
    await user.click(urlInput())
    await user.paste(article)
    await user.keyboard('{Enter}')
  } else {
    const drag = linkDrag(article)
    await dragOnto(urlInput(), drag)
    await send('drop', urlInput(), drag)
  }
  await user.click(settingsButton())
  return { backend, user, release, heard: listen() }
}

describe.each(['draft', 'drop'] as const)('a pending %s when Settings opens', (way) => {
  it('succeeds without taking the focus out of the dialog', async () => {
    const { user, release, heard } = await submitThenOpenSettings(way)
    expect(rootInput()).toHaveFocus()
    await user.tab()
    await settle(release)

    expect(button('찾아보기...')).toHaveFocus()
    expect(heard).toEqual(['작품 1건을 추가했습니다.'])

    await user.keyboard('{Escape}')
    expect(settingsButton()).toHaveFocus()
    expect(summary()).toHaveTextContent('작품 1건을 추가했습니다.')
    expect(rows()).toHaveLength(1)
  })

  it.each([
    ['the backend does not answer', 'IPC error: no answer', unavailable],
    [
      'the engine fails',
      { code: 'brand_new_code', message: 'raw detail' },
      '알 수 없는 오류로 URL을 추가하지 못했습니다.',
    ],
  ])('says once that it failed when %s, and leaves the focus alone', async (_, reason, message) => {
    const { user, release, heard } = await submitThenOpenSettings(way, reason)
    await user.tab()
    await settle(release)

    expect(button('찾아보기...')).toHaveFocus()
    // Says what failed: inside Settings, the message alone could be about a setting.
    expect(heard).toEqual([`URL 추가 실패: ${message}`])

    // An alert that comes into view with the main window would be read again.
    await user.keyboard('{Escape}')
    expect(settingsButton()).toHaveFocus()
    expect(screen.getByText(message)).toBeVisible()
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(heard).toHaveLength(1)
  })
})

it('leaves a failure to its alert while Settings is closed', async () => {
  const { backend, user, release, heard } = await submitThenOpenSettings('draft', 'no answer')
  await user.keyboard('{Escape}')
  await settle(release)
  expect(screen.getByRole('alert')).toHaveTextContent(unavailable)
  expect(heard).toEqual([])

  backend.failNext('submitText', 'no answer')
  await user.click(urlInput())
  await user.keyboard('{Enter}')
  await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent(unavailable))
  expect(urlInput()).toHaveFocus()
})

describe('a drag while Settings is open', () => {
  it.each([
    ['a link', () => linkDrag(article)],
    ['a file', fileDrag],
  ])('refuses %s on the dialog and beside it, and leaves the focus alone', async (_, carry) => {
    const backend = new MemoryBackend()
    const user = await start(backend)
    await user.click(settingsButton())
    const heard = listen()

    for (const target of [rootInput(), settingsDialog()!.parentElement!]) {
      const drag = carry()
      expect(await dragOnto(target, drag)).toBe(true)
      expect(drag.dropEffect).toBe('none')
      expect(document.querySelector('.drop-overlay')).toBeNull()
      expect(await send('drop', target, drag)).toBe(true)
    }
    expect(backend.submissions).toEqual([])
    expect(rootInput()).toHaveFocus()
    expect(rootInput()).toHaveValue('C:\\Downloads\\HentaiPaw')
    expect(heard).toEqual([])

    await user.keyboard('{Escape}')
    const drag = linkDrag(article)
    await dragOnto(urlInput(), drag)
    expect(drag.dropEffect).toBe('copy')
  })
})
