import { screen, waitFor } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { DownloadJob } from './backend'
import { settle, start } from './test/app'
import { MemoryBackend, metadata } from './test/memoryBackend'

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['performance'] })
})
afterEach(() => {
  vi.useRealTimers()
})

const spoken = () => screen.getByRole('status').textContent
const seconds = (count: number) => vi.advanceTimersByTime(count * 1000)

/** Starts with one downloading job and collects everything that is announced. */
async function listenTo(progress: DownloadJob['progress']) {
  const backend = new MemoryBackend()
  const id = backend.addJob({
    status: 'downloading',
    metadata: metadata({ title: 'Quiet Harbor' }),
    progress,
  })
  await start(backend)
  const heard: string[] = []
  const update = async (fields: Partial<DownloadJob>) => {
    const before = screen.getByRole('status').firstChild
    await settle(() => backend.updateJob(id, fields))
    await settle(() => {})
    if (screen.getByRole('status').firstChild !== before) heard.push(spoken() ?? '')
  }
  const save = (completed: number) =>
    update({ progress: { completed, total: progress.total } })
  return { backend, id, heard, update, save }
}

describe('screen reader announcements', () => {
  it('stays silent about jobs that ended before the window opened', async () => {
    const backend = new MemoryBackend()
    backend.addJob({ status: 'completed', progress: { completed: 3, total: 3 } })
    await start(backend)
    expect(spoken()).toBe('')
  })

  it('reports quarters, at most every ten seconds, and not each Slide', async () => {
    const { heard, save } = await listenTo({ completed: 0, total: 100 })

    for (let completed = 1; completed <= 30; completed++) await save(completed)
    expect(heard).toEqual(['진행 상황: Quiet Harbor, 이미지 100장 중 25장 완료, 25%.'])

    seconds(9)
    await save(50)
    expect(heard).toHaveLength(1)

    seconds(1)
    await save(74)
    expect(heard).toHaveLength(1)
    await save(75)
    expect(heard.slice(1)).toEqual([
      '진행 상황: Quiet Harbor, 이미지 100장 중 75장 완료, 75%.',
    ])
  })

  it('reports an unknown total at most every fifteen seconds', async () => {
    const { heard, save } = await listenTo({ completed: 0, total: null })

    await save(1)
    seconds(14)
    await save(5)
    expect(heard).toEqual(['진행 상황: Quiet Harbor, 이미지 1장 다운로드됨.'])

    seconds(1)
    await save(6)
    seconds(15)
    await save(6)
    expect(heard.slice(1)).toEqual(['진행 상황: Quiet Harbor, 이미지 6장 다운로드됨.'])
  })

  it('stays silent between queued, resolving and the first Slide', async () => {
    const backend = new MemoryBackend()
    const id = backend.addJob()
    await start(backend)
    await settle(() => backend.updateJob(id, { status: 'resolving' }))
    await settle(() => backend.updateJob(id, { status: 'downloading' }))
    expect(spoken()).toBe('')
  })

  it('reports completion at once', async () => {
    const { heard, save, update } = await listenTo({ completed: 0, total: 4 })
    await save(3)
    await update({ status: 'completed', progress: { completed: 4, total: 4 } })
    expect(heard.at(-1)).toBe('다운로드 완료: Quiet Harbor, 이미지 4장 저장됨.')
  })

  it('reports a failure in Korean, without the English detail', async () => {
    const { heard, update } = await listenTo({ completed: 0, total: 4 })
    await update({
      status: 'failed',
      error: { code: 'access_denied', message: 'the site denied access (HTTP 403)' },
    })
    expect(heard).toEqual([
      '다운로드 실패: Quiet Harbor. 사이트에서 접근을 거부했습니다.',
    ])
  })

  it('loses nothing when several jobs end together, or one starts and ends unseen', async () => {
    const { backend, id } = await listenTo({ completed: 0, total: null })
    await settle(() => {
      backend.updateJob(id, { status: 'completed' })
      backend.addJob({
        articleId: 9,
        status: 'completed',
        progress: { completed: 2, total: 2 },
      })
    })
    await waitFor(() =>
      expect(spoken()).toBe(
        '다운로드 완료: Quiet Harbor. 다운로드 완료: 작품 #9, 이미지 2장 저장됨.',
      ),
    )
  })
})
