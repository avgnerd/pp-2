import { screen, waitFor } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import { rows, settle, start, submitButton, urlInput } from './test/app'
import { MemoryBackend } from './test/memoryBackend'

describe('submitting an Article URL', () => {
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
      expect(screen.getByRole('status')).toHaveTextContent('다운로드 작업이 추가되었습니다.'),
    )
  })

  it('shows a pending submit, keeps focus, and refuses a second one', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    const release = backend.hold('submitArticleUrl')

    await user.paste(articleUrl)
    await user.click(submitButton())

    const pending = screen.getByRole('button', { name: '추가 중...' })
    expect(pending).toBeDisabled()
    expect(pending.closest('form')).toHaveAttribute('aria-busy', 'true')
    expect(urlInput()).toHaveAttribute('readonly')
    expect(urlInput()).toHaveValue(articleUrl)
    expect(urlInput()).toHaveFocus()

    await user.keyboard('{Enter}')
    expect(backend.submissions).toEqual([articleUrl])

    await settle(release)
    expect(submitButton()).toBeInTheDocument()
    expect(urlInput()).not.toHaveAttribute('readonly')
    expect(urlInput()).toHaveFocus()
  })

  it('keeps events that arrive during a submit when its older answer comes last', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    const release = backend.hold('submitArticleUrl')
    await user.paste(articleUrl)
    await user.keyboard('{Enter}')

    await settle(() => backend.updateJob('job-1', { status: 'resolving' }))
    expect(rows()[0]).toHaveTextContent('확인 중')
    expect(urlInput()).toHaveValue(articleUrl)

    await settle(release)
    expect(rows()).toHaveLength(1)
    expect(rows()[0]).toHaveTextContent('확인 중')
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
    await settle(() => backend.updateJob('job-2', { status: 'resolving' }))
    expect(list.scrollTop).toBe(300)

    await user.paste(`${origin}/articles/12`)
    await user.keyboard('{Enter}')
    expect(list.scrollTop).toBe(0)
    expect(rows().map((row) => /#\d+/.exec(row.textContent)?.[0])).toEqual(
      ['#12', '#11', '#10', '#9', '#8', '#7', '#6', '#5', '#4', '#3', '#2', '#1'],
    )
  })

  it('explains a refused URL and keeps it for correction', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)

    await user.paste('https://example.com/nope')
    await user.keyboard('{Enter}')

    expect(screen.getByRole('alert')).toHaveTextContent('올바른 작품 URL이 아닙니다.')
    expect(screen.getByText(/^invalid_article_url · Only Article URLs on/)).toHaveAttribute('lang', 'en')
    expect(urlInput()).toHaveValue('https://example.com/nope')
    expect(urlInput()).toHaveFocus()
    expect(urlInput()).toBeInvalid()
    expect(urlInput()).toHaveAccessibleDescription('올바른 작품 URL이 아닙니다.')

    await settle(() => backend.addJob())
    expect(screen.getByRole('alert')).toBeVisible()

    await user.keyboard('x')
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(urlInput()).toBeValid()
    expect(urlInput()).toHaveAccessibleDescription(
      '작품 URL을 붙여넣고 Enter 키를 누르면 다운로드 작업이 시작됩니다.',
    )
  })

  it('dismisses the refusal with Escape without losing the text', async () => {
    const backend = new MemoryBackend({ origin })
    const user = await start(backend)
    await user.paste('nope')
    await user.keyboard('{Enter}')
    expect(screen.getByRole('alert')).toBeVisible()

    await user.keyboard('{Escape}')

    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(urlInput()).toBeValid()
    expect(urlInput()).toHaveValue('nope')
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
    backend.failNext('submitArticleUrl', reason)
    const user = await start(backend)

    await user.paste(articleUrl)
    await user.keyboard('{Enter}')

    expect(screen.getByRole('alert')).toHaveTextContent(primary)
    expect(screen.getByText(technical)).toHaveAttribute('lang', 'en')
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
