import { screen, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { button, click, rows, settle, start } from './test/app'
import { type JobFields, MemoryBackend, metadata } from './test/memoryBackend'

const harbor = metadata({ title: 'Quiet Harbor' })
const progress = (completed: number, bytesPerSecond: number | null = null) => ({
  completed,
  total: 100,
  bytesPerSecond,
})

/** 받는 중인 작업 하나와, 그 작업의 갱신을 직접 만들어 보낼 도구. */
async function startWith(fields: JobFields = {}) {
  const backend = new MemoryBackend()
  const id = backend.addJob({
    status: 'downloading',
    metadata: harbor,
    progress: progress(10),
    ...fields,
  })
  const user = await start(backend)
  const { revision } = backend.snapshot()
  return {
    backend,
    id,
    user,
    revision,
    row: rows()[0]!,
    /** `revision`에 더한 번호로 진행률 갱신을 보낸다. */
    send: (base: number, next: number, completed: number, jobId = id) =>
      settle(() =>
        backend.deliverProgress({
          baseRevision: revision + base,
          revision: revision + next,
          jobs: [{ id: jobId, progress: progress(completed) }],
        }),
      ),
  }
}

describe('진행률 갱신', () => {
  it('이어지는 갱신은 전체 상태를 다시 묻지 않고 반영한다', async () => {
    const { backend, row, send } = await startWith()
    const asked = backend.listRequests
    await send(0, 1, 20)
    // 엔진은 번호를 건너뛸 수 있다.
    await send(1, 5, 30)
    expect(row).toHaveTextContent('이미지 30 / 100 · 30%')
    expect(backend.listRequests).toBe(asked)
  })

  it('늦게 온 갱신으로 되돌아가지 않는다', async () => {
    const { row, send } = await startWith()
    await send(0, 2, 30)
    await send(0, 1, 20)
    await send(1, 2, 25)
    expect(row).toHaveTextContent('이미지 30 / 100 · 30%')
  })

  it('명령의 응답이 앞질렀어도, 그보다 새로운 갱신은 반영한다', async () => {
    const { backend, id, user, row, send } = await startWith()
    backend.holdEvents()
    await click(user, button('일시정지: Quiet Harbor'))
    const asked = backend.listRequests
    await send(0, 2, 30)
    expect(row).toHaveTextContent('이미지 30 / 100 · 30%')
    expect(row).toHaveTextContent('일시정지')
    expect(backend.listRequests).toBe(asked)
    expect(backend.snapshot().jobs.find((job) => job.id === id)!.status).toBe('paused')
  })

  it('끝난 작업을 되돌리거나 없어진 작업을 되살리지 않는다', async () => {
    const { backend, id, row, send } = await startWith()
    const gone = backend.addJob({ status: 'cancelled' })
    await settle(() => backend.updateJob(id, { status: 'completed' }))
    await settle(() => void backend.controlJob('remove_job', gone))
    await send(0, 1, 20)
    await send(3, 9, 20, gone)
    expect(rows()).toHaveLength(1)
    expect(row).toHaveTextContent('저장 위치:')
    expect(within(row).queryByRole('progressbar')).toBeNull()
  })
})

describe('놓친 갱신', () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  })
  afterEach(() => {
    vi.useRealTimers()
  })

  /** 갱신을 하나 놓친 채, 그다음 갱신을 받는다. */
  async function missOne() {
    const started = await startWith()
    const { backend, id } = started
    const drop = backend.holdEvents()
    backend.updateJob(id, { status: 'paused', progress: progress(40) })
    const latest = backend.snapshot().revision
    const asked = backend.listRequests
    const miss = (ahead = 0) =>
      settle(() =>
        backend.deliverProgress({ baseRevision: latest + ahead, revision: latest + ahead + 1, jobs: [] }),
      )
    return { ...started, drop, miss, requests: () => backend.listRequests - asked }
  }

  it('전체 상태를 다시 받아 맞춘다', async () => {
    const { backend, id, row, miss, requests } = await missOne()
    backend.updateJob(id, { progress: progress(50) })
    await miss()
    expect(requests()).toBe(1)
    expect(row).toHaveTextContent('이미지 50 / 100 · 50%')
    expect(within(row).getByText('일시정지', { selector: '.pill' })).toBeVisible()
  })

  it('다시 받는 동안 또 놓쳐도 요청을 쌓지 않고, 늦은 답이면 한 번 더 묻는다', async () => {
    const { backend, id, row, miss, requests } = await missOne()
    const release = backend.hold('listJobs')
    backend.updateJob(id, { progress: progress(50) })
    await miss()
    // 답은 이미 정해졌고, 그 뒤에 바뀐 것은 들어 있지 않다.
    backend.updateJob(id, { progress: progress(60) })
    await miss(1)
    await miss(1)
    expect(requests()).toBe(1)
    await settle(release)
    expect(requests()).toBe(2)
    expect(row).toHaveTextContent('이미지 60 / 100 · 60%')
  })

  it('실패하면 갱신이 더 오지 않아도 다시 물어 맞춘다', async () => {
    const { backend, id, row, miss, requests } = await missOne()
    backend.updateJob(id, { progress: progress(50) })
    backend.failNext('listJobs', 'IPC gone')
    await miss()
    expect(requests()).toBe(1)
    expect(row).toHaveTextContent('이미지 10 / 100')
    await settle(() => void vi.advanceTimersByTime(1_000))
    expect(requests()).toBe(2)
    expect(row).toHaveTextContent('이미지 50 / 100 · 50%')
  })

  it('연결하는 동안 놓친 것도 맞춘다', async () => {
    const backend = new MemoryBackend()
    const id = backend.addJob({ status: 'downloading', metadata: harbor, progress: progress(10) })
    const release = backend.hold('listJobs')
    await start(backend)
    // 첫 답이 오는 중에 바뀌었다. 이 갱신이 마지막이다.
    await settle(() => backend.updateJob(id, { progress: progress(20) }))
    await settle(release)
    expect(rows()[0]).toHaveTextContent('이미지 20 / 100 · 20%')
  })
})

describe('속도', () => {
  const KB = 1024
  const MB = KB * KB
  it.each([
    [0.2, '1 B/s'],
    [512, '512 B/s'],
    [1023.6, '1 KB/s'],
    [842 * KB, '842 KB/s'],
    [1023.6 * KB, '1.0 MB/s'],
    [4.2 * MB, '4.2 MB/s'],
    [99.94 * MB, '99.9 MB/s'],
    [99.96 * MB, '100 MB/s'],
    [125.4 * MB, '125 MB/s'],
    [1023.6 * MB, '1.0 GB/s'],
    [1.2 * KB * MB, '1.2 GB/s'],
  ])('%d는 %s로 보여 준다', async (bytesPerSecond, shown) => {
    const { row } = await startWith({ progress: progress(10, bytesPerSecond) })
    expect(within(row).getByText(shown)).toHaveAttribute('aria-hidden', 'true')
    expect(within(row).getByRole('progressbar')).toHaveAttribute(
      'aria-valuetext',
      '이미지 100장 중 10장 완료, 10%',
    )
  })

  const speed = () => screen.queryByText(/ [KMG]?B\/s$/)

  it.each([null, 0])('%s이면 자리를 비워 둔다', async (bytesPerSecond) => {
    await startWith({ progress: progress(10, bytesPerSecond) })
    expect(speed()).toBeNull()
  })

  it.each(['queued', 'resolving', 'paused', 'completed', 'failed', 'cancelled'] as const)(
    '%s 상태가 되면 이전 값이 남아 있어도 보이지 않는다',
    async (status) => {
      const { backend, id, revision } = await startWith({ progress: progress(10, 5 * MB) })
      expect(speed()).toHaveTextContent('5.0 MB/s')
      const { jobs, ...others } = backend.snapshot()
      await settle(() =>
        backend.deliver({
          ...others,
          revision: revision + 1,
          jobs: jobs.map((job) => (job.id === id ? { ...job, status } : job)),
        }),
      )
      expect(speed()).toBeNull()
    },
  )

  it('대기열이 보류되면 숨기고, 풀리면 다시 보여 준다', async () => {
    const { backend } = await startWith({ progress: progress(10, 5 * MB) })
    await settle(() => backend.setQueueHold({ kind: 'networkBlocked' }))
    expect(speed()).toBeNull()
    await settle(() => backend.setQueueHold(null))
    expect(speed()).toBeVisible()
  })
})
