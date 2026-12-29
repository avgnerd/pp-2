import { fireEvent, screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import type { EngineError } from './backend'
import {
  button,
  click,
  listen,
  rows,
  settingsButton,
  settle,
  start,
  urlInput,
  type,
} from './test/app'
import { type JobFields, MemoryBackend, metadata } from './test/memoryBackend'

const harbor = metadata({ title: 'Quiet Harbor' })
const some = { completed: 12, total: 45 }
const locked: EngineError = { code: 'storage_error', message: 'database is locked' }
const unknown: EngineError = { code: 'new_code', message: 'raw' }

/** 위아래에 일시정지한 작업 #5와 #6을 둔, 제목이 Quiet Harbor인 작업. */
async function startWith(fields: JobFields, { alone = false } = {}) {
  const backend = new MemoryBackend()
  if (!alone) backend.addJob({ status: 'paused', articleId: 5 })
  const id = backend.addJob({ metadata: harbor, ...fields })
  if (!alone) backend.addJob({ status: 'paused', articleId: 6 })
  const user = await start(backend)
  return {
    backend,
    id,
    user,
    heard: listen(),
    row: rows()[alone ? 0 : 1]!,
    job: () => backend.snapshot().jobs.find((job) => job.id === id),
    update: (change: JobFields) => settle(() => backend.updateJob(id, change)),
  }
}

const action = (label: string) => button(`${label}: Quiet Harbor`)
const maybe = (label: string) => screen.queryByRole('button', { name: `${label}: Quiet Harbor` })

describe('교체 작업', () => {
  it('끝나기 전까지 다시 받기라고 표시한다', async () => {
    const { row, update } = await startWith({ isReplacement: true })
    const badge = () => within(row).queryByText('다시 받기')
    for (const status of ['queued', 'resolving', 'downloading', 'paused', 'failed'] as const) {
      await update({ status })
      expect(badge()).toBeVisible()
    }
    await update({ status: 'cancelled' })
    expect(badge()).toBeNull()
    await update({ status: 'completed' })
    expect(badge()).toBeNull()
  })

  it('취소를 물을 때 기존 파일이 남는다고 알린다', async () => {
    const { user, row } = await startWith({
      isReplacement: true,
      status: 'downloading',
      progress: some,
    })
    await click(user, action('취소'))
    expect(within(row).getByRole('alert')).toHaveTextContent(
      '취소하면 지금까지 받은 이미지를 지웁니다. 되돌릴 수 없으며, 기존 파일은 그대로 남습니다.',
    )
  })

  it.each([
    [
      'replacement_failed',
      "기존 파일을 새 파일로 바꾸지 못했습니다. 기존 파일은 원래 위치에 그대로 있습니다. 다른 프로그램이 파일을 사용 중이면 닫은 뒤 '재시도'를 눌러 주세요.",
      '문제 경로:',
    ],
    [
      'replacement_backup_remaining',
      "다른 프로그램이 파일을 사용 중이어서 기존 파일을 원래 이름으로 되돌리지 못했습니다. 기존 파일은 아래 백업 위치에 온전히 남아 있습니다. 사용 중인 프로그램을 닫은 뒤 '재시도'를 누르거나 앱을 다시 시작해 주세요.",
      '백업 위치:',
    ],
  ])('%s: 이유와 경로를 보여 준다', async (code, message, label) => {
    const path = 'C:\\Out\\7.bak'
    const { row } = await startWith({
      isReplacement: true,
      status: 'failed',
      error: { code, message: 'raw', path },
    })
    expect(within(row).getByText(message)).toBeVisible()
    expect(within(row).getByText(path).parentElement).toHaveTextContent(`${label} ${path}`)
    expect(action('재시도')).toBeEnabled()
    expect(action('목록에서 제거')).toBeEnabled()
  })

  it('완료되면 이전 완료 작업은 사라지고 새 완료만 한 번 읽는다', async () => {
    const backend = new MemoryBackend()
    backend.addJob({ status: 'completed', articleId: 7, metadata: harbor })
    const id = backend.addJob({
      status: 'downloading',
      articleId: 7,
      metadata: harbor,
      isReplacement: true,
      progress: { completed: 2, total: 3 },
    })
    const user = await start(backend)
    const heard = listen()
    // 사라질 행에 있던 초점은 남은 행이 받는다.
    within(rows()[1]!).getByRole('button', { name: /^파일 삭제/ }).focus()
    await settle(() => backend.updateJob(id, { status: 'completed' }))
    expect(rows()).toHaveLength(1)
    expect(rows()[0]).toHaveFocus()
    expect(heard).toEqual(['다운로드 완료: Quiet Harbor, 이미지 3장 저장됨.'])
    await user.tab()
    expect(action('폴더 열기')).toHaveFocus()
  })
})

describe('목록에서 제거', () => {
  it.each([{ status: 'completed' }, { status: 'cancelled', progress: some }, { status: 'failed' }] satisfies JobFields[])(
    '%o이면 묻지 않고 제거하고, 초점을 아래 행에 둔다',
    async (fields) => {
      const { user, heard, job } = await startWith(fields)
      expect(action('목록에서 제거')).not.toHaveAttribute('aria-expanded')
      action('목록에서 제거').focus()
      await type(user, '{Enter}')
      expect(job()).toBeUndefined()
      expect(rows()).toHaveLength(2)
      expect(rows()[1]).toHaveFocus()
      expect(rows()[1]).toHaveTextContent('작품 #5')
      expect(heard).toEqual(['목록에서 제거됨: Quiet Harbor.'])
    },
  )

  it('마지막 행이면 위의 행이, 목록이 비면 입력란이 초점을 받는다', async () => {
    const backend = new MemoryBackend()
    backend.addJob({ status: 'cancelled', metadata: harbor })
    backend.addJob({ status: 'cancelled', articleId: 6 })
    const user = await start(backend)
    await click(user, action('목록에서 제거'))
    expect(rows()).toHaveLength(1)
    expect(rows()[0]).toHaveFocus()
    await click(user, button('목록에서 제거: 작품 #6'))
    expect(screen.queryByRole('listitem')).toBeNull()
    expect(urlInput()).toHaveFocus()
  })

  it('밖에 있는 초점은 옮기지 않는다', async () => {
    const { backend, user } = await startWith({ status: 'cancelled' })
    const release = backend.hold('controlJob')
    const releaseEvents = backend.holdEvents()
    await click(user, action('목록에서 제거'))
    await click(user, urlInput())
    await settle(releaseEvents)
    await settle(release)
    expect(rows()).toHaveLength(2)
    expect(urlInput()).toHaveFocus()
  })

  it('받아 둔 이미지가 있는 실패한 작업은 먼저 묻는다', async () => {
    const { user, row, job } = await startWith({ status: 'failed', progress: some })
    await click(user, action('목록에서 제거'))
    expect(within(row).getByRole('alert')).toHaveTextContent(
      '목록에서 제거하면 받아 둔 임시 이미지를 지웁니다. 저장된 기존 파일과 완료 기록은 그대로 남습니다.',
    )
    expect(action('목록에서 제거')).toHaveAttribute('aria-expanded', 'true')
    expect(action('작업 유지')).toHaveFocus()
    await type(user, '{Enter}')
    expect(action('목록에서 제거')).toHaveFocus()
    expect(job()).toBeDefined()

    await click(user, action('목록에서 제거'))
    await click(user, action('임시 파일 지우고 제거'))
    expect(job()).toBeUndefined()
    expect(rows()[1]).toHaveFocus()
  })

  it('기다리는 동안 그 행의 버튼만 멈춘다', async () => {
    const { backend, user } = await startWith({ status: 'completed' })
    backend.hold('controlJob')
    backend.holdEvents()
    await click(user, action('목록에서 제거'))
    expect(action('제거 중...')).toHaveAttribute('aria-busy', 'true')
    expect(action('제거 중...')).toHaveFocus()
    expect(action('파일 삭제')).toBeDisabled()
    expect(button('재개: 작품 #5')).toBeEnabled()
  })

  const ioText =
    '임시 파일을 지우거나 백업을 원래 위치로 되돌리지 못해 목록에서 제거하지 못했습니다. 다른 프로그램이 파일을 사용 중이면 닫고 다시 시도해 주세요.'
  it.each([
    [{ code: 'io_error', message: '', path: 'C:\\x' }, ioText, '문제 경로: C:\\x'],
    [
      { code: 'replacement_backup_remaining', message: '', path: 'C:\\x.bak' },
      ioText,
      '백업 위치: C:\\x.bak',
    ],
    [
      locked,
      '목록에서 작업을 제거하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
      'database is locked',
    ],
    [unknown, '알 수 없는 오류로 목록에서 제거하지 못했습니다.', 'new_code · raw'],
    ['IPC gone', '다운로더 서비스가 응답하지 않습니다.', 'IPC gone'],
  ])('거부되면 행을 남기고 이유를 보여 준다: %o', async (reason, message, detail) => {
    const { backend, user, row } = await startWith({ status: 'failed', progress: some })
    backend.failNext('controlJob', reason)
    await click(user, action('목록에서 제거'))
    await click(user, action('임시 파일 지우고 제거'))
    const alert = within(row).getByRole('alert')
    expect(alert).toHaveTextContent(message)
    expect(alert).not.toHaveTextContent(detail)
    expect(row).toHaveTextContent(detail)
    expect(action('목록에서 제거')).toHaveFocus()
  })
})

describe('완료 항목 비우기', () => {
  const clear = () => screen.getByRole('button', { name: /^완료 항목 비우기/ })

  it('완료된 작업만 비우고, 비울 것이 없으면 누를 수 없다', async () => {
    const { backend, user, heard } = await startWith({ status: 'completed' })
    await settle(() => void backend.addJob({ status: 'completed', articleId: 8 }))
    heard.length = 0
    await click(user, clear())
    expect(rows()).toHaveLength(2)
    expect(heard).toEqual(['완료된 작업 2건을 목록에서 비웠습니다.'])
    expect(clear()).toBeDisabled()
    expect(screen.getByRole('group', { name: '다운로드 작업 영역' })).toHaveFocus()
    expect(backend.history.size).toBe(2)
  })

  it('목록이 비면 입력란이 초점을 받는다', async () => {
    const { user } = await startWith({ status: 'completed' }, { alone: true })
    await click(user, clear())
    expect(screen.getByText('다운로드 작업이 없습니다')).toBeVisible()
    expect(urlInput()).toHaveFocus()
  })

  it('기다리는 동안 완료된 행의 버튼을 막는다', async () => {
    const { backend, user, job } = await startWith({ status: 'completed' })
    await click(user, action('파일 삭제'))
    const release = backend.hold('clearCompletedJobs')
    const releaseEvents = backend.holdEvents()
    await click(user, clear())
    const pending = button('비우는 중...')
    expect(pending).toHaveFocus()
    expect(pending).toHaveAttribute('aria-disabled', 'true')
    expect(maybe('휴지통으로 보내기')).toBeNull()
    expect(action('파일 삭제')).toBeDisabled()
    expect(action('목록에서 제거')).toBeDisabled()
    expect(button('재개: 작품 #5')).toBeEnabled()
    await type(user, '{Enter}')
    await settle(releaseEvents)
    expect(pending).toHaveFocus()
    await settle(release)
    expect(job()).toBeUndefined()
  })

  it.each([
    [
      locked,
      '완료 항목을 비우지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
    ],
    [unknown, '알 수 없는 오류로 완료 항목을 비우지 못했습니다.'],
    ['IPC gone', '다운로더 서비스가 응답하지 않습니다.'],
  ])('거부되면 이유를 보여 주고 닫을 수 있다: %o', async (reason, message) => {
    const { backend, user } = await startWith({ status: 'completed' })
    backend.failNext('clearCompletedJobs', reason)
    await click(user, clear())
    expect(screen.getByRole('alert')).toHaveTextContent(message)
    expect(clear()).toHaveFocus()
    expect(rows()).toHaveLength(3)
    await click(user, button('오류 닫기'))
    expect(screen.queryByRole('alert')).toBeNull()
    expect(clear()).toHaveFocus()
  })

  it.each([
    ['io_error', '문제 경로:'],
    ['replacement_backup_remaining', '백업 위치:'],
  ])('일부만 비우고 %s로 거부되면, 남은 항목과 이유를 함께 보여 준다', async (code, label) => {
    const { backend, id, user, heard, job } = await startWith({ status: 'completed' })
    const stuck = backend.addJob({ status: 'completed', articleId: 8 })
    await settle(() => {})
    heard.length = 0
    const path = 'C:\\Out\\8.bak'
    backend.failNext('clearCompletedJobs', { code, message: 'raw', path })
    const release = backend.hold('clearCompletedJobs')
    await click(user, clear())
    // 엔진은 지울 수 있는 것을 먼저 없애 알린 뒤에 거부한다.
    await settle(() => void backend.controlJob('remove_job', id))
    expect(button('비우는 중...')).toHaveFocus()
    await settle(release)

    expect(job()).toBeUndefined()
    expect(backend.snapshot().jobs.map((left) => left.id)).toContain(stuck)
    expect(rows()).toHaveLength(3)
    expect(clear()).toHaveTextContent('완료 항목 비우기 (1)')
    const alert = screen.getByRole('alert')
    expect(alert).toHaveTextContent(
      '임시 파일이나 백업을 지우지 못한 완료 항목은 목록에 남겼습니다. 다른 프로그램이 파일을 사용 중이면 닫고 다시 시도해 주세요.',
    )
    expect(screen.getByText(path).parentElement).toHaveTextContent(`${label} ${path}`)
    expect(heard).toEqual([])
    expect(clear()).toBeEnabled()
    expect(clear()).toHaveFocus()

    await click(user, clear())
    expect(screen.queryByRole('alert')).toBeNull()
    expect(rows()).toHaveLength(2)
    expect(heard).toEqual(['완료된 작업 1건을 목록에서 비웠습니다.'])
  })
})

describe('파일 삭제', () => {
  const folder = 'C:\\Out\\7'
  const archive = 'C:\\Out\\7.cbz'
  const kept = '다운로드 작업 목록과 완료 기록은 그대로 남습니다.'
  const others = '폴더 안의 다른 파일도 함께 옮겨집니다.'

  it.each([
    [folder, null, `저장된 작품 폴더를 Windows 휴지통으로 보냅니다. ${others} ${kept}`],
    [null, archive, `저장된 .cbz 파일을 Windows 휴지통으로 보냅니다. ${kept}`],
    [
      folder,
      archive,
      `저장된 작품 폴더와 .cbz 파일을 모두 Windows 휴지통으로 보냅니다. ${others} ${kept}`,
    ],
  ])('폴더 %s, 파일 %s: 물은 뒤에만 지우고 작업은 남긴다', async (outputFolder, outputArchive, prompt) => {
    const { user, row, heard, job } = await startWith({
      status: 'completed',
      outputFolder,
      outputArchive,
    })
    await click(user, action('파일 삭제'))
    expect(within(row).getByRole('alert')).toHaveTextContent(prompt)
    expect(action('파일 유지')).toHaveFocus()
    expect(job()).toMatchObject({ outputFolder, outputArchive })

    await click(user, action('휴지통으로 보내기'))
    expect(action('목록에서 제거')).toHaveFocus()
    expect(job()).toMatchObject({ status: 'completed', outputFolder: null, outputArchive: null })
    expect(maybe('파일 삭제')).toBeNull()
    expect(row).toHaveTextContent('저장 위치 없음이미지 3장')
    expect(heard).toEqual(['파일을 휴지통으로 보냈습니다: Quiet Harbor.'])
  })

  it('Enter를 연달아 눌러도 지우지 않고, 누르고 있으면 다음 버튼을 누르지 않는다', async () => {
    const { user, job } = await startWith({ status: 'completed', outputFolder: folder })
    action('파일 삭제').focus()
    await type(user, '{Enter}{Enter}{Enter}{Enter}')
    expect(job()).toMatchObject({ outputFolder: folder })

    await click(user, action('파일 삭제'))
    await click(user, action('휴지통으로 보내기'))
    const remove = action('목록에서 제거')
    expect(remove).toHaveFocus()
    // 막지 않으면 브라우저가 초점이 있는 버튼을 누른다.
    expect(fireEvent.keyDown(remove, { key: 'Enter', repeat: true })).toBe(false)
  })

  it('이벤트가 응답보다 먼저 와도 기다린 뒤 초점을 옮긴다', async () => {
    const { backend, user } = await startWith({ status: 'completed' })
    const release = backend.hold('controlJob')
    await click(user, action('파일 삭제'))
    await click(user, action('휴지통으로 보내기'))
    expect(action('목록에서 제거')).toBeDisabled()
    await settle(release)
    expect(action('목록에서 제거')).toHaveFocus()
  })

  it('기다리는 동안 닫지 않는다', async () => {
    const { backend, user } = await startWith({ status: 'completed' })
    backend.hold('controlJob')
    backend.holdEvents()
    await click(user, action('파일 삭제'))
    await click(user, action('휴지통으로 보내기'))
    expect(action('삭제 중...')).toHaveAttribute('aria-disabled', 'true')
    for (const label of ['파일 유지', '파일 삭제', '목록에서 제거']) {
      expect(action(label)).toBeDisabled()
    }
    await type(user, '{Escape}')
    expect(action('삭제 중...')).toBeVisible()
  })

  it('한 번에 한 행만 묻고, 조합 중이 아닌 Escape로 닫는다', async () => {
    const { backend, user } = await startWith({ status: 'completed' })
    await settle(() => void backend.addJob({ status: 'failed', articleId: 8, progress: some }))
    await click(user, action('파일 삭제'))
    await click(user, button('목록에서 제거: 작품 #8'))
    expect(maybe('파일 유지')).toBeNull()
    expect(button('작업 유지: 작품 #8')).toHaveFocus()

    await click(user, action('파일 삭제'))
    fireEvent.keyDown(action('파일 유지'), { key: 'Escape', isComposing: true })
    expect(action('파일 유지')).toBeVisible()
    await type(user, '{Escape}')
    expect(maybe('파일 유지')).toBeNull()
    expect(action('파일 삭제')).toHaveFocus()
  })

  it.each([
    [
      'trash_unavailable',
      '파일을 Windows 휴지통으로 보낼 수 없어 삭제하지 않았습니다. 휴지통을 지원하지 않는 위치이거나 파일이 휴지통 한도보다 클 수 있습니다. 필요하면 직접 삭제해 주세요.',
    ],
    [
      'shared_output_path',
      '다른 작품의 완료 기록도 같은 경로를 가리키고 있어 파일을 삭제하지 않았습니다.',
    ],
    ['output_path_is_link', '다른 위치로 연결된 폴더나 파일은 삭제하지 않습니다.'],
    [
      'output_in_use_by_replacement',
      '같은 작품을 다시 받는 중이어서 지금은 파일을 삭제할 수 없습니다. 작업이 끝난 뒤 다시 시도해 주세요.',
    ],
    [
      'io_error',
      '파일을 휴지통으로 보내지 못했습니다. 다른 프로그램이 파일을 사용 중이거나 폴더 권한이 부족할 수 있습니다.',
    ],
    [
      'storage_error',
      '파일 삭제 상태를 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
    ],
    ['new_code', '알 수 없는 오류로 파일을 삭제하지 못했습니다.'],
    [null, '다운로더 서비스가 응답하지 않습니다.'],
  ])('%s로 거부되면 이유를 보여 주고 파일 삭제로 초점을 되돌린다', async (code, message) => {
    const { backend, user, row } = await startWith({ status: 'completed' })
    backend.failNext('controlJob', code ? { code, message: 'raw', path: folder } : 'IPC gone')
    await click(user, action('파일 삭제'))
    await click(user, action('휴지통으로 보내기'))
    const alert = within(row).getByRole('alert')
    expect(alert).toHaveTextContent(message)
    if (code) {
      expect(row).toHaveTextContent(`문제 경로: ${folder}`)
      expect(within(row).getByText(`${code} · raw`)).toHaveAttribute('lang', 'en')
      expect(alert).not.toHaveTextContent(folder)
    }
    expect(maybe('파일 유지')).toBeNull()
    expect(action('파일 삭제')).toHaveFocus()
  })
})

describe('연달아 누르기', () => {
  it('더블 클릭의 두 번째 클릭은 그 자리에 새로 온 버튼을 누르지 않는다', async () => {
    const { user, backend, job } = await startWith({ status: 'downloading' })
    await click(user, action('취소'))
    expect(job()!.status).toBe('cancelled')
    fireEvent.click(action('목록에서 제거'), { detail: 2 })
    await settle(() => {})
    expect(job()).toBeDefined()

    await click(user, action('목록에서 제거'))
    expect(job()).toBeUndefined()
    fireEvent.click(button('취소: 작품 #5'), { detail: 2 })
    await settle(() => {})
    expect(backend.snapshot().jobs.map(({ status }) => status)).toEqual(['paused', 'paused'])
  })

  it('초점을 가진 일시정지가 완료되어 파일 삭제로 바뀌면 행이 초점을 받는다', async () => {
    const { row, update } = await startWith({ status: 'downloading' })
    action('일시정지').focus()
    await update({ status: 'completed' })
    expect(row).toHaveFocus()
  })
})

it.each([
  [
    '목록에서 제거',
    undefined,
    '작업 제어 실패: Quiet Harbor. 목록에서 작업을 제거하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  ],
  [
    '파일 삭제',
    '휴지통으로 보내기',
    '파일 삭제 실패: Quiet Harbor. 파일 삭제 상태를 저장하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  ],
  [
    null,
    undefined,
    '완료 항목 비우기 실패: 완료 항목을 비우지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
  ],
])('설정이 열린 동안 %s가 거부되면 닫은 뒤에 알림 영역으로만 읽는다', async (label, confirm, said) => {
  const { backend, user, heard } = await startWith({ status: 'completed' })
  const command = label ? 'controlJob' : 'clearCompletedJobs'
  backend.failNext(command, locked)
  const release = backend.hold(command)
  await click(user, label ? action(label) : button('완료 항목 비우기 (1건 전체)'))
  if (confirm) await click(user, action(confirm))
  await click(user, settingsButton())
  await settle(release)
  expect(heard).toEqual([])
  await type(user, '{Escape}')
  expect(heard).toEqual([said])
  expect(screen.queryByRole('alert')).toBeNull()
})
