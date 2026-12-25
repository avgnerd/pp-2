import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { describe, expect, it } from 'vitest'
import { App } from './App'
import { MemoryBackend } from './test/memoryBackend'

const urlInput = () => screen.getByRole('textbox', { name: '작품 URL' })
const submitButton = () => screen.getByRole('button', { name: '다운로드' })
const rows = () => screen.getAllByRole('listitem')

/** Runs a backend change and lets the interface settle. */
const settle = (change: () => void) => act(async () => change())

/** Renders `<App />` and waits until its first snapshot is on screen. */
async function start(backend: MemoryBackend) {
  const user = userEvent.setup()
  render(<App backend={backend} />)
  await screen.findByRole('textbox', { name: '작품 URL' })
  await act(async () => {})
  return user
}

describe('startup', () => {
  it('shows loading with a disabled form until the first snapshot arrives', async () => {
    const backend = new MemoryBackend()
    const release = backend.hold('listJobs')
    await start(backend)

    expect(screen.getByText('다운로드 작업을 불러오는 중...')).toBeVisible()
    expect(urlInput()).toBeDisabled()
    expect(submitButton()).toBeDisabled()

    await settle(release)

    expect(screen.queryByText('다운로드 작업을 불러오는 중...')).not.toBeInTheDocument()
    expect(screen.getByRole('heading', { name: '다운로드 작업이 없습니다' })).toBeVisible()
    expect(urlInput()).toBeEnabled()
    expect(urlInput()).toHaveFocus()
  })

  it('keeps a snapshot event that overtakes the older first answer', async () => {
    const backend = new MemoryBackend()
    const release = backend.hold('listJobs')
    await start(backend)

    await settle(() => backend.addJob({ articleId: 42 }))
    await settle(release)

    expect(rows()).toHaveLength(1)
    expect(rows()[0]).toHaveTextContent('작품 #42')
  })

  it('shows jobs that already exist and focuses the URL input', async () => {
    const backend = new MemoryBackend()
    backend.addJob({ articleId: 7 })
    await start(backend)

    expect(rows()[0]).toHaveTextContent('작품 #7')
    expect(urlInput()).toHaveFocus()
  })

  it('offers to reconnect when the backend cannot be reached', async () => {
    const backend = new MemoryBackend()
    backend.addJob({ articleId: 7 })
    backend.failNext('listJobs', 'backend service unreachable')
    const user = await start(backend)

    expect(screen.getByRole('alert')).toHaveTextContent('다운로더에 연결할 수 없습니다')
    expect(screen.getByText('backend service unreachable')).toHaveAttribute('lang', 'en')
    expect(screen.getByRole('button', { name: '다시 연결' })).toHaveFocus()
    expect(urlInput()).toBeDisabled()
    expect(submitButton()).toBeDisabled()

    const release = backend.hold('listJobs')
    await user.click(screen.getByRole('button', { name: '다시 연결' }))
    expect(screen.getByRole('button', { name: '연결 중...' })).toBeDisabled()

    await settle(release)
    expect(screen.queryByRole('alert')).not.toBeInTheDocument()
    expect(rows()[0]).toHaveTextContent('작품 #7')
    expect(urlInput()).toHaveFocus()
  })

  it('returns to the reconnect button when reconnecting fails again', async () => {
    const backend = new MemoryBackend()
    backend.failNext('listJobs', new Error('first failure'))
    backend.failNext('listJobs', new Error('second failure'))
    const user = await start(backend)

    await user.click(screen.getByRole('button', { name: '다시 연결' }))

    expect(await screen.findByText('second failure')).toBeVisible()
    expect(screen.getByRole('button', { name: '다시 연결' })).toHaveFocus()
  })
})

describe('snapshots', () => {
  it('ignores a snapshot that is older than the one on screen', async () => {
    const backend = new MemoryBackend()
    const id = backend.addJob()
    await start(backend)
    const older = backend.snapshot()

    await settle(() => backend.updateJob(id, { status: 'resolving' }))
    await settle(() => backend.deliver(older))

    expect(rows()[0]).toHaveTextContent('확인 중')
    expect(rows()[0]).not.toHaveTextContent('대기 중')
  })
})
