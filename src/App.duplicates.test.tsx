import { cleanup, fireEvent, screen, within } from '@testing-library/react'
import { describe, expect, it, vi } from 'vitest'
import type { DownloadedArticle, EngineError } from './backend'
import {
  badge,
  button,
  click,
  listen,
  popover,
  rows,
  settingsButton,
  settingsDialog,
  settle,
  start,
  summary,
  urlInput,
  type,
} from './test/app'
import { dragOnto, linkDrag, send } from './test/drag'
import { MemoryBackend, metadata } from './test/memoryBackend'

const listing = 'https://hentaipaw.com/artists/example'
const urls = (...ids: number[]) =>
  ids.map((id) => `https://hentaipaw.com/articles/${id}`).join('\n')
const dialog = () => screen.queryByRole('dialog', { name: /^이미 받은 작품/ })
const skip = () => button('건너뛰기')
const locked: EngineError = { code: 'storage_error', message: 'database is locked' }

/** `ids`를 이미 받은 백엔드. */
function having(...ids: number[]) {
  const backend = new MemoryBackend({ listings: [{ kind: 'artist', url: listing }] })
  for (const id of ids) remember(backend, { articleId: id })
  return backend
}

function remember(backend: MemoryBackend, fields: Partial<DownloadedArticle>) {
  const articleId = fields.articleId ?? 1
  backend.history.set(articleId, {
    articleId,
    title: `작품 ${articleId}`,
    completedAt: '2026-12-28T12:30:00Z',
    outputFolder: `C:\\Out\\${articleId}`,
    outputArchive: null,
    ...fields,
  })
}

async function submit(backend: MemoryBackend, input: string) {
  const user = await start(backend)
  const heard = listen()
  await click(user, urlInput())
  await user.paste(input)
  await type(user, '{Enter}')
  return { user, heard }
}

describe('중복 확인', () => {
  it('이미 받은 작품은 추가하지 않고, 기록과 안내를 보여 주며 묻는다', async () => {
    const backend = new MemoryBackend()
    remember(backend, { articleId: 7, title: 'Quiet Harbor', outputArchive: 'C:\\Out\\7.cbz' })
    const { heard } = await submit(backend, urls(7))

    const shown = dialog()!
    expect(shown).toHaveAccessibleName('이미 받은 작품')
    expect(shown).toHaveAccessibleDescription(
      '다시 받으면 새 파일을 모두 받아 확인한 뒤에 기존 파일과 바꿉니다. 도중에 실패하거나 취소해도 기존 파일은 그대로 남습니다. ' +
        '지금 설정으로 저장하며, 같은 위치에 있는 기존 파일만 바꿉니다. 직접 넣은 파일이 있는 폴더는 그대로 두고 새 이름으로 저장합니다. 기존 이미지를 직접 고쳤다면 고친 내용은 사라집니다.',
    )
    expect(shown).toHaveTextContent('Quiet Harbor#7')
    // 기대값의 시각은 시험을 돌리는 곳의 시간대를 따른다.
    const time = new Date('2026-12-28T12:30:00Z')
    const two = (value: number) => String(value).padStart(2, '0')
    expect(shown).toHaveTextContent(
      `완료 시각: 2026. 12. ${time.getDate()}. ${two(time.getHours())}:${two(time.getMinutes())}`,
    )
    expect(shown).toHaveTextContent('마지막 저장 위치: C:\\Out\\7 (+ .cbz)')
    expect(within(shown).getByTitle('C:\\Out\\7.cbz')).toBeVisible()
    expect(skip()).toHaveFocus()
    expect(button('다시 받기')).toBeEnabled()
    expect(backend.snapshot().jobs).toEqual([])
    expect(heard).toEqual([])
  })

  it('제목이나 시각이나 위치를 알 수 없어도 보여 준다', async () => {
    const backend = new MemoryBackend()
    remember(backend, { articleId: 7, title: ' ', completedAt: '언젠가', outputFolder: null })
    remember(backend, { articleId: 8, outputFolder: null, outputArchive: 'C:\\Out\\8.cbz' })
    await submit(backend, urls(7, 8))
    const [first, second] = within(dialog()!).getAllByRole('listitem')
    expect(first).toHaveTextContent('작품 #7')
    expect(first).toHaveTextContent('완료 시각: 언젠가')
    expect(first).toHaveTextContent('마지막 저장 위치: 저장 위치 없음')
    expect(second).toHaveTextContent('마지막 저장 위치: C:\\Out\\8.cbz')
  })

  it('여러 건이면 나누지 않고 모두 보여 주고, 한꺼번에 다시 받는다', async () => {
    const ids = Array.from({ length: 120 }, (_, index) => index + 1)
    const backend = having(...ids)
    const { user } = await submit(backend, urls(...ids))
    expect(dialog()).toHaveAccessibleName('이미 받은 작품 120건')
    const list = screen.getByRole('list', { name: '이미 받은 작품 목록' })
    expect(within(list).getAllByRole('listitem')).toHaveLength(120)
    await click(user, button('모두 다시 받기'))
    expect(backend.forced).toEqual([ids])
  })

  it('같은 제출의 새 작품은 기다리지 않고 추가하고 목록을 맨 위로 올린다', async () => {
    const backend = having(7)
    backend.addJob()
    const user = await start(backend)
    const queue = screen.getByRole('group', { name: '다운로드 작업 영역' })
    queue.scrollTop = 200
    await click(user, urlInput())
    await user.paste(urls(8, 7, 9))
    await type(user, '{Enter}')
    expect(dialog()).toHaveTextContent(
      '같은 제출의 새 작품 2건은 이미 다운로드 작업에 추가했습니다.',
    )
    expect(backend.snapshot().jobs.map(({ articleId }) => articleId).slice(1)).toEqual([8, 9])
    expect(queue.scrollTop).toBe(0)
  })

  it.each([
    ['건너뛰기', async () => skip().click()],
    ['닫기', async () => button('닫기').click()],
    ['Escape', async () => void fireEvent.keyDown(document.activeElement!, { key: 'Escape' })],
    [
      '배경',
      async () => {
        const backdrop = dialog()!.parentElement!
        fireEvent.mouseDown(backdrop)
        fireEvent.click(backdrop)
      },
    ],
  ])('%s: 아무것도 바꾸지 않고 닫은 뒤 결과를 한 번 알린다', async (_, press) => {
    const backend = having(7)
    const { heard } = await submit(backend, urls(7))
    await settle(press)
    expect(dialog()).toBeNull()
    expect(backend.forced).toEqual([])
    expect(backend.snapshot().jobs).toEqual([])
    expect(summary()).toHaveTextContent('이미 받은 작품 1건은 건너뛰었습니다.')
    expect(heard).toEqual(['이미 받은 작품 1건은 건너뛰었습니다.'])
    expect(urlInput()).toHaveFocus()
    expect(urlInput()).toHaveValue('')
  })

  it('한글을 조합하는 Escape로는 닫지 않는다', async () => {
    await submit(having(7), urls(7))
    fireEvent.keyDown(skip(), { key: 'Escape', isComposing: true })
    fireEvent.keyDown(skip(), { key: 'Escape', keyCode: 229 })
    expect(dialog()).toBeVisible()
  })

  it.each([
    [[urls(5, 7)], '중복 2건은 건너뛰었습니다.', '작품 1건을 추가했습니다. 중복 1건은 건너뛰었습니다.'],
    [[urls(8, 7)], '작품 1건을 추가했습니다. 중복 1건은 건너뛰었습니다.', '작품 2건을 추가했습니다.'],
    [
      [urls(7), listing],
      '중복 1건은 건너뛰었습니다. 목록 URL 1개는 아직 지원하지 않습니다.',
      '작품 1건을 추가했습니다. 목록 URL 1개는 아직 지원하지 않습니다.',
    ],
    [
      [urls(8, 5, 7), listing],
      '작품 1건을 추가했습니다. 중복 2건은 건너뛰었고, 목록 URL 1개는 아직 지원하지 않습니다.',
      '작품 2건을 추가했습니다. 중복 1건은 건너뛰었고, 목록 URL 1개는 아직 지원하지 않습니다.',
    ],
  ])('%j: 고른 것에 따라 결과를 합쳐 알린다', async (lines, skipped, redownloaded) => {
    for (const [label, expected] of [
      ['건너뛰기', skipped],
      ['다시 받기', redownloaded],
    ] as const) {
      const backend = having(7)
      backend.addJob({ articleId: 5 })
      const { user, heard } = await submit(backend, lines.join('\n'))
      await click(user, button(label))
      expect(summary()).toHaveTextContent(expected)
      expect(heard).toEqual([expected])
      cleanup()
    }
  })

  it('목록 URL만 남았으면 고칠 수 있게 입력을 남긴다', async () => {
    const input = `${urls(7)}\n${listing}`
    const { user } = await submit(having(7), input)
    await click(user, skip())
    expect(urlInput()).toHaveValue(input)
  })
})

describe('다시 받기', () => {
  it('기다리는 동안 닫지 않고, 추가하면 교체 작업을 맨 위에 보여 준다', async () => {
    const backend = having(7)
    backend.addJob()
    const { user, heard } = await submit(backend, urls(7))
    const release = backend.hold('forceRedownload')
    await user.tab()
    await type(user, '{Enter}')

    const pending = button('추가 중...')
    expect(pending).toHaveFocus()
    expect(pending).toHaveAttribute('aria-disabled', 'true')
    expect(pending).toHaveAttribute('aria-busy', 'true')
    expect(skip()).toBeDisabled()
    expect(button('닫기')).toBeDisabled()
    await type(user, '{Enter}{Escape}')
    await click(user, dialog()!.parentElement!)
    expect(dialog()).toBeVisible()
    expect(backend.forced).toEqual([[7]])

    await settle(release)
    expect(dialog()).toBeNull()
    expect(rows()[0]).toHaveTextContent('#7')
    expect(within(rows()[0]!).getByText('다시 받기')).toHaveAttribute(
      'title',
      '이미 받은 작품을 다시 받는 작업입니다. 완료되면 같은 위치의 기존 파일을 새 파일로 바꿉니다.',
    )
    expect(heard).toEqual(['작품 1건을 추가했습니다.'])
    expect(summary()).toHaveTextContent('작품 1건을 추가했습니다.')
    expect(urlInput()).toHaveFocus()
  })

  it('고르는 사이 작업이 생긴 것은 중복으로 알린다', async () => {
    const backend = having(7, 8)
    const { user } = await submit(backend, urls(7, 8))
    await settle(() => void backend.addJob({ articleId: 7 }))
    await click(user, button('모두 다시 받기'))
    expect(summary()).toHaveTextContent('작품 1건을 추가했습니다. 중복 1건은 건너뛰었습니다.')
  })

  it.each([
    [
      locked,
      '다시 받기 작업을 추가하지 못했습니다. 앱 데이터 폴더의 권한이나 디스크 공간을 확인해 주세요.',
    ],
    [{ code: 'new_code', message: '' }, '알 수 없는 오류로 다시 받기 작업을 추가하지 못했습니다.'],
    ['IPC gone', '다운로더 서비스가 응답하지 않습니다.'],
  ])('거부되면 닫지 않고 이유를 알리고, 다시 고를 수 있다: %o', async (reason, message) => {
    const backend = having(7)
    backend.failNext('forceRedownload', reason)
    const { user } = await submit(backend, urls(7))
    await click(user, button('다시 받기'))
    expect(within(dialog()!).getByRole('alert')).toHaveTextContent(message)
    expect(button('다시 받기')).toHaveFocus()
    expect(skip()).toBeEnabled()

    await click(user, button('다시 받기'))
    expect(dialog()).toBeNull()
    expect(backend.snapshot().jobs).toHaveLength(1)
  })
})

describe('중복 확인과 다른 화면', () => {
  it('초점을 안에 가두고, 메인 창과 끌어다 놓기를 막는다', async () => {
    const backend = having(7)
    const { user } = await submit(backend, urls(7))
    for (const stop of ['다시 받기', '닫기', '건너뛰기']) {
      await user.tab()
      expect(button(stop)).toHaveFocus()
    }
    await user.tab({ shift: true })
    expect(button('닫기')).toHaveFocus()
    await type(user, '{Control>}l{/Control}')
    expect(button('닫기')).toHaveFocus()
    expect(document.querySelector('[inert]')).toContainElement(
      document.getElementById('article-url-input'),
    )

    const drag = linkDrag(urls(9))
    expect(await dragOnto(document.body, drag)).toBe(true)
    expect(drag.dropEffect).toBe('none')
    expect(await send('drop', document.body, drag)).toBe(true)
    expect(backend.submissions).toHaveLength(1)
  })

  it('창에 놓은 것도 묻고, 쓰던 글은 그대로 둔다', async () => {
    const backend = having(7)
    const user = await start(backend)
    await click(user, urlInput())
    await user.paste('쓰던 글')
    const drag = linkDrag(urls(7))
    await dragOnto(document.body, drag)
    await send('drop', document.body, drag)
    await click(user, skip())
    expect(urlInput()).toHaveValue('쓰던 글')
    expect(urlInput()).toHaveFocus()
  })

  it('보안 인증 팝오버를 닫는다', async () => {
    const backend = having(7)
    const user = await start(backend)
    const release = backend.hold('submitText')
    await click(user, urlInput())
    await user.paste(urls(7))
    await type(user, '{Enter}')
    await click(user, badge())
    expect(popover()).not.toBeNull()
    await settle(release)
    expect(dialog()).toBeVisible()
    expect(popover()).toBeNull()
  })

  it('설정이 열려 있으면 닫힌 뒤에 묻고, 그동안의 소식은 답한 뒤에 읽는다', async () => {
    const backend = having(7)
    const running = backend.addJob({ status: 'downloading', metadata: metadata({ title: 'A' }) })
    const user = await start(backend)
    const heard = listen()
    const release = backend.hold('submitText')
    await click(user, urlInput())
    await user.paste(urls(8, 7))
    await type(user, '{Enter}')
    await click(user, settingsButton())
    await settle(release)
    expect(settingsDialog()).toBeVisible()
    expect(dialog()).toBeNull()
    expect(backend.snapshot().jobs).toHaveLength(2)

    await settle(() => backend.updateJob(running, { status: 'completed' }))
    await type(user, '{Escape}')
    expect(settingsDialog()).toBeNull()
    expect(dialog()).toBeVisible()
    expect(skip()).toHaveFocus()
    expect(heard).toEqual([])

    await click(user, skip())
    expect(heard).toEqual([
      '작품 1건을 추가했습니다. 중복 1건은 건너뛰었습니다. 다운로드 완료: A, 이미지 3장 저장됨.',
    ])
    expect(urlInput()).toHaveFocus()
  })

  it('묻기 전에 설정에서 완료 기록을 초기화해도 다시 받는다', async () => {
    const backend = having(7)
    const user = await start(backend)
    const heard = listen()
    const release = backend.hold('submitText')
    await click(user, urlInput())
    await user.paste(urls(7))
    await type(user, '{Enter}')
    await click(user, settingsButton())
    await settle(release)
    await click(user, button('완료 기록 초기화'))
    await click(user, button('완료 기록 지우기'))
    expect(backend.history.size).toBe(0)
    await type(user, '{Escape}')
    expect(settingsDialog()).toBeNull()

    await click(user, button('다시 받기'))
    expect(dialog()).toBeNull()
    expect(backend.forced).toEqual([[7]])
    expect(rows()).toHaveLength(1)
    expect(rows()[0]).toHaveTextContent('#7')
    expect(summary()).toHaveTextContent('작품 1건을 추가했습니다.')
    expect(heard).toEqual(['완료 기록을 초기화했습니다.', '작품 1건을 추가했습니다.'])
  })

  it('묻는 동안의 진행률은 버리고, 답한 뒤 3초 동안 읽지 않는다', async () => {
    vi.useFakeTimers({ toFake: ['performance'] })
    try {
      const backend = having(7)
      const id = backend.addJob({ status: 'downloading', progress: { completed: 0, total: 100 } })
      const { user, heard } = await submit(backend, urls(7))
      const save = (completed: number) =>
        settle(() => backend.updateJob(id, { progress: { completed, total: 100 } }))
      await save(25)
      await click(user, skip())
      const answered = ['이미 받은 작품 1건은 건너뛰었습니다.']
      expect(heard).toEqual(answered)
      vi.advanceTimersByTime(2999)
      await save(50)
      expect(heard).toEqual(answered)
      vi.advanceTimersByTime(1)
      await save(75)
      expect(heard).toHaveLength(2)
    } finally {
      vi.useRealTimers()
    }
  })
})

describe('연달아 누르기', () => {
  it('제출하느라 누르고 있는 Enter는 대화상자의 버튼을 누르지 않는다', async () => {
    await submit(having(7), urls(7))
    // 막지 않으면 브라우저가 초점이 있는 버튼을 누른다.
    expect(fireEvent.keyDown(skip(), { key: 'Enter', repeat: true })).toBe(false)
    expect(fireEvent.keyDown(skip(), { key: 'Enter' })).toBe(true)
  })

  it('다운로드를 더블 클릭해도 두 번째 클릭이 배경이나 버튼에 닿지 않는다', async () => {
    const backend = having(7)
    const user = await start(backend)
    await click(user, urlInput())
    await user.paste(urls(7))
    await click(user, button('다운로드'))
    for (const target of [dialog()!.parentElement!, button('다시 받기'), skip()]) {
      fireEvent.mouseDown(target, { detail: 2 })
      fireEvent.click(target, { detail: 2 })
      await settle(() => {})
      expect(dialog()).toBeVisible()
    }
    expect(backend.forced).toEqual([])
  })
})
