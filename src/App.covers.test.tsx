import { fireEvent, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { rows, settle, start } from './test/app'
import { exampleCover, MemoryBackend, metadata } from './test/memoryBackend'
import { scrollToRows } from './test/viewport'

/** 작품 정보가 있는 작업들. 위에서부터 작품 번호가 0, 1, 2…이다. */
function listOf(count: number) {
  const backend = new MemoryBackend()
  const ids = Array.from({ length: count }, (_, index) =>
    backend.addJob({ status: 'completed', articleId: count - 1 - index, metadata: metadata() }),
  ).reverse()
  return { backend, ids }
}

const coverIn = (row: Element) => row.querySelector('img')?.getAttribute('src') ?? null
/** 위에서부터 행마다 표지가 보이는지. 표지가 없으면 대체 그림이 있어야 한다. */
const covered = () =>
  rows().map((row) => {
    const cover = coverIn(row)
    expect(row.querySelectorAll('.job-cover > svg')).toHaveLength(cover ? 0 : 1)
    return cover !== null
  })

const failure = { code: 'network_error', message: 'the connection was closed' }

it('보이는 행부터 곧 보일 행까지만 요청하고, 준비되면 대체 그림 대신 보여 준다', async () => {
  const { backend } = listOf(8)
  const release = backend.hold('getCover')
  await start(backend)
  expect(backend.coverRequests).toEqual([])
  await settle(() => scrollToRows(2, 4))
  expect(covered()).not.toContain(true)

  await settle(release)
  expect(backend.coverRequests).toEqual([2, 3, 4, 1, 5])
  expect(covered()).toEqual([false, true, true, true, true, true, false, false])
  expect(coverIn(rows()[3]!)).toBe(exampleCover(3))
})

it('작품 정보가 없는 행은 요청하지 않고, 보이는 동안 생기면 그때 요청한다', async () => {
  const backend = new MemoryBackend()
  const id = backend.addJob({ status: 'resolving', articleId: 7 })
  await start(backend)
  await settle(() => scrollToRows(0, 0))
  expect(covered()).toEqual([false])
  expect(backend.coverRequests).toEqual([])

  await settle(() => backend.updateJob(id, { status: 'downloading' }))
  expect(backend.coverRequests).toEqual([7])
  expect(covered()).toEqual([true])
})

it('받지 못하면 대체 그림을 두고, 벗어났다가 다시 나타날 때만 다시 요청한다', async () => {
  const { backend, ids } = listOf(5)
  backend.failNext('getCover', failure)
  await start(backend)
  await settle(() => scrollToRows(0, 0))
  expect(backend.coverRequests).toEqual([0, 1])
  expect(covered().slice(0, 2)).toEqual([false, true])

  // 그 자리에 있는 동안에는 작업이 바뀌거나 다른 표지를 받아도 되풀이하지 않는다.
  await settle(() => backend.updateJob(ids[0]!, { progress: { completed: 1, total: 3 } }))
  await settle(() => backend.updateJob(ids[0]!, { status: 'cancelled' }))
  await settle(() => scrollToRows(0, 1))
  expect(backend.coverRequests).toEqual([0, 1, 2])

  await settle(() => scrollToRows(3, 3))
  await settle(() => scrollToRows(0, 1))
  expect(backend.coverRequests.filter((id) => id === 0)).toHaveLength(2)
  expect(covered()[0]).toBe(true)
})

it('빠르게 지나간 행은 요청하지 않고, 멈춘 곳의 보이는 행부터 요청한다', async () => {
  const { backend } = listOf(40)
  const release = backend.hold('getCover')
  await start(backend)
  for (let first = 0; first <= 30; first += 3) await settle(() => scrollToRows(first, first + 2))
  // 이미 보낸 두 건은 취소할 수 없다.
  expect(backend.coverRequests).toEqual([0, 1])
  await settle(release)
  expect(backend.coverRequests).toEqual([0, 1, 30, 31, 32, 29, 33])
})

it('받은 표지는 스크롤하거나 탭과 검색을 바꿔도 다시 요청하지 않고 바로 보여 준다', async () => {
  const { backend } = listOf(6)
  await start(backend)
  await settle(() => scrollToRows(0, 1))
  expect(backend.coverRequests).toEqual([0, 1, 2])
  await settle(() => scrollToRows(4, 5))
  await settle(() => scrollToRows(0, 1))

  fireEvent.click(screen.getByRole('tab', { name: /^실패/ }))
  expect(screen.queryAllByRole('listitem')).toEqual([])
  fireEvent.click(screen.getByRole('tab', { name: /^전체/ }))
  // 관찰자가 알리기 전, 처음 그릴 때부터 보인다.
  expect(covered().slice(0, 3)).toEqual([true, true, true])

  const search = screen.getByRole('searchbox', { name: '작업 검색' })
  fireEvent.change(search, { target: { value: 'zzz' } })
  fireEvent.change(search, { target: { value: '' } })
  expect(covered().slice(0, 3)).toEqual([true, true, true])
  await settle(() => {})
  expect([...backend.coverRequests].sort()).toEqual([0, 1, 2, 3, 4, 5])
})

it('들고 있는 표지가 너무 많으면 오래전에 지나간 것부터 버리고, 다시 나타나면 다시 요청한다', async () => {
  const { backend } = listOf(12)
  const size = 13_000_000
  backend.drawCover = (id) => `data:image/png;base64,${String(id % 10).repeat(size)}`
  await start(backend)
  for (let row = 0; row < 12; row++) await settle(() => scrollToRows(row, row))
  const kept = covered()
  expect(kept[0]).toBe(false)
  expect(kept.slice(10)).toEqual([true, true])
  expect(kept.filter(Boolean).length * size).toBeLessThan(100_000_000)

  await settle(() => scrollToRows(0, 0))
  expect(covered()[0]).toBe(true)
  // 저장된 것을 다시 읽을 뿐, 다시 받지는 않는다.
  expect(backend.storedCoverRequests.filter((id) => id === 0)).toHaveLength(2)
  expect(backend.coverRequests.filter((id) => id === 0)).toHaveLength(1)
})

it('받는 중인 표지가 멈춰 있어도 저장된 표지는 바로 보여 준다', async () => {
  const { backend } = listOf(8)
  for (const id of [2, 5, 6]) backend.storedCovers.add(id)
  backend.hold('getCover')
  await start(backend)
  await settle(() => scrollToRows(0, 2))
  expect(backend.coverRequests).toEqual([0, 1])
  expect(covered()[2]).toBe(true)
  await settle(() => scrollToRows(5, 6))
  expect(covered().slice(5, 7)).toEqual([true, true])
  expect(backend.coverRequests).toEqual([0, 1])
})

it('저장된 표지를 읽는 요청도 빠르게 지나간 행의 것은 쌓지 않는다', async () => {
  const { backend } = listOf(40)
  const release = backend.hold('getStoredCover')
  await start(backend)
  for (let first = 0; first <= 30; first += 3) await settle(() => scrollToRows(first, first + 2))
  expect(backend.storedCoverRequests).toEqual([0, 1, 2, 3])
  await settle(release)
  expect(backend.storedCoverRequests).toEqual([0, 1, 2, 3, 30, 31, 32, 29, 33])
  expect(backend.coverRequests).toEqual([30, 31, 32, 29, 33])
})

it('저장된 표지를 읽지 못하면 새로 받는다', async () => {
  const { backend } = listOf(1)
  backend.failNext('getStoredCover', failure)
  await start(backend)
  await settle(() => scrollToRows(0, 0))
  expect(backend.coverRequests).toEqual([0])
  expect(covered()).toEqual([true])
})

it('그릴 수 없는 그림이면 대체 그림을 두고, 다시 나타날 때 다시 시도한다', async () => {
  const { backend } = listOf(5)
  await start(backend)
  await settle(() => scrollToRows(0, 0))
  await settle(() => void fireEvent.error(rows()[0]!.querySelector('img')!))
  expect(covered()[0]).toBe(false)
  expect(backend.storedCoverRequests).toEqual([0, 1])

  await settle(() => scrollToRows(3, 3))
  await settle(() => scrollToRows(0, 0))
  expect(backend.storedCoverRequests.filter((id) => id === 0)).toHaveLength(2)
  expect(covered()[0]).toBe(true)
})

describe('요청 제한을 기다리는 표지', () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['performance', 'setTimeout', 'clearTimeout'] })
  })
  afterEach(() => {
    vi.useRealTimers()
  })

  const pass = (seconds: number) => settle(() => void vi.advanceTimersByTime(seconds * 1_000))
  /** 요청을 보내지 않고 `retryAfterSeconds`초를 기다리라는 거부. */
  const waiting = (retryAfterSeconds: number) => ({
    code: 'rate_limited',
    message: 'the server is rate limited',
    retryAfterSeconds,
  })

  it('다음 행의 표지를 막지 않고, 시간이 지나면 아직 보이거나 곧 보일 행만 다시 요청한다', async () => {
    const { backend } = listOf(7)
    for (let count = 0; count < 2; count++) backend.failNext('getCover', waiting(30))
    await start(backend)
    await settle(() => scrollToRows(0, 2))
    expect(backend.coverRequests).toEqual([0, 1, 2, 3])
    expect(covered().slice(0, 4)).toEqual([false, false, true, true])

    // 그 전에는 화면을 드나들어도 다시 요청하지 않는다.
    await settle(() => scrollToRows(5, 6))
    await settle(() => scrollToRows(0, 2))
    await settle(() => scrollToRows(2, 3))
    await pass(29.999)
    expect(backend.coverRequests).toEqual([0, 1, 2, 3, 5, 6, 4])

    // 여전히 기다려야 하면 새로 알려 준 시간만큼 또 기다린다.
    backend.failNext('getCover', waiting(10))
    await pass(0.001)
    expect(backend.coverRequests.slice(7)).toEqual([1])
    await pass(9.999)
    expect(backend.coverRequests.slice(7)).toEqual([1])
    await pass(0.001)
    expect(backend.coverRequests.slice(7)).toEqual([1, 1])
    expect(covered().slice(0, 2)).toEqual([false, true])

    await settle(() => scrollToRows(0, 0))
    expect(backend.coverRequests.slice(7)).toEqual([1, 1, 0])
    expect(covered()[0]).toBe(true)
  })

  it('다시 요청할 때도 보이는 행부터 동시에 두 개까지만 요청한다', async () => {
    const { backend } = listOf(6)
    for (let count = 0; count < 5; count++) backend.failNext('getCover', waiting(30))
    await start(backend)
    await settle(() => scrollToRows(0, 3))
    expect(backend.coverRequests).toEqual([0, 1, 2, 3, 4])
    await settle(() => scrollToRows(2, 4))
    expect(backend.coverRequests.slice(5)).toEqual([5])

    const release = backend.hold('getCover')
    await pass(30)
    expect(backend.coverRequests.slice(6)).toEqual([2, 3])
    await settle(release)
    expect(backend.coverRequests.slice(6)).toEqual([2, 3, 4, 1])
  })

  it('요청을 보내서 받은 429는 시간이 지나도 저절로 다시 요청하지 않는다', async () => {
    const { backend } = listOf(5)
    backend.failNext('getCover', { ...waiting(30), status: 429 })
    await start(backend)
    await settle(() => scrollToRows(0, 0))
    await pass(3_600)
    expect(backend.coverRequests).toEqual([0, 1])

    await settle(() => scrollToRows(3, 3))
    await settle(() => scrollToRows(0, 0))
    expect(backend.coverRequests.filter((id) => id === 0)).toHaveLength(2)
  })

  it('타이머가 담지 못할 만큼 긴 시간도 끝까지 기다린다', async () => {
    const { backend } = listOf(1)
    const days = 24 * 3_600
    backend.failNext('getCover', waiting(60 * days))
    await start(backend)
    await settle(() => scrollToRows(0, 0))
    // 넘친 타이머는 바로 실행되어 쉬지 않고 되풀이된다.
    const timers = vi.spyOn(globalThis, 'setTimeout')
    await pass(1)
    expect(timers.mock.calls.length).toBeLessThan(10)
    await pass(60 * days - 2)
    expect(backend.coverRequests).toEqual([0])
    await pass(1)
    expect(backend.coverRequests).toEqual([0, 0])
  })
})
