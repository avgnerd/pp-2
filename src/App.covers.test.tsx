import { fireEvent, screen } from '@testing-library/react'
import { expect, it } from 'vitest'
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
