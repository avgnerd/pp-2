import { screen, waitFor, within } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { EngineError } from './backend'
import {
  badge,
  button,
  listen,
  popover,
  rootInput,
  rows,
  settingsButton,
  settle,
  start,
  urlInput,
} from './test/app'
import { type JobFields, MemoryBackend, metadata } from './test/memoryBackend'

const harbor = metadata({ title: 'Quiet Harbor' })
const some = { completed: 12, total: 45 }
const changed: EngineError = { code: 'article_changed', message: 'slide sequence changed' }
const locked: EngineError = { code: 'storage_error', message: 'database is locked' }
const lockedText =
  '작업 상태를 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.'
const prompt = '취소하면 지금까지 받은 이미지를 지웁니다. 되돌릴 수 없습니다.'

/** 제목이 Quiet Harbor인 작업 하나로 시작한다. */
async function startWith(fields: JobFields, backend = new MemoryBackend()) {
  const id = backend.addJob({ metadata: harbor, ...fields })
  const user = await start(backend)
  return {
    backend,
    id,
    user,
    row: rows()[0]!,
    status: () => backend.snapshot().jobs.find((job) => job.id === id)!.status,
    update: (change: JobFields) => settle(() => backend.updateJob(id, change)),
  }
}

/** 명령의 응답은 조금 뒤에 그려지므로, 읽힌 글을 기다린 뒤 나머지를 본다. */
const toHear = (heard: string[], ...said: string[]) =>
  waitFor(() => expect(heard).toEqual(said))
const toFocus = (find: () => HTMLElement) => waitFor(() => expect(find()).toHaveFocus())

const action = (label: string) => button(`${label}: Quiet Harbor`)
const labels = (row: HTMLElement) =>
  within(row)
    .queryAllByRole('button')
    .map((element) => element.textContent)

describe('작업 행의 동작', () => {
  it.each([
    [{ status: 'queued' }, ['일시정지', 'URL 복사', '취소']],
    [{ status: 'resolving' }, ['일시정지', 'URL 복사', '취소']],
    [{ status: 'downloading' }, ['일시정지', 'URL 복사', '취소']],
    [{ status: 'paused' }, ['재개', 'URL 복사', '취소']],
    [{ status: 'failed' }, ['재시도', 'URL 복사', '목록에서 제거']],
    [{ status: 'failed', error: changed }, ['처음부터 다시 받기', 'URL 복사', '목록에서 제거']],
    [{ status: 'completed' }, ['폴더 열기', 'URL 복사', '파일 삭제', '목록에서 제거']],
    [
      { status: 'completed', outputArchive: 'C:\\Out.cbz' },
      ['폴더 열기', 'URL 복사', '파일 삭제', '목록에서 제거'],
    ],
    [
      { status: 'completed', outputFolder: null, outputArchive: 'C:\\Out.cbz' },
      ['파일 열기', 'URL 복사', '파일 삭제', '목록에서 제거'],
    ],
    [{ status: 'completed', outputFolder: null }, ['URL 복사', '목록에서 제거']],
    [{ status: 'cancelled' }, ['URL 복사', '목록에서 제거']],
  ] satisfies [JobFields, string[]][])('%o이면 %j만 보여 준다', async (fields, shown) => {
    const { row } = await startWith(fields)
    expect(labels(row)).toEqual(shown)
    for (const label of shown) expect(action(label)).toBeVisible()
  })

  it.each([
    ['일시정지', { status: 'downloading' }, 'paused', '재개', '일시정지됨: Quiet Harbor.'],
    ['재개', { status: 'paused' }, 'resolving', '일시정지', '재개됨: Quiet Harbor.'],
    ['재시도', { status: 'failed' }, 'resolving', '일시정지', '재시도 시작: Quiet Harbor.'],
    [
      '처음부터 다시 받기',
      { status: 'failed', error: changed },
      'resolving',
      '일시정지',
      '처음부터 다시 시작: Quiet Harbor.',
    ],
  ] satisfies [string, JobFields, string, string, string][])(
    '키보드로 %s를 누르면 결과를 한 번 읽고 바뀐 버튼에 초점을 둔다',
    async (label, fields, after, next, said) => {
      const { user, row, status } = await startWith(fields)
      const heard = listen()
      action(label).focus()
      await user.keyboard('{Enter}')

      await toHear(heard, said)
      expect(status()).toBe(after)
      expect(row).toContainElement(document.activeElement as HTMLElement)
      expect(document.activeElement).toHaveTextContent(next)
    },
  )

  it('받은 이미지가 없으면 확인 없이 취소하고 초점을 행에 둔다', async () => {
    const backend = new MemoryBackend()
    backend.addJob({ status: 'paused', articleId: 5 })
    const { user, row, status } = await startWith({ status: 'downloading' }, backend)
    const heard = listen()
    expect(action('취소')).not.toHaveAttribute('aria-expanded')
    await user.click(action('취소'))

    await toHear(heard, '취소됨: Quiet Harbor.')
    expect(status()).toBe('cancelled')
    expect(row).toHaveFocus()
    await user.tab()
    expect(action('URL 복사')).toHaveFocus()
    await user.tab()
    expect(action('목록에서 제거')).toHaveFocus()
    await user.tab()
    expect(button('재개: 작품 #5')).toHaveFocus()
  })
})

describe('취소 확인', () => {
  const open = async (fields: JobFields = {}, backend?: MemoryBackend) => {
    const started = await startWith(
      { status: 'downloading', progress: some, ...fields },
      backend,
    )
    await started.user.click(action('취소'))
    return started
  }

  it('받은 이미지가 있으면 먼저 묻고, 확인하면 취소한다', async () => {
    const { user, row, status } = await open()
    expect(status()).toBe('downloading')
    expect(within(row).getByRole('alert')).toHaveTextContent(prompt)
    expect(action('취소')).toHaveAttribute('aria-expanded', 'true')
    expect(action('작업 유지')).toHaveFocus()

    await user.tab()
    await user.keyboard('{Enter}')
    await toFocus(() => row)
    expect(status()).toBe('cancelled')
    expect(row).not.toHaveTextContent(prompt)
  })

  it.each([
    ['작업 유지', async () => action('작업 유지').click()],
    ['Escape', undefined],
    ['취소를 다시 누름', async () => action('취소').click()],
  ])('%s: 닫고 취소 버튼에 초점을 둔다', async (_, press) => {
    const { user, status } = await open()
    if (press) await settle(press)
    else await user.keyboard('{Escape}')
    expect(screen.queryByText(prompt)).toBeNull()
    expect(action('취소')).toHaveFocus()
    expect(action('취소')).toHaveAttribute('aria-expanded', 'false')
    expect(status()).toBe('downloading')
  })

  it('밖에 있던 초점은 Escape로 닫아도 그대로 둔다', async () => {
    const { user } = await open()
    settingsButton().focus()
    await user.keyboard('{Escape}')
    expect(screen.queryByText(prompt)).toBeNull()
    expect(settingsButton()).toHaveFocus()
  })

  it('보안 인증 팝오버가 열려 있으면 Escape는 팝오버만 닫는다', async () => {
    const { user } = await open()
    await user.click(badge())
    await user.keyboard('{Escape}')
    expect(popover()).toBeNull()
    expect(screen.getByText(prompt)).toBeVisible()

    await user.keyboard('{Escape}')
    expect(screen.queryByText(prompt)).toBeNull()
  })

  it('Ctrl+L은 닫고 입력란으로 간다', async () => {
    const { user } = await open()
    await user.keyboard('{Control>}l{/Control}')
    expect(screen.queryByText(prompt)).toBeNull()
    expect(urlInput()).toHaveFocus()
  })

  it('한 번에 한 행만 열고, 설정을 열면 닫는다', async () => {
    const backend = new MemoryBackend()
    backend.addJob({ status: 'paused', articleId: 5, progress: some })
    const { user } = await open({}, backend)
    await user.click(button('취소: 작품 #5'))
    expect(screen.getAllByText(prompt)).toHaveLength(1)
    expect(button('작업 유지: 작품 #5')).toHaveFocus()

    await user.click(settingsButton())
    await user.keyboard('{Escape}')
    expect(screen.queryByText(prompt)).toBeNull()
  })

  it.each([
    [{ status: 'completed' }, null],
    [{ status: 'failed' }, '재시도'],
    [{ status: 'failed', error: changed }, '처음부터 다시 받기'],
  ] satisfies [JobFields, string | null][])(
    '묻는 동안 작업이 %o로 끝나면 닫고, 다시 시작해도 열지 않는다',
    async (ending, next) => {
      const { user, row, update } = await open()
      await update({ progress: { completed: 20, total: 45 } })
      expect(action('작업 유지')).toHaveFocus()

      await update(ending)
      expect(screen.queryByText(prompt)).toBeNull()
      expect(next ? action(next) : row).toHaveFocus()
      if (next !== '재시도') return
      await user.keyboard('{Enter}')
      await toFocus(() => action('일시정지'))
      expect(screen.queryByText(prompt)).toBeNull()
    },
  )

  it('일시정지하면 닫는다', async () => {
    const { user } = await open()
    await user.click(action('일시정지'))
    await toFocus(() => action('재개'))
    expect(screen.queryByText(prompt)).toBeNull()
  })
})

describe('명령의 응답', () => {
  it('기다리는 동안 그 행만 멈추고, 이벤트가 먼저 와도 결과는 한 번만 읽는다', async () => {
    const backend = new MemoryBackend()
    backend.addJob({ status: 'paused', articleId: 5 })
    const { user, status } = await startWith({ status: 'downloading' }, backend)
    const heard = listen()
    const release = backend.hold('controlJob')
    await user.click(action('일시정지'))

    // 이벤트로 이미 일시정지됐지만 응답은 아직 오지 않았다.
    expect(status()).toBe('paused')
    const pending = action('일시정지 중...')
    expect(pending).toHaveFocus()
    expect(pending).toHaveAttribute('aria-disabled', 'true')
    expect(pending).toHaveAttribute('aria-busy', 'true')
    expect(action('취소')).toBeDisabled()
    expect(button('재개: 작품 #5')).toBeEnabled()
    await user.keyboard('{Enter}')
    expect(status()).toBe('paused')
    expect(heard).toEqual([])

    await settle(release)
    await toHear(heard, '일시정지됨: Quiet Harbor.')
    expect(action('재개')).toHaveFocus()
  })

  it('취소를 확인하고 기다리는 동안 닫지 않고, 거부되면 닫고 이유를 보여 준다', async () => {
    const { backend, user, row, status } = await startWith({
      status: 'downloading',
      progress: some,
    })
    await user.click(action('취소'))
    backend.failNext('controlJob', locked)
    const release = backend.hold('controlJob')
    await user.click(action('이미지 지우고 취소'))
    expect(action('취소 중...')).toHaveAttribute('aria-busy', 'true')
    for (const label of ['작업 유지', '일시정지', '취소']) expect(action(label)).toBeDisabled()
    await user.keyboard('{Escape}')
    expect(screen.getByText(prompt)).toBeVisible()

    await settle(release)
    await toFocus(() => action('취소'))
    expect(screen.queryByText(prompt)).toBeNull()
    expect(within(row).getByRole('alert')).toHaveTextContent(lockedText)
    expect(status()).toBe('downloading')
  })

  it('취소가 완료와 겹치면 완료만 읽는다', async () => {
    const { backend, user, row, update } = await startWith({ status: 'downloading' })
    const heard = listen()
    const releaseEvents = backend.holdEvents()
    await update({ status: 'completed' })
    await user.click(action('취소'))
    await settle(releaseEvents)
    await toHear(heard, '다운로드 완료: Quiet Harbor, 이미지 3장 저장됨.')
    expect(row).toHaveTextContent('저장 위치:')
    expect(row).toHaveFocus()
  })

  it('재시도가 응답보다 먼저 실패로 끝나면 실패만 읽는다', async () => {
    const { backend, user, update } = await startWith({ status: 'failed' })
    const heard = listen()
    const release = backend.hold('controlJob')
    await user.click(action('재시도'))
    await update({ status: 'failed', error: { code: 'access_denied', message: '' } })
    await settle(release)
    await toFocus(() => action('재시도'))
    await toHear(heard, '다운로드 실패: Quiet Harbor. 사이트에서 접근을 거부했습니다.')
    // 뒤늦게 온 응답이 같은 실패를 한 번 더 알리지 않는다.
    await settle(() => {})
    expect(heard).toHaveLength(1)
  })

  it.each([
    ['재시도', '설정이 닫힌 채', { code: 'access_denied', message: '' }, '사이트에서 접근을 거부했습니다.'],
    ['재시도', '설정이 열린 채', { code: 'access_denied', message: '' }, '사이트에서 접근을 거부했습니다.'],
    [
      '처음부터 다시 받기',
      '설정이 닫힌 채',
      changed,
      "사이트에서 이 작품의 이미지가 바뀌어 이어받을 수 없습니다. '처음부터 다시 받기'를 누르면 받아 둔 이미지를 지우고 새로 받습니다.",
    ],
  ])(
    '%s 뒤 %s 중간 상태를 건너뛰고 같은 오류로 또 실패해도 한 번 읽는다',
    async (label, settings, error, message) => {
      const inSettings = settings === '설정이 열린 채'
      const { backend, id, user } = await startWith({ status: 'failed', error })
      const heard = listen()
      const releaseEvents = backend.holdEvents()
      const release = backend.hold('controlJob')
      await user.click(action(label))
      if (inSettings) await user.click(settingsButton())
      backend.updateJob(id, { status: 'failed', error, metadata: harbor })
      await settle(() => backend.deliver(backend.snapshot()))
      await settle(release)
      await settle(releaseEvents)
      if (inSettings) {
        expect(heard).toEqual([])
        await user.keyboard('{Escape}')
      }
      await toHear(heard, `다운로드 실패: Quiet Harbor. ${message}`)
    },
  )

  it.each([
    [locked, lockedText, 'storage_error · database is locked'],
    [{ code: 'new_code', message: 'raw' }, '알 수 없는 오류로 요청을 처리하지 못했습니다.', 'new_code · raw'],
    ['IPC gone', '다운로더 서비스가 응답하지 않습니다.', 'IPC gone'],
  ])('거부된 이유를 그 행에 보여 준다: %o', async (reason, message, detail) => {
    const { backend, user, row, status, update } = await startWith({ status: 'downloading' })
    backend.failNext('controlJob', reason)
    await user.click(action('일시정지'))
    expect(await within(row).findByRole('alert')).toHaveTextContent(message)
    expect(status()).toBe('downloading')
    expect(within(row).getByText(detail)).toHaveAttribute('lang', 'en')
    expect(action('일시정지')).toHaveFocus()

    await update({ progress: { completed: 1, total: 45 } })
    expect(within(row).getByRole('alert')).toBeVisible()
    await user.click(action('오류 닫기'))
    expect(within(row).queryByRole('alert')).toBeNull()
    expect(action('일시정지')).toHaveFocus()
  })

  it('같은 오류도 다시 알리고, 상태가 바뀌면 오류를 지운다', async () => {
    const { backend, user, row, update } = await startWith({ status: 'downloading' })
    backend.failNext('controlJob', locked)
    backend.failNext('controlJob', locked)
    await user.click(action('일시정지'))
    const first = await within(row).findByRole('alert')
    await user.click(action('일시정지'))
    await waitFor(() => expect(within(row).getByRole('alert')).not.toBe(first))

    await update({ status: 'failed' })
    expect(within(row).queryByRole('alert')).toBeNull()
  })
})

describe('동작의 알림', () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['performance'] })
  })
  afterEach(() => {
    vi.useRealTimers()
  })

  it('재개한 뒤 3초 동안 진행률을 미루고, 그 뒤에는 간격을 새로 센다', async () => {
    const { user, update } = await startWith({
      status: 'downloading',
      progress: { completed: 0, total: 100 },
    })
    const heard = listen()
    await update({ progress: { completed: 25, total: 100 } })
    expect(heard).toHaveLength(1)
    await user.click(action('일시정지'))
    await toFocus(() => action('재개'))
    await user.click(action('재개'))
    await waitFor(() =>
      expect(heard.slice(1)).toEqual(['일시정지됨: Quiet Harbor.', '재개됨: Quiet Harbor.']),
    )
    await update({ status: 'downloading', progress: { completed: 30, total: 100 } })

    vi.advanceTimersByTime(2999)
    await update({ progress: { completed: 50, total: 100 } })
    expect(heard).toHaveLength(3)
    vi.advanceTimersByTime(1)
    await update({ progress: { completed: 75, total: 100 } })
    expect(heard.slice(3)).toEqual(['진행 상황: Quiet Harbor, 이미지 100장 중 75장 완료, 75%.'])
  })

  it('이미 일시정지하거나 취소한 작업은 시작할 때 읽지 않는다', async () => {
    const backend = new MemoryBackend()
    backend.addJob({ status: 'cancelled' })
    const { id } = await startWith({ status: 'paused' }, backend)
    const heard = listen()
    await settle(() => backend.updateJob(id, { progress: some }))
    expect(screen.getByRole('status')).toHaveTextContent(/^$/)
    expect(heard).toEqual([])
  })

  it.each([
    ['성공', undefined, '일시정지됨: Quiet Harbor.'],
    ['거부', locked, `작업 제어 실패: Quiet Harbor. ${lockedText}`],
  ])('설정이 열린 동안 온 %s은 닫은 뒤에 읽는다', async (_, reason, said) => {
    const backend = new MemoryBackend()
    const other = backend.addJob({
      status: 'downloading',
      progress: { completed: 0, total: 100 },
    })
    const { user, row } = await startWith({ status: 'downloading' }, backend)
    const heard = listen()
    if (reason) backend.failNext('controlJob', reason)
    const release = backend.hold('controlJob')
    await user.click(action('일시정지'))
    await user.click(settingsButton())
    await settle(release)
    expect(heard).toEqual([])
    expect(rootInput()).toHaveFocus()

    vi.advanceTimersByTime(5000)
    await user.keyboard('{Escape}')
    await toHear(heard, said)
    expect(within(row).queryByRole('alert')).toBeNull()
    if (reason) expect(row).toHaveTextContent(lockedText)

    await settle(() => backend.updateJob(other, { progress: { completed: 25, total: 100 } }))
    expect(heard).toHaveLength(1)
  })
})
