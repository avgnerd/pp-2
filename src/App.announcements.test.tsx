import { act, render, screen, waitFor } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { useEffect, useRef } from 'react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  button,
  keepBusy,
  listen,
  rootInput,
  settingsButton,
  settle,
  start,
  urlInput,
} from './test/app'
import { dragOf, dragOnto, send } from './test/drag'
import { type JobFields, MemoryBackend, metadata } from './test/memoryBackend'
import { useDownloader } from './useDownloader'

beforeEach(() => {
  vi.useFakeTimers({ toFake: ['performance'] })
})
afterEach(() => {
  vi.useRealTimers()
})

const seconds = (count: number) => vi.advanceTimersByTime(count * 1000)

/** Starts with one downloading job and collects everything that is announced. */
async function listenTo(progress: NonNullable<JobFields['progress']>) {
  const backend = new MemoryBackend()
  const id = backend.addJob({
    status: 'downloading',
    metadata: metadata({ title: 'Quiet Harbor' }),
    progress,
  })
  await start(backend)
  const heard = listen()
  const update = (fields: JobFields) =>
    settle(() => backend.updateJob(id, fields))
  const save = (completed: number) =>
    update({ progress: { completed, total: progress.total } })
  return { backend, id, heard, update, save }
}

describe('screen reader announcements', () => {
  it('앞의 알림을 넘기는 렌더에 겹쳐 들어와도 빠짐없이 순서대로 한 번씩 나온다', async () => {
    const backend = new MemoryBackend()
    const heard: string[] = []
    let tell!: (message: string) => void
    function Probe() {
      const downloader = useDownloader(backend)
      const { announcement } = downloader
      tell = downloader.tell
      const overlapped = useRef(false)
      // `하나`를 받은 렌더에서, 훅이 그것을 넘긴 바로 뒤에 실행된다.
      useEffect(() => {
        if (!told || overlapped.current) return
        overlapped.current = true
        tell('둘')
      })
      useEffect(() => {
        if (announcement.id > 0) heard.push(announcement.text)
      }, [announcement])
      return null
    }
    let told = false
    render(<Probe />)
    await settle(() => {})
    await settle(() => {
      told = true
      tell('하나')
    })
    expect(heard).toEqual(['하나', '둘'])
    await settle(() => tell('셋'))
    await act(async () => {
      tell('넷')
      tell('다섯')
    })
    expect(heard).toEqual(['하나', '둘', '셋', '넷 다섯'])
  })

  it('stays silent about jobs that ended before the window opened', async () => {
    const backend = new MemoryBackend()
    const id = backend.addJob({ status: 'completed', progress: { completed: 3, total: 3 } })
    await start(backend)
    const heard = listen()
    expect(screen.getByRole('status')).toHaveTextContent(/^$/)

    await settle(() => backend.updateJob(id, { outputFolder: 'C:\\Out' }))
    expect(heard).toEqual([])
  })

  it('stays silent about an earlier session, and about what starts over from it', async () => {
    const backend = new MemoryBackend()
    backend.addJob({ status: 'completed', progress: { completed: 3, total: 3 } })
    backend.addJob({ status: 'failed', error: { code: 'storage_error', message: 'locked' } })
    const id = backend.addJob()
    await start(backend)
    const heard = listen()
    expect(screen.getByRole('status')).toHaveTextContent(/^$/)

    await settle(() => backend.updateJob(id, { status: 'resolving' }))
    await settle(() => backend.updateJob(id, { status: 'downloading' }))
    await settle(() => backend.updateJob(id, { progress: { completed: 0, total: 40 } }))
    expect(heard).toEqual([])
  })

  it('says so again when a second job is added', async () => {
    const user = await start(new MemoryBackend())
    const heard = listen()

    for (const articleId of [1, 2]) {
      await user.paste(`https://hentaipaw.com/articles/${articleId}`)
      await user.keyboard('{Enter}')
      await waitFor(() => expect(urlInput()).toHaveValue(''))
    }

    await waitFor(() =>
      expect(heard).toEqual([
        '작품 1건을 추가했습니다.',
        '작품 1건을 추가했습니다.',
      ]),
    )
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
    const makeRoom = keepBusy(backend)
    const id = backend.addJob()
    await start(backend)
    const heard = listen()
    await settle(makeRoom)
    await settle(() => backend.updateJob(id, { status: 'downloading' }))
    // Only the job that made room is mentioned.
    expect(heard).toEqual(['다운로드 완료: Placeholder Title, 이미지 3장 저장됨.'])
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
    const { backend, heard, id } = await listenTo({ completed: 0, total: null })
    await settle(() => {
      backend.updateJob(id, { status: 'completed' })
      backend.addJob({
        metadata: metadata({ title: 'Evening Tide' }),
        status: 'completed',
        progress: { completed: 2, total: 2 },
      })
    })
    expect(heard).toEqual([
      '다운로드 완료: Quiet Harbor. 다운로드 완료: Evening Tide, 이미지 2장 저장됨.',
    ])
  })

  describe('after a submission summary', () => {
    const none = '추가할 수 있는 작품이나 목록 URL을 찾지 못했습니다.'
    const added = '작품 1건을 추가했습니다.'
    async function submit(text: string) {
      const user = userEvent.setup()
      await user.click(urlInput())
      await user.paste(text)
      await user.keyboard('{Enter}')
      await settle(() => {})
    }

    it('holds progress back for three seconds', async () => {
      const { heard, save } = await listenTo({ completed: 0, total: 100 })
      await submit('nothing here')

      vi.advanceTimersByTime(2999)
      await save(25)
      expect(heard).toEqual([none])

      vi.advanceTimersByTime(1)
      await save(50)
      expect(heard.slice(1)).toEqual([
        '진행 상황: Quiet Harbor, 이미지 100장 중 50장 완료, 50%.',
      ])
    })

    it('holds progress back after an empty drop too', async () => {
      const { heard, save } = await listenTo({ completed: 0, total: 100 })
      const drag = dragOf({ 'text/plain': ' ' })
      await dragOnto(document.body, drag)
      await send('drop', document.body, drag)
      const notice = '끌어다 놓은 항목에 텍스트나 URL이 없습니다.'
      expect(heard).toEqual([notice])

      vi.advanceTimersByTime(2999)
      await save(25)
      expect(heard).toEqual([notice])

      vi.advanceTimersByTime(1)
      await save(50)
      expect(heard).toHaveLength(2)
    })

    it('holds progress of an unknown total back as well', async () => {
      const { heard, save } = await listenTo({ completed: 0, total: null })
      await submit('nothing here')
      await save(1)
      expect(heard).toEqual([none])

      seconds(3)
      await save(2)
      expect(heard.slice(1)).toEqual(['진행 상황: Quiet Harbor, 이미지 2장 다운로드됨.'])
    })

    it('still reports an ending at once', async () => {
      const { heard, update } = await listenTo({ completed: 0, total: null })
      await submit('nothing here')
      await update({ status: 'completed' })
      expect(heard).toEqual([none, '다운로드 완료: Quiet Harbor.'])
    })

    it('adds an ending from the same snapshot, but not its progress', async () => {
      const { backend, heard, id } = await listenTo({ completed: 0, total: null })
      const running = backend.addJob({ status: 'downloading', progress: { completed: 0, total: 4 } })
      const releaseEvents = backend.holdEvents()
      backend.updateJob(id, { status: 'completed' })
      backend.updateJob(running, { progress: { completed: 2, total: 4 } })

      await submit('https://hentaipaw.com/articles/5')

      expect(heard).toEqual([`${added} 다운로드 완료: Quiet Harbor.`])
      await settle(releaseEvents)
      expect(heard).toHaveLength(1)
    })
  })

  describe('while Settings is open', () => {
    const settingsSaved = '설정이 저장되었습니다.'
    const harborDone = '다운로드 완료: Quiet Harbor, 이미지 4장 저장됨.'
    const done = { status: 'completed', progress: { completed: 4, total: 4 } } as const

    async function openSettings() {
      const user = userEvent.setup()
      await user.click(settingsButton())
      return user
    }

    it('drops progress for good and keeps endings until it closes', async () => {
      const { backend, heard, save, update } = await listenTo({ completed: 0, total: 4 })
      const user = await openSettings()
      await save(2)
      await update(done)
      await settle(() =>
        backend.addJob({ articleId: 9, status: 'failed', error: { code: 'not_found', message: '' } }),
      )
      expect(heard).toEqual([])

      await user.keyboard('{Escape}')
      expect(heard).toEqual([
        `${harborDone} 다운로드 실패: 작품 #9. 작품이나 이미지를 찾을 수 없습니다. 삭제되었거나 잘못된 주소일 수 있습니다.`,
      ])

      await openSettings()
      await user.keyboard('{Escape}')
      expect(heard).toHaveLength(1)
    })

    it('says nothing on closing when nothing ended', async () => {
      const { heard, save } = await listenTo({ completed: 0, total: 100 })
      const user = await openSettings()
      await save(30)
      await user.keyboard('{Escape}')
      await save(31)
      expect(heard).toEqual([])

      await save(50)
      expect(heard).toEqual(['진행 상황: Quiet Harbor, 이미지 100장 중 50장 완료, 50%.'])
    })

    it('reports the save first, and holds progress back for three seconds', async () => {
      const { backend, heard, update } = await listenTo({ completed: 0, total: 4 })
      const other = backend.addJob({
        articleId: 9,
        status: 'downloading',
        progress: { completed: 0, total: 100 },
      })
      const user = await openSettings()
      await update(done)
      await user.type(rootInput(), '2')
      await user.click(button('저장'))
      await settle(() => {})
      expect(heard).toEqual([`${settingsSaved} ${harborDone}`])

      vi.advanceTimersByTime(2999)
      const save = (completed: number) =>
        settle(() => backend.updateJob(other, { progress: { completed, total: 100 } }))
      await save(25)
      expect(heard).toHaveLength(1)

      vi.advanceTimersByTime(1)
      await save(50)
      expect(heard.slice(1)).toEqual([
        '진행 상황: Placeholder Title, 이미지 100장 중 50장 완료, 50%.',
      ])
    })

    it('still answers a submission that was on its way', async () => {
      const { backend, heard, update } = await listenTo({ completed: 0, total: 4 })
      const user = userEvent.setup()
      const release = backend.hold('submitText')
      await user.click(urlInput())
      await user.paste('nothing here')
      await user.keyboard('{Enter}')
      await openSettings()
      await update(done)
      await settle(release)
      expect(heard).toEqual(['추가할 수 있는 작품이나 목록 URL을 찾지 못했습니다.'])
      expect(rootInput()).toHaveFocus()

      await user.keyboard('{Escape}')
      expect(heard.slice(1)).toEqual([harborDone])
    })
  })
})
