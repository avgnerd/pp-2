import { act, screen, within } from '@testing-library/react'
import type { UserEvent } from '@testing-library/user-event'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { button, click, listen, rows, settingsButton, settle, start, type } from './test/app'
import { type JobFields, MemoryBackend, metadata } from './test/memoryBackend'

const folder = 'C:\\Out\\7'
const archive = 'C:\\Out\\7.cbz'
const url = 'https://hentaipaw.com/articles/7'

/** 제목이 Quiet Harbor인 완료 작업과, 그 아래의 일시정지한 작업 #5. */
async function startWith(fields: JobFields = {}) {
  const backend = new MemoryBackend()
  backend.addJob({ status: 'paused', articleId: 5 })
  const id = backend.addJob({
    status: 'completed',
    articleId: 7,
    metadata: metadata({ title: 'Quiet Harbor' }),
    outputFolder: folder,
    ...fields,
  })
  const user = await start(backend)
  return { backend, id, user, heard: listen(), row: rows()[0]! }
}
const action = (label: string) => button(`${label}: Quiet Harbor`)
const maybe = (label: string) => screen.queryByRole('button', { name: `${label}: Quiet Harbor` })
const tab = (name: RegExp) => screen.getByRole('tab', { name })

describe('폴더 열기와 파일 열기', () => {
  it.each([
    ['폴더 열기', { outputFolder: folder, outputArchive: archive }, '폴더를 열었습니다: Quiet Harbor.'],
    ['파일 열기', { outputFolder: null, outputArchive: archive }, '파일을 열었습니다: Quiet Harbor.'],
  ])('%s: 작업만 넘겨 열고 결과를 한 번 읽는다', async (label, output, said) => {
    const { backend, id, user, heard } = await startWith(output)
    action(label).focus()
    await type(user, '{Enter}')
    expect(backend.opened).toEqual([id])
    expect(action(label)).toHaveFocus()
    expect(heard).toEqual([said])
  })

  it('기다리는 동안 그 행만 막고, 두 번 열지 않는다', async () => {
    const { backend, id, user } = await startWith()
    const release = backend.hold('openJobOutput')
    await click(user, action('폴더 열기'))
    const waiting = action('여는 중...')
    expect(waiting).toHaveFocus()
    expect(waiting).toHaveAttribute('aria-disabled', 'true')
    expect(waiting).toHaveAttribute('aria-busy', 'true')
    for (const label of ['URL 복사', '파일 삭제', '목록에서 제거']) {
      expect(action(label)).toBeDisabled()
    }
    await type(user, '{Enter}')
    expect(button('재개: 작품 #5')).toBeEnabled()

    // 탭을 다녀와도 아직 기다리는 중이다.
    await click(user, tab(/^진행/))
    expect(rows()).toHaveLength(1)
    await click(user, tab(/^전체/))
    await click(user, action('여는 중...'))
    expect(backend.opened).toEqual([id])
    await settle(release)
    expect(action('폴더 열기')).toBeEnabled()
    expect(action('파일 삭제')).toBeEnabled()
  })

  it('파일 삭제를 묻고 있었으면 닫는다', async () => {
    const { user } = await startWith()
    await click(user, action('파일 삭제'))
    await click(user, action('폴더 열기'))
    expect(maybe('휴지통으로 보내기')).toBeNull()
    expect(action('폴더 열기')).toHaveFocus()
  })

  const file = { outputFolder: null, outputArchive: archive }
  it.each([
    [
      'output_missing',
      {},
      '저장된 폴더를 열 수 없습니다. 옮겨졌거나 삭제되었거나, 드라이브가 연결되어 있지 않을 수 있습니다.',
    ],
    [
      'output_missing',
      file,
      '저장된 .cbz 파일을 열 수 없습니다. 옮겨졌거나 삭제되었거나, 드라이브가 연결되어 있지 않을 수 있습니다.',
    ],
    ['io_error', {}, 'Windows에서 폴더를 열지 못했습니다. 폴더 권한이나 드라이브 상태를 확인해 주세요.'],
    [
      'io_error',
      file,
      'Windows에서 .cbz 파일을 열지 못했습니다. 연결된 앱이나 파일 권한을 확인해 주세요.',
    ],
    ['new_code', {}, '알 수 없는 오류로 저장 위치를 열지 못했습니다.'],
    [null, {}, '다운로더 서비스가 응답하지 않습니다.'],
  ])('%s로 거부되면 %o의 이유를 보여 주고 작업은 그대로 둔다', async (code, output, message) => {
    const { backend, user, row } = await startWith(output)
    const before = backend.snapshot()
    const label = 'outputFolder' in output ? '파일 열기' : '폴더 열기'
    backend.failNext('openJobOutput', code ? { code, message: 'raw', path: 'Z:\\gone' } : 'IPC gone')
    await click(user, action(label))
    const alert = within(row).getByRole('alert')
    expect(alert).toHaveTextContent(message)
    expect(action(label)).toHaveFocus()
    expect(backend.snapshot()).toEqual(before)
    expect(backend.history.size).toBe(1)
    if (code) {
      expect(row).toHaveTextContent('문제 경로: Z:\\gone')
      expect(within(row).getByText(`${code} · raw`)).toHaveAttribute('lang', 'en')
      expect(alert).not.toHaveTextContent('Z:\\gone')
    }
    await click(user, action('오류 닫기'))
    expect(within(row).queryByRole('alert')).toBeNull()
    expect(action(label)).toHaveFocus()
  })
})

describe('URL 복사', () => {
  beforeEach(() => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
  })
  afterEach(() => {
    vi.useRealTimers()
  })
  /** 가짜 시계에서는 `user-event`가 기다리므로 직접 누른다. */
  const press = (label: string) => settle(() => action(label).click())
  const pass = (milliseconds: number) => act(async () => void vi.advanceTimersByTime(milliseconds))

  it('복사하면 2초 동안 알리고, 다시 누르면 처음부터 센다', async () => {
    const { backend, heard } = await startWith()
    action('URL 복사').focus()
    await press('URL 복사')
    expect(backend.clipboard).toBe(url)
    expect(action('복사됨')).toHaveFocus()
    expect(action('복사됨')).toBeEnabled()
    expect(heard).toEqual(['URL을 복사했습니다: Quiet Harbor.'])
    await pass(1_999)
    await press('복사됨')
    await pass(1_999)
    expect(action('복사됨')).toBeVisible()
    await pass(1)
    expect(action('URL 복사')).toHaveFocus()
    expect(heard).toHaveLength(2)
  })

  it('답이 올 때까지는 복사됐다고 하지 않는다', async () => {
    const { backend } = await startWith()
    const release = backend.hold('copyText')
    await press('URL 복사')
    expect(maybe('복사됨')).toBeNull()
    await settle(release)
    expect(action('복사됨')).toBeVisible()
  })

  it('실패하면 직접 복사할 URL을 보여 주고, 상태가 바뀌어도 남겨 두며, 다시 복사하면 지운다', async () => {
    const { backend, id, row } = await startWith({ status: 'downloading' })
    backend.failNext('copyText', new DOMException('Document is not focused.', 'NotAllowedError'))
    action('URL 복사').focus()
    await press('URL 복사')
    const alert = within(row).getByRole('alert')
    expect(alert).toHaveTextContent(
      'URL을 복사하지 못했습니다. 다른 프로그램이 클립보드를 사용 중일 수 있습니다.',
    )
    expect(alert).not.toHaveTextContent(url)
    expect(row).toHaveTextContent(`원본 URL: ${url}`)
    expect(within(row).getByText('Document is not focused.')).toHaveAttribute('lang', 'en')
    expect(action('URL 복사')).toHaveFocus()

    await settle(() => backend.updateJob(id, { status: 'completed' }))
    expect(within(row).getByRole('alert')).toBeVisible()
    await press('URL 복사')
    expect(within(row).queryByRole('alert')).toBeNull()
  })

  it('복사됨이 보이는 동안 다시 복사하다 실패하면 실패만 보여 준다', async () => {
    const { backend, row } = await startWith()
    await press('URL 복사')
    await pass(1_000)
    backend.failNext('copyText', 'denied')
    await press('복사됨')
    expect(within(row).getByRole('alert')).toBeVisible()
    expect(maybe('복사됨')).toBeNull()
    expect(action('URL 복사')).toBeEnabled()
  })

  it('앞의 복사가 실패하고 뒤의 복사가 성공하면 성공만 보여 준다', async () => {
    const { backend, row } = await startWith()
    backend.failNext('copyText', 'denied')
    const releaseFirst = backend.hold('copyText')
    await press('URL 복사')
    const releaseSecond = backend.hold('copyText')
    await press('URL 복사')
    await settle(() => {
      releaseFirst()
      releaseSecond()
    })
    expect(action('복사됨')).toBeVisible()
    expect(within(row).queryByRole('alert')).toBeNull()
  })

  it('답을 기다리는 동안 다른 탭에 다녀와도 복사됨을 보여 준다', async () => {
    const { backend } = await startWith()
    const release = backend.hold('copyText')
    await press('URL 복사')
    await settle(() => tab(/^진행/).click())
    await settle(() => tab(/^전체/).click())
    await settle(release)
    expect(action('복사됨')).toBeVisible()
    await pass(2_000)
    expect(action('URL 복사')).toBeVisible()
  })

  it.each([
    ['목록에서 제거', 'failed', '임시 파일 지우고 제거'],
    ['취소', 'paused', '이미지 지우고 취소'],
  ] as const)('%s를 묻고 있었으면 닫고, 초점은 누른 버튼에 둔다', async (label, status, confirm) => {
    await startWith({ status, progress: { completed: 2, total: 5 } })
    await press(label)
    expect(maybe(confirm)).toBeVisible()
    action('URL 복사').focus()
    await press('URL 복사')
    expect(maybe(confirm)).toBeNull()
    expect(action('복사됨')).toHaveFocus()
  })

  it('닫으면 URL 복사로 초점을 되돌린다', async () => {
    const { backend, row } = await startWith()
    backend.failNext('copyText', 'denied')
    await press('URL 복사')
    action('오류 닫기').focus()
    await press('오류 닫기')
    expect(within(row).queryByRole('alert')).toBeNull()
    expect(action('URL 복사')).toHaveFocus()
  })
})

describe.each([
  [
    'openJobOutput',
    '폴더 열기',
    '저장 위치 열기 실패: Quiet Harbor. 다운로더 서비스가 응답하지 않습니다.',
  ],
  [
    'copyText',
    'URL 복사',
    'URL 복사 실패: Quiet Harbor. URL을 복사하지 못했습니다. 다른 프로그램이 클립보드를 사용 중일 수 있습니다.',
  ],
] as const)('%s가 늦게 거부될 때', (command, label, said) => {
  it('행이 가려졌으면 알림 영역으로 한 번 읽고, 돌아온 행에는 남기지 않는다', async () => {
    const { backend, user, heard } = await startWith()
    backend.failNext(command, 'gone')
    const release = backend.hold(command)
    await click(user, action(label))
    await click(user, tab(/^진행/))
    await settle(release)
    await click(user, tab(/^전체/))
    expect(heard).toEqual([said])
    expect(screen.queryByRole('alert')).toBeNull()
    expect(action(label)).toBeEnabled()
    expect(rows()[0]).not.toHaveTextContent('gone')
  })

  it('기다리는 동안 작업이 없어졌으면 다른 행에 붙이지 않고 한 번 읽는다', async () => {
    const { backend, id, user, heard } = await startWith()
    backend.failNext(command, 'gone')
    const release = backend.hold(command)
    await click(user, action(label))
    await settle(() => void backend.controlJob('remove_job', id))
    await settle(release)
    expect(rows()).toHaveLength(1)
    expect(heard.filter((message) => message === said)).toHaveLength(1)
    expect(screen.queryByRole('alert')).toBeNull()
    expect(rows()[0]).not.toHaveTextContent('gone')
  })

  it('설정이 열려 있으면 닫은 뒤에 읽고, 이유는 행에 남긴다', async () => {
    const { backend, user, heard, row } = await startWith()
    backend.failNext(command, 'gone')
    const release = backend.hold(command)
    await click(user, action(label))
    await click(user, settingsButton())
    await settle(release)
    expect(heard).toEqual([])
    await type(user, '{Escape}')
    expect(heard).toEqual([said])
    expect(screen.queryByRole('alert')).toBeNull()
    expect(row).toHaveTextContent(command === 'copyText' ? `원본 URL: ${url}` : '응답하지 않습니다')
  })
})

describe('기다리는 동안 가려졌다 돌아온 행이 거부되면 처음부터 보이던 것처럼 알린다', () => {
  const missing = { code: 'output_missing', message: 'raw', path: 'Z:\\gone' }
  const away = {
    async tab(user: UserEvent) {
      await click(user, tab(/^진행/))
      await click(user, tab(/^전체/))
    },
    async search(user: UserEvent) {
      await user.type(screen.getByRole('searchbox'), '#5')
      expect(rows()).toHaveLength(1)
      await type(user, '{Escape}')
    },
  }
  it.each([
    ['openJobOutput', '폴더 열기', 'tab', '문제 경로: Z:\\gone'],
    ['copyText', 'URL 복사', 'search', `원본 URL: ${url}`],
    ['controlJob', '목록에서 제거', 'tab', 'output_missing · raw'],
  ] as const)('%s', async (command, label, how, shown) => {
    const { backend, user, heard } = await startWith()
    backend.failNext(command, missing)
    const release = backend.hold(command)
    await click(user, action(label))
    await away[how](user)
    heard.length = 0
    await settle(release)
    expect(rows()[0]).toHaveTextContent(shown)
    expect(within(rows()[0]!).getByRole('alert')).toBeVisible()
    expect(heard).toEqual([])
  })
})
