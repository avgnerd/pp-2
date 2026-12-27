import { createEvent, fireEvent, screen, waitFor } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { listen, rows, settle, start, submitButton, summary, urlInput } from './test/app'
import { MemoryBackend } from './test/memoryBackend'

describe('submitting text', () => {
  // A local test server: the interface must not insist on the public site.
  const origin = 'http://127.0.0.1:8080'
  const articleUrl = `${origin}/articles/1`

  it('sends nothing while the input is empty or blank', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)

    expect(submitButton()).toBeDisabled()
    await user.paste('   ')
    await user.keyboard('{Enter}')

    expect(submitButton()).toBeDisabled()
    expect(backend.submissions).toEqual([])
  })

  it('waits for Enter after a paste, then sends the trimmed URL', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)

    await user.paste(`  ${articleUrl} `)
    expect(backend.submissions).toEqual([])

    await user.keyboard('{Enter}')
    expect(backend.submissions).toEqual([articleUrl])
    expect(rows()[0]).toHaveTextContent('작품 #1')
    expect(urlInput()).toHaveValue('')
    expect(urlInput()).toHaveFocus()
    await waitFor(() =>
      expect(screen.getByRole('status')).toHaveTextContent('작품 1건을 추가했습니다.'),
    )
  })

  it('takes several lines: Shift+Enter breaks the line, Enter submits them all', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    expect(urlInput()).toHaveProperty('tagName', 'TEXTAREA')
    expect(urlInput()).toHaveAttribute('rows', '1')

    await user.keyboard('two for you{Shift>}{Enter}{/Shift}')
    await user.paste(`${articleUrl}\n${origin}/articles/2`)
    expect(backend.submissions).toEqual([])

    await user.keyboard('{Enter}')
    expect(backend.submissions).toEqual([
      `two for you\n${articleUrl}\n${origin}/articles/2`,
    ])
    expect(rows()).toHaveLength(2)
  })

  it('submits with Ctrl+Enter too, unless there is only blank space', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)

    await user.paste(' \n ')
    await user.keyboard('{Control>}{Enter}{/Control}')
    expect(backend.submissions).toEqual([])
    expect(urlInput()).toHaveValue(' \n ')

    await user.paste(articleUrl)
    await user.keyboard('{Control>}{Enter}{/Control}')
    expect(backend.submissions).toEqual([articleUrl])
  })

  it.each([
    { sign: 'isComposing', init: { isComposing: true } },
    { sign: 'key code 229', init: { keyCode: 229 } },
    { sign: 'the Process key', init: { key: 'Process' } },
  ])('leaves the keys to the Korean IME while it composes ($sign)', async ({ init }) => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    await user.paste('안녕')
    await user.keyboard('{Enter}')
    expect(summary()).toBeVisible()

    for (const key of [{ key: 'Enter' }, { key: 'Enter', ctrlKey: true }, { key: 'Escape' }]) {
      const press = createEvent.keyDown(urlInput(), { ...key, ...init })
      fireEvent(urlInput(), press)
      expect(press.defaultPrevented).toBe(false)
    }

    expect(backend.submissions).toHaveLength(1)
    expect(summary()).toBeVisible()
  })

  it('shows a pending submit, keeps focus, and refuses a second one', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    const release = backend.hold('submitText')

    await user.paste(articleUrl)
    await user.click(submitButton())

    const pending = screen.getByRole('button', { name: '추가 중...' })
    expect(pending).toBeDisabled()
    expect(pending.closest('form')).toHaveAttribute('aria-busy', 'true')
    expect(urlInput()).toHaveAttribute('readonly')
    expect(urlInput()).toHaveValue(articleUrl)
    expect(urlInput()).toHaveFocus()

    await user.keyboard('{Enter}')
    await user.keyboard('{Control>}{Enter}{/Control}')
    expect(backend.submissions).toEqual([articleUrl])

    await settle(release)
    expect(submitButton()).toBeInTheDocument()
    expect(urlInput()).not.toHaveAttribute('readonly')
    expect(urlInput()).toHaveFocus()
  })

  it('keeps events that arrive during a submit when its older answer comes last', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    const release = backend.hold('submitText')
    await user.paste(articleUrl)
    await user.keyboard('{Enter}')

    await settle(() => backend.updateJob('job-1', { status: 'downloading' }))
    expect(rows()[0]).toHaveTextContent('다운로드 중')
    expect(urlInput()).toHaveValue(articleUrl)

    await settle(release)
    expect(rows()).toHaveLength(1)
    expect(rows()[0]).toHaveTextContent('다운로드 중')
    expect(urlInput()).toHaveValue('')
  })

  it('shows the new job from the answer when its event is late', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    const release = backend.holdEvents()

    await user.paste(articleUrl)
    await user.keyboard('{Enter}')
    await waitFor(() => expect(rows()).toHaveLength(1))
    expect(rows()[0]).toHaveTextContent('작품 #1')

    await settle(release)
    expect(rows()).toHaveLength(1)
  })

  it('puts the newest job first and scrolls to it, but leaves the scroll alone otherwise', async () => {
    const backend = new MemoryBackend({ origin })
    for (let articleId = 1; articleId <= 11; articleId++) backend.addJob({ articleId })
    const user = await start(backend)
    const list = screen.getByLabelText('다운로드 작업 영역')

    list.scrollTop = 300
    await settle(() => backend.updateJob('job-2', { status: 'downloading' }))
    expect(list.scrollTop).toBe(300)

    await user.paste(`${origin}/articles/12`)
    await user.keyboard('{Enter}')
    expect(list.scrollTop).toBe(0)
    expect(rows().map((row) => /#\d+/.exec(row.textContent)?.[0])).toEqual(
      ['#12', '#11', '#10', '#9', '#8', '#7', '#6', '#5', '#4', '#3', '#2', '#1'],
    )
  })

  const other = 'https://example.com/articles/5'
  const active = `${origin}/articles/7`
  const listing = `${origin}/artists/example?page=2`
  const cleared = ''

  it.each([
    { found: 'nothing', lines: [other], says: '추가할 수 있는 작품 URL을 찾지 못했습니다.', keeps: true },
    { found: 'new Articles', lines: [articleUrl, `${origin}/articles/2`], says: '작품 2건을 추가했습니다.' },
    {
      found: 'active Articles',
      lines: [active],
      says: '이미 대기·진행·일시정지 중인 작품 1건은 중복으로 건너뛰었습니다.',
    },
    { found: 'Listings', lines: [listing], says: '목록 URL 1개는 아직 지원하지 않습니다.', keeps: true },
    {
      found: 'new Articles and duplicates',
      lines: [articleUrl, articleUrl, active],
      says: '작품 1건을 추가했습니다. 중복 2건은 건너뛰었습니다.',
    },
    {
      found: 'new Articles and Listings',
      lines: [articleUrl, listing],
      says: '작품 1건을 추가했습니다. 목록 URL 1개는 아직 지원하지 않습니다.',
    },
    {
      found: 'duplicates and Listings',
      lines: [active, listing],
      says: '중복 1건은 건너뛰었습니다. 목록 URL 1개는 아직 지원하지 않습니다.',
      keeps: true,
    },
    {
      found: 'all three',
      lines: [articleUrl, active, listing],
      says: '작품 1건을 추가했습니다. 중복 1건은 건너뛰었고, 목록 URL 1개는 아직 지원하지 않습니다.',
    },
  ])('sums up a text with $found', async ({ lines, says, keeps }) => {
    const backend = new MemoryBackend({ origin, listings: [{ kind: 'artist', url: listing }] })
    backend.addJob({ articleId: 7 })
    const user = await start(backend)
    const heard = listen()
    const list = screen.getByLabelText('다운로드 작업 영역')
    list.scrollTop = 300
    const typed = lines.join('\n')
    const { revision } = backend.snapshot()

    await user.paste(typed)
    await user.keyboard('{Enter}')

    expect(summary()).toHaveTextContent(says)
    await waitFor(() => expect(heard).toEqual([says]))
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(urlInput()).toBeValid()
    expect(urlInput()).toHaveAccessibleDescription(says)
    // Browsers read the label of a button inside the description too, which the
    // matcher above does not notice.
    expect(document.getElementById(urlInput().getAttribute('aria-describedby')!)).not.toContainElement(
      screen.getByRole('button', { name: '결과 닫기' }),
    )
    expect(urlInput()).toHaveValue(keeps ? typed : cleared)
    const adds = says.includes('추가했습니다')
    expect(list.scrollTop).toBe(adds ? 0 : 300)
    expect(backend.snapshot().revision).toBe(adds ? revision + 1 : revision)
  })

  describe('a visible summary', () => {
    async function withSummary() {
      const backend = new MemoryBackend({ origin })
      const user = await start(backend)
      await user.paste('nope')
      await user.keyboard('{Enter}')
      expect(summary()).toBeVisible()
      return { backend, user }
    }

    it('outlasts unrelated snapshots', async () => {
      const { backend } = await withSummary()
      await settle(() => backend.addJob())
      expect(summary()).toBeVisible()
    })

    it('gives way to the helper text on typing', async () => {
      const { user } = await withSummary()
      await user.keyboard('x')
      expect(summary()).toBeNull()
      expect(urlInput()).toHaveAccessibleDescription(
        '작품 URL이나 URL이 포함된 글을 붙여넣고 Enter 키를 누르거나, 링크를 창에 끌어다 놓으면 추가됩니다. (Shift+Enter: 줄바꿈)',
      )
    })

    it('closes with Escape, keeping the text', async () => {
      const { user } = await withSummary()
      await user.keyboard('{Escape}')
      expect(summary()).toBeNull()
      expect(urlInput()).toHaveValue('nope')
    })

    it('closes with its button, which hands the focus back', async () => {
      const { user } = await withSummary()
      await user.click(screen.getByRole('button', { name: '결과 닫기' }))
      expect(summary()).toBeNull()
      expect(urlInput()).toHaveFocus()
      expect(urlInput()).toHaveValue('nope')
    })

    it('is gone while the next submission is pending', async () => {
      const { backend, user } = await withSummary()
      const release = backend.hold('submitText')
      await user.keyboard('{Enter}')
      expect(summary()).toBeNull()
      await settle(release)
      expect(summary()).toBeVisible()
    })
  })

  it('shows a big submission newest first, with two jobs running and the rest waiting', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    const statuses = () => rows().map((row) => /대기 중|확인 중|완료/.exec(row.textContent)?.[0])
    const revisions: number[] = []
    await backend.onJobsChanged(({ revision }) => revisions.push(revision))
    await user.paste([1, 2, 3, 4].map((id) => `${origin}/articles/${id}`).join('\n'))
    await user.keyboard('{Enter}')

    expect(rows().map((row) => /#\d+/.exec(row.textContent)?.[0])).toEqual(['#4', '#3', '#2', '#1'])
    expect(statuses()).toEqual(['대기 중', '대기 중', '확인 중', '확인 중'])
    expect(screen.getByText('진행 중 4건')).toBeVisible()
    expect(revisions).toEqual([1])

    await settle(() => backend.updateJob('job-1', { status: 'completed' }))
    expect(statuses()).toEqual(['대기 중', '확인 중', '확인 중', '완료'])
    expect(revisions).toEqual([1, 2])
  })

  it('puts the focus back in the input when a click submits from elsewhere and fails', async () => {
    const backend = new MemoryBackend({ origin })
    backend.addJob()
    backend.failNext('submitText', 'ipc channel closed')
    const user = await start(backend)
    await user.paste(articleUrl)
    await user.tab()
    await user.tab()
    expect(screen.getByLabelText('다운로드 작업 영역')).toHaveFocus()

    await user.click(submitButton())

    expect(screen.getByRole('alert')).toBeVisible()
    expect(urlInput()).toHaveFocus()
    expect(urlInput()).toHaveValue(articleUrl)
  })

  it('drops an error on typing or Escape, keeping the text', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    await user.paste('nope')
    for (const key of ['{Escape}', 'x']) {
      backend.failNext('submitText', 'ipc channel closed')
      await user.keyboard('{Enter}')
      expect(screen.getByRole('alert')).toBeVisible()
      expect(urlInput()).toBeInvalid()
      await settle(() => backend.addJob())
      expect(screen.getByRole('alert')).toBeVisible()

      await user.keyboard(key)
      expect(screen.queryByRole('alert')).not.toBeInTheDocument()
      expect(urlInput()).toBeValid()
    }
    expect(urlInput()).toHaveValue('nopex')
  })

  it.each([
    {
      failure: 'a code this version does not know',
      reason: { code: 'brand_new_code', message: 'something new' },
      primary: '알 수 없는 오류로 URL을 추가하지 못했습니다.',
      technical: 'brand_new_code · something new',
    },
    {
      failure: 'a backend that cannot be reached',
      reason: 'ipc channel closed',
      primary: '다운로더 서비스가 응답하지 않습니다.',
      technical: 'ipc channel closed',
    },
  ])('explains $failure', async ({ reason, primary, technical }) => {
    const backend = new MemoryBackend({ origin })
    backend.failNext('submitText', reason)
    const user = await start(backend)

    await user.paste(articleUrl)
    await user.keyboard('{Enter}')

    expect(screen.getByRole('alert')).toHaveTextContent(primary)
    expect(screen.getByText(technical)).toHaveAttribute('lang', 'en')
    expect(urlInput()).toHaveAccessibleDescription(primary)
    expect(urlInput()).toBeInvalid()
    expect(urlInput()).toHaveFocus()
    expect(urlInput()).toHaveValue(articleUrl)
  })

  it('jumps back to the URL and selects it with Ctrl+L', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    await user.paste('old text')
    await user.tab()
    expect(urlInput()).not.toHaveFocus()

    await user.keyboard('{Control>}l{/Control}')
    expect(urlInput()).toHaveFocus()
    await user.paste(articleUrl)

    expect(urlInput()).toHaveValue(articleUrl)
  })
})
