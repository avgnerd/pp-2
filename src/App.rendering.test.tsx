import { waitFor } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import type { DownloadJob } from './backend'
import { settle, start } from './test/app'
import { MemoryBackend, metadata } from './test/memoryBackend'
import { scrollToRows } from './test/viewport'

// 행이 다시 그려졌는지는 화면에 드러나지 않으므로, 그릴 때마다 부르는 함수를 센다.
const drawn = vi.hoisted(() => [] as string[])
vi.mock('./job', async (importOriginal) => {
  const original = await importOriginal<typeof import('./job')>()
  return {
    ...original,
    lastCommand(job: DownloadJob) {
      drawn.push(job.id)
      return original.lastCommand(job)
    },
  }
})
afterEach(() => void (drawn.length = 0))

it('갱신이 오면 바뀐 작업의 행만 다시 그린다', async () => {
  const backend = new MemoryBackend()
  for (let count = 0; count < 5; count++) backend.addJob({ status: 'completed', metadata: metadata() })
  const running = backend.addJob({ status: 'downloading', metadata: metadata() })
  await start(backend)
  const redrawn = async (change: () => void) => {
    drawn.length = 0
    await settle(change)
    return [...new Set(drawn)]
  }

  const progress = { completed: 1, total: 3, bytesPerSecond: 1000 }
  expect(await redrawn(() => backend.updateJob(running, { progress }))).toEqual([running])
  // 전체 상태가 와도 마찬가지다.
  expect(await redrawn(() => backend.updateJob(running, { status: 'paused' }))).toEqual([running])
  expect(await redrawn(() => void backend.addJob({ status: 'paused' }))).toEqual(['job-7'])
})

it('표지가 준비돼도 행의 나머지는 다시 그리지 않는다', async () => {
  const backend = new MemoryBackend()
  for (let count = 0; count < 3; count++) backend.addJob({ status: 'completed', metadata: metadata() })
  const release = backend.hold('getCover')
  await start(backend)
  await settle(() => scrollToRows(0, 2))
  drawn.length = 0
  await settle(release)
  expect(document.querySelectorAll('.job-row img')).toHaveLength(3)
  expect(drawn).toEqual([])
})

it('배치를 미룬 행은 사용자가 아무것도 하지 않아도 곧 모두 풀린다', async () => {
  const backend = new MemoryBackend()
  for (let count = 0; count < 60; count++) backend.addJob({ status: 'paused' })
  await start(backend)
  // 미루는 동안에는 화면 읽기 프로그램이 그 행의 내용을 읽을 수 없다.
  await waitFor(() => expect(document.querySelectorAll('.job-row[data-settled]')).toHaveLength(60))
})
