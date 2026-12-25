import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'

import { App } from './App'
import type { ArticleMetadata } from './backend/types'
import { InMemoryBackendAdapter } from './test/InMemoryBackendAdapter'

const URL_9000001 = 'https://hentaipaw.com/articles/9000001'

function fixtureMetadata(overrides: Partial<ArticleMetadata> = {}): ArticleMetadata {
  return {
    articleId: 9000001,
    title: 'Sample Fixture Article',
    artists: [{ id: 44557, name: 'Sample Artist' }],
    groups: [],
    parodies: [{ id: 2807, name: 'Sample Parody' }],
    characters: [],
    tags: [
      { id: 165, name: 'sample tag 43' },
      { id: 181, name: 'sample tag 44' },
    ],
    language: { kind: 'mapped', name: '中文', code: 'zh' },
    category: { id: 1, name: 'Hentai CG' },
    coverUrl: 'https://cdn.imagedeliveries.com/9000001/thumbnails/cover.webp',
    ...overrides,
  }
}

async function renderApp() {
  const adapter = new InMemoryBackendAdapter()
  render(<App adapter={adapter} />)
  await screen.findByText(/no download jobs yet/i)
  return adapter
}

describe('<App /> with an in-memory stateful BackendAdapter', () => {
  it('shows the Article URL form and an empty Download Jobs state', async () => {
    const adapter = await renderApp()

    expect(
      screen.getByRole('heading', { level: 1, name: 'HentaiPaw Downloader' }),
    ).toBeInTheDocument()
    expect(screen.getByRole('textbox', { name: 'Article URL' })).toBeInTheDocument()
    expect(screen.getByRole('button', { name: 'Start Download' })).toBeEnabled()
    expect(
      screen.getByRole('heading', { level: 2, name: 'Download Jobs' }),
    ).toBeInTheDocument()
    expect(screen.getByText(/no download jobs yet/i)).toBeInTheDocument()
    expect(screen.queryByRole('progressbar')).not.toBeInTheDocument()
    expect(await adapter.listJobs()).toEqual({ revision: 0, jobs: [] })
  })

  it('pasting an Article URL creates a Download Job, shows Slide progress, and reports the saved folder', async () => {
    const user = userEvent.setup()
    const adapter = await renderApp()
    const input = screen.getByRole('textbox', { name: 'Article URL' })

    await user.type(input, URL_9000001)
    await user.click(screen.getByRole('button', { name: 'Start Download' }))

    expect(
      await screen.findByRole('heading', { level: 3, name: 'Article 9000001' }),
    ).toBeInTheDocument()
    expect(screen.getByText('Queued')).toBeInTheDocument()
    expect(input).toHaveValue('')
    expect(adapter.currentJobs()).toHaveLength(1)
    const jobId = adapter.currentJobs()[0].id

    act(() => {
      adapter.patchJob(jobId, { status: 'resolving' })
    })
    expect(await screen.findByText('Resolving Article')).toBeInTheDocument()
    expect(
      screen.getByText(/reading article metadata and the slide sequence/i),
    ).toBeInTheDocument()

    act(() => {
      adapter.patchJob(jobId, { metadata: fixtureMetadata() })
    })
    expect(
      await screen.findByRole('heading', { level: 3, name: 'Sample Fixture Article' }),
    ).toBeInTheDocument()
    expect(screen.getByText('Sample Artist')).toBeInTheDocument()
    expect(screen.getByText('中文 (zh)')).toBeInTheDocument()
    expect(screen.getByText('Hentai CG')).toBeInTheDocument()
    expect(screen.getByText('sample tag 43')).toBeInTheDocument()
    expect(screen.getByText('Sample Parody')).toBeInTheDocument()

    const outputFolder = 'C:\\Users\\test\\Downloads\\HentaiPaw Downloader\\9000001'
    act(() => {
      adapter.patchJob(jobId, {
        status: 'downloading',
        progress: { completed: 1, total: 3 },
        outputFolder,
      })
    })
    expect(await screen.findByText('Downloading Slides')).toBeInTheDocument()
    expect(screen.getByText('1 of 3 Slides saved')).toBeInTheDocument()
    let progressbar = screen.getByRole('progressbar', {
      name: 'Slide progress for Article 9000001',
    })
    expect(progressbar).toHaveAttribute('aria-valuenow', '1')
    expect(progressbar).toHaveAttribute('aria-valuemax', '3')

    act(() => {
      adapter.patchJob(jobId, { progress: { completed: 2, total: 3 } })
    })
    expect(await screen.findByText('2 of 3 Slides saved')).toBeInTheDocument()
    progressbar = screen.getByRole('progressbar', {
      name: 'Slide progress for Article 9000001',
    })
    expect(progressbar).toHaveAttribute('aria-valuenow', '2')

    act(() => {
      adapter.patchJob(jobId, {
        status: 'completed',
        progress: { completed: 3, total: 3 },
        outputFolder,
      })
    })
    expect(await screen.findByText('Completed')).toBeInTheDocument()
    expect(screen.getByText('Saved 3 Slides to')).toBeInTheDocument()
    expect(screen.getByText(outputFolder)).toBeInTheDocument()
    expect(
      screen.getByRole('progressbar', { name: 'Slide progress for Article 9000001' }),
    ).toHaveAttribute('aria-valuenow', '3')
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(adapter.currentJobs()[0]).toMatchObject({
      status: 'completed',
      progress: { completed: 3, total: 3 },
    })
  })

  it('shows a failed Download Job and its error without claiming completion', async () => {
    const user = userEvent.setup()
    const adapter = await renderApp()

    await user.type(screen.getByRole('textbox', { name: 'Article URL' }), URL_9000001)
    await user.click(screen.getByRole('button', { name: 'Start Download' }))
    await screen.findByRole('heading', { level: 3, name: 'Article 9000001' })
    const jobId = adapter.currentJobs()[0].id

    act(() => {
      adapter.patchJob(jobId, {
        status: 'downloading',
        metadata: fixtureMetadata(),
        progress: { completed: 1, total: 2 },
        outputFolder: 'C:\\Users\\test\\Downloads\\HentaiPaw Downloader\\9000001',
      })
      adapter.patchJob(jobId, {
        status: 'failed',
        error: { code: 'http_error', message: 'The site returned HTTP 500 for the Slide 2.' },
      })
    })

    expect(await screen.findByText('Failed')).toBeInTheDocument()
    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent('The site returned HTTP 500 for the Slide 2.')
    expect(screen.getByText('1 of 2 Slides saved')).toBeInTheDocument()
    expect(screen.queryByText('Completed')).not.toBeInTheDocument()
    expect(screen.queryByText(/Saved \d+ Slides to/)).not.toBeInTheDocument()
    expect(
      screen.getByRole('progressbar', { name: 'Slide progress for Article 9000001' }),
    ).toHaveAttribute('aria-valuenow', '1')
    expect(adapter.currentJobs()[0].status).toBe('failed')
  })

  it('shows a backend submission error and keeps the input', async () => {
    const user = userEvent.setup()
    const adapter = await renderApp()
    const input = screen.getByRole('textbox', { name: 'Article URL' })

    await user.type(input, 'not an article url')
    await user.click(screen.getByRole('button', { name: 'Start Download' }))

    const alert = await screen.findByRole('alert')
    expect(alert).toHaveTextContent(/only one article url/i)
    expect(input).toHaveValue('not an article url')
    expect(screen.getByRole('button', { name: 'Start Download' })).toBeEnabled()
    expect(screen.getByText(/no download jobs yet/i)).toBeInTheDocument()
    expect(adapter.currentJobs()).toHaveLength(0)
  })

  it('keeps unrecognized and missing languages explicit and never invents a BCP 47 code', async () => {
    const user = userEvent.setup()
    const adapter = await renderApp()

    await user.type(screen.getByRole('textbox', { name: 'Article URL' }), URL_9000001)
    await user.click(screen.getByRole('button', { name: 'Start Download' }))
    await screen.findByRole('heading', { level: 3, name: 'Article 9000001' })
    const jobId = adapter.currentJobs()[0].id

    act(() => {
      adapter.patchJob(jobId, {
        status: 'resolving',
        metadata: fixtureMetadata({ language: { kind: 'unrecognized', name: 'Klingon' } }),
      })
    })
    expect(await screen.findByText('Klingon (unrecognized)')).toBeInTheDocument()
    expect(screen.queryByText(/Klingon \([a-z]{2}(-[A-Za-z]+)?\)/)).not.toBeInTheDocument()

    act(() => {
      adapter.patchJob(jobId, {
        metadata: fixtureMetadata({ language: { kind: 'missing' } }),
      })
    })
    expect(await screen.findByText('Not listed')).toBeInTheDocument()
    expect(screen.queryByText('Klingon (unrecognized)')).not.toBeInTheDocument()
  })
})
