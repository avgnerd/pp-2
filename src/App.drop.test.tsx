import { fireEvent, screen, waitFor } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { listen, rows, settle, start, submitButton, summary, urlInput } from './test/app'
import { dragOf, dragOnto, fileDrag, linkDrag, send } from './test/drag'
import { MemoryBackend } from './test/memoryBackend'

const article = (id: number) => `https://hentaipaw.com/articles/${id}`
const invitation = () => screen.queryByText('여기에 놓아 다운로드 작업 추가')
const refusal = () => screen.queryByText('파일이나 이미지는 지원하지 않습니다')
const heading = () => screen.getByRole('heading', { level: 1 })

describe('dropping text on the window', () => {
  it('invites a link and submits it, leaving the draft alone', async () => {
    const backend = new MemoryBackend()
    const user = await start(backend)
    const heard = listen()
    await user.paste('my draft')

    const drag = linkDrag(article(5))
    expect(await dragOnto(heading(), drag)).toBe(true)
    expect(drag.dropEffect).toBe('copy')
    expect(invitation()).toBeVisible()
    expect(screen.getByText('브라우저 링크나 텍스트에서 작품이나 목록 URL을 자동으로 추출합니다.')).toBeVisible()
    expect(invitation()!.closest('[aria-hidden="true"]')).not.toBeNull()

    expect(await send('drop', heading(), drag)).toBe(true)
    expect(invitation()).toBeNull()
    expect(backend.submissions).toEqual([article(5)])
    expect(rows()[0]).toHaveTextContent('작품 #5')
    expect(summary()).toHaveTextContent('작품 1건을 추가했습니다.')
    await waitFor(() => expect(heard).toEqual(['작품 1건을 추가했습니다.']))
    expect(urlInput()).toHaveValue('my draft')
  })

  it('takes a drop on the input as a submission, not as typing', async () => {
    const backend = new MemoryBackend()
    await start(backend)
    const drag = dragOf({ 'text/plain': `look\n${article(5)}` })

    expect(await dragOnto(urlInput(), drag)).toBe(true)
    expect(drag.dropEffect).toBe('copy')
    expect(await send('drop', urlInput(), drag)).toBe(true)

    expect(backend.submissions).toEqual([`look\n${article(5)}`])
    expect(urlInput()).toHaveValue('')
  })

  it.each([
    {
      carrying: 'a link that both types repeat',
      data: { 'text/uri-list': `${article(12)}\r\n`, 'text/plain': article(12) },
      submits: article(12),
    },
    {
      carrying: 'a link that the text mentions among other words',
      data: { 'text/uri-list': article(12), 'text/plain': `추천 ${article(12)}` },
      submits: `추천 ${article(12)}`,
    },
    {
      carrying: 'a link whose URL begins another one in the text',
      data: { 'text/uri-list': article(12), 'text/plain': `see ${article(123)}` },
      submits: `see ${article(123)}\n${article(12)}`,
    },
    {
      carrying: 'a commented list of links only',
      data: { 'text/uri-list': `# from the browser\r\n${article(1)}\r\n\r\n ${article(2)} ` },
      submits: `${article(1)}\n${article(2)}`,
    },
    {
      carrying: 'a linked image',
      data: { Files: '', 'text/uri-list': article(3) },
      submits: article(3),
    },
  ])('submits $carrying', async ({ data, submits }) => {
    const backend = new MemoryBackend()
    await start(backend)
    const drag = dragOf(data)
    await dragOnto(heading(), drag)
    expect(drag.dropEffect).toBe('copy')
    await send('drop', heading(), drag)
    expect(backend.submissions).toEqual([submits])
  })

  it('says so when an accepted drop turns out to be empty', async () => {
    const backend = new MemoryBackend()
    await start(backend)
    const heard = listen()
    const drag = dragOf({ 'text/plain': ' \n ', 'text/uri-list': '# nothing' })
    await dragOnto(heading(), drag)
    await send('drop', heading(), drag)

    const notice = '끌어다 놓은 항목에 텍스트나 URL이 없습니다.'
    expect(backend.submissions).toEqual([])
    expect(summary()).toHaveTextContent(notice)
    await waitFor(() => expect(heard).toEqual([notice]))
  })

  it('explains a failed drop without blaming the draft', async () => {
    const backend = new MemoryBackend()
    backend.failNext('submitText', { code: 'internal_error', message: 'worker is gone' })
    const user = await start(backend)
    await user.paste('my draft')
    const drag = linkDrag(article(5))
    await dragOnto(heading(), drag)
    await send('drop', heading(), drag)

    expect(screen.getByRole('alert')).toHaveTextContent('앱 내부 오류로 다운로드 작업을')
    expect(screen.getByText('internal_error · worker is gone')).toHaveAttribute('lang', 'en')
    expect(urlInput()).toBeValid()
    expect(urlInput()).toHaveValue('my draft')
  })

  it.each([
    { focused: 'the queue', target: () => screen.getByLabelText('다운로드 작업 영역') },
    { focused: 'nothing', target: () => document.body },
  ])('leaves the focus alone while a drop runs and fails, with $focused focused', async ({ target }) => {
    const backend = new MemoryBackend()
    backend.addJob()
    backend.failNext('submitText', 'ipc channel closed')
    await start(backend)
    urlInput().blur()
    target().focus()
    const release = backend.hold('submitText')

    await send('drop', heading(), linkDrag(article(5)))
    expect(screen.getByRole('button', { name: '추가 중...' })).toBeDisabled()
    expect(target()).toHaveFocus()

    await settle(release)
    expect(screen.getByRole('alert')).toBeVisible()
    expect(target()).toHaveFocus()
  })

  it('keeps the focus in the input when the control that had it goes away', async () => {
    const backend = new MemoryBackend()
    const user = await start(backend)
    await user.paste('nothing here')
    await user.keyboard('{Enter}')
    screen.getByRole('button', { name: '결과 닫기' }).focus()

    await send('drop', heading(), linkDrag(article(5)))
    expect(urlInput()).toHaveFocus()
  })
})

describe('refused drags', () => {
  it('turns files away', async () => {
    const backend = new MemoryBackend()
    await start(backend)
    const drag = fileDrag()

    expect(await dragOnto(heading(), drag)).toBe(true)
    expect(drag.dropEffect).toBe('none')
    expect(refusal()).toBeVisible()
    expect(screen.getByText('브라우저에서 링크나 텍스트를 끌어다 놓아 주세요.')).toBeVisible()

    expect(await send('drop', heading(), drag)).toBe(true)
    expect(refusal()).toBeNull()
    expect(backend.submissions).toEqual([])
    expect(summary()).toBeNull()
  })

  it('shows nothing for content of an unknown kind', async () => {
    const backend = new MemoryBackend()
    await start(backend)
    const drag = dragOf({ 'application/x-other': 'x' })
    expect(await dragOnto(heading(), drag)).toBe(true)
    expect(drag.dropEffect).toBe('none')
    expect(invitation()).toBeNull()
    expect(refusal()).toBeNull()
    expect(await send('drop', heading(), drag)).toBe(true)
    expect(backend.submissions).toEqual([])
  })

  /** Neither invited, nor taken in, nor left to the browser. */
  async function expectBlocked(backend: MemoryBackend) {
    const before = [...backend.submissions]
    for (const drag of [linkDrag(article(6)), fileDrag()]) {
      expect(await dragOnto(heading(), drag)).toBe(true)
      expect(drag.dropEffect).toBe('none')
      expect(invitation()).toBeNull()
      expect(refusal()).toBeNull()
      expect(await send('drop', heading(), drag)).toBe(true)
    }
    expect(backend.submissions).toEqual(before)
  }

  it('blocks drops while a submission is pending, whether typed or dropped', async () => {
    const backend = new MemoryBackend()
    await start(backend)
    const release = backend.hold('submitText')
    await dragOnto(heading(), linkDrag(article(5)))
    await send('drop', heading(), linkDrag(article(5)))

    expect(screen.getByRole('button', { name: '추가 중...' })).toBeDisabled()
    expect(urlInput()).toHaveAttribute('readonly')
    await expectBlocked(backend)

    await settle(release)
    expect(submitButton()).toBeInTheDocument()
    expect(backend.submissions).toEqual([article(5)])
  })

  it('blocks drops while the list is loading', async () => {
    const backend = new MemoryBackend()
    backend.hold('listJobs')
    await start(backend)
    await expectBlocked(backend)
  })

  it('blocks drops while the backend cannot be reached', async () => {
    const backend = new MemoryBackend()
    backend.failNext('listJobs', 'unreachable')
    await start(backend)
    await expectBlocked(backend)
  })
})

describe('the drop overlay', () => {
  it('stays while the drag crosses elements, and goes when it leaves the window', async () => {
    await start(new MemoryBackend())
    const drag = linkDrag(article(5))
    await dragOnto(heading(), drag)
    await send('dragEnter', urlInput(), drag)
    await send('dragLeave', heading(), drag)
    expect(invitation()).toBeVisible()

    await send('dragLeave', urlInput(), drag)
    expect(invitation()).toBeNull()
  })

  it('goes even when the element under the pointer was removed meanwhile', async () => {
    const backend = new MemoryBackend()
    await start(backend)
    const drag = linkDrag(article(5))
    await dragOnto(screen.getByText('다운로드 작업이 없습니다'), drag)
    await settle(() => backend.addJob())
    await send('dragEnter', heading(), drag)
    await send('dragLeave', heading(), drag)
    expect(invitation()).toBeNull()
  })

  it('never outlives the drag', async () => {
    await start(new MemoryBackend())
    for (const end of [
      () => send('dragEnd', heading(), linkDrag(article(5))),
      () => settle(() => fireEvent.blur(window)),
    ]) {
      await dragOnto(heading(), linkDrag(article(5)))
      expect(invitation()).toBeVisible()
      await end()
      expect(invitation()).toBeNull()
    }
  })
})

describe('drags that start inside the window', () => {
  it('leaves moving text within the input to the browser', async () => {
    const backend = new MemoryBackend()
    const user = await start(backend)
    await user.paste('one two')
    const drag = dragOf({ 'text/plain': 'one' })

    await send('dragStart', urlInput(), drag)
    expect(await dragOnto(urlInput(), drag)).toBe(false)
    expect(invitation()).toBeNull()
    expect(await send('drop', urlInput(), drag)).toBe(false)
    await send('dragEnd', urlInput(), drag)
    expect(backend.submissions).toEqual([])

    // The next drag comes from outside again.
    const next = linkDrag(article(5))
    expect(await dragOnto(urlInput(), next)).toBe(true)
    expect(invitation()).toBeVisible()
  })

  it('refuses them anywhere else', async () => {
    const backend = new MemoryBackend()
    await start(backend)
    const drag = dragOf({ 'text/plain': article(5) })
    await send('dragStart', urlInput(), drag)

    expect(await dragOnto(heading(), drag)).toBe(true)
    expect(drag.dropEffect).toBe('none')
    expect(invitation()).toBeNull()
    expect(await send('drop', heading(), drag)).toBe(true)
    expect(backend.submissions).toEqual([])
  })
})
