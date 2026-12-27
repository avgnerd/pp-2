import { screen, within } from '@testing-library/react'
import { describe, expect, it } from 'vitest'
import type { ArticleMetadata, DownloadJob } from './backend'
import { keepBusy, rows, settle, start, urlInput } from './test/app'
import { MemoryBackend, metadata } from './test/memoryBackend'

/** Starts with one job, or with one more than `backend` has, and returns its row. */
async function rowOf(fields: Partial<DownloadJob>, backend = new MemoryBackend()) {
  const id = backend.addJob(fields)
  await start(backend)
  return {
    row: rows()[0]!,
    update: (change: Partial<DownloadJob>) => settle(() => backend.updateJob(id, change)),
  }
}

describe('a Download Job', () => {
  it('follows its job from queued to completed', async () => {
    const backend = new MemoryBackend()
    const makeRoom = keepBusy(backend)
    const { row, update } = await rowOf({ articleId: 984210 }, backend)
    const bar = () => within(row).getByRole('progressbar')

    expect(within(row).getByTitle('https://hentaipaw.com/articles/984210')).toHaveTextContent(
      '작품 #984210',
    )
    expect(row).toHaveTextContent('작품 정보 확인 대기 중')
    expect(bar()).toHaveAccessibleName('다운로드 진행률: 작품 #984210')
    expect(bar()).toHaveAttribute('aria-valuenow', '0')
    expect(bar()).toHaveAttribute('aria-valuetext', '대기 중')

    await settle(makeRoom)
    expect(row).toHaveTextContent('확인 중')
    expect(row).toHaveTextContent('작품 정보와 이미지 구성을 확인하는 중...')
    expect(row).toHaveTextContent('작품 확인 중...')
    expect(bar()).not.toHaveAttribute('aria-valuenow')
    expect(bar()).toHaveAttribute('aria-valuetext', '작품 확인 중')

    await update({
      status: 'downloading',
      metadata: metadata({ title: 'Quiet Harbor' }),
      progress: { completed: 0, total: null },
    })
    expect(row).toHaveTextContent('다운로드 중')
    expect(row).toHaveTextContent('Quiet Harbor')
    expect(row).toHaveTextContent('#984210')
    expect(row).toHaveTextContent('다운로드 시작 중...')
    expect(row).not.toHaveTextContent('저장 위치:')
    expect(bar()).not.toHaveAttribute('aria-valuenow')

    await update({ progress: { completed: 7, total: null } })
    expect(row).toHaveTextContent('이미지 7장 다운로드됨')
    expect(bar()).toHaveAttribute('aria-valuetext', '이미지 7장 다운로드됨, 전체 수량 미정')

    await update({ progress: { completed: 99, total: 100 } })
    expect(row).toHaveTextContent('이미지 99 / 100 · 99%')
    expect(bar()).toHaveAttribute('aria-valuenow', '99')
    expect(bar()).toHaveAttribute('aria-valuemax', '100')
    expect(bar()).toHaveAttribute('aria-valuetext', '이미지 100장 중 99장 완료, 99%')

    await update({ status: 'completed', progress: { completed: 100, total: 100 } })
    expect(row).toHaveTextContent('완료')
    expect(row).toHaveTextContent('저장 위치:')
    expect(within(row).getByText('C:\\Downloads\\984210')).toBeVisible()
    expect(row).toHaveTextContent('이미지 100장')
    expect(within(row).queryByRole('progressbar')).not.toBeInTheDocument()
  })

  it.each([null, 0, -1])('treats a total of %s as unknown', async (total) => {
    const { row, update } = await rowOf({
      status: 'downloading',
      progress: { completed: 0, total },
    })
    expect(row).toHaveTextContent('다운로드 시작 중...')
    expect(row).not.toHaveTextContent(/ \/ |%/)
    expect(within(row).getByRole('progressbar')).not.toHaveAttribute('aria-valuenow')

    await update({ progress: { completed: 7, total } })
    expect(row).toHaveTextContent('이미지 7장 다운로드됨')

    await update({ status: 'failed', error: { code: 'network_error', message: 'timeout' } })
    expect(row).toHaveTextContent('이미지 7장 저장 후 중단됨')
  })

  it('omits the saved location when a completed job has none', async () => {
    const { row } = await rowOf({
      status: 'completed',
      outputFolder: null,
    })
    expect(row).toHaveTextContent('이미지 3장')
    expect(row).not.toHaveTextContent('저장 위치:')
  })

  it('sums up the queue by outcome and leaves out empty groups', async () => {
    const backend = new MemoryBackend()
    const first = backend.addJob({ status: 'downloading' })
    const second = backend.addJob()
    backend.addJob()
    await start(backend)

    expect(screen.getByRole('heading', { name: '다운로드 작업' })).toBeVisible()
    expect(screen.getByText('진행 중 3건')).toBeVisible()

    await settle(() => backend.updateJob(first, { status: 'failed' }))
    expect(screen.getByText('진행 중 2건, 실패 1건')).toBeVisible()

    await settle(() => backend.updateJob(second, { status: 'completed' }))
    expect(screen.getByText('진행 중 1건, 완료 1건, 실패 1건')).toBeVisible()
  })
})

describe('keyboard access to the queue', () => {
  it('makes the populated queue a labelled stop after the URL input', async () => {
    const backend = new MemoryBackend()
    backend.addJob()
    const user = await start(backend)
    const queue = screen.getByRole('group', { name: '다운로드 작업 영역' })
    expect(queue).toHaveAttribute('tabindex', '0')
    expect(within(queue).getByRole('listitem')).toBeVisible()

    expect(urlInput()).toHaveFocus()
    await user.tab()
    expect(queue).toHaveFocus()
  })

  it('has no such stop while the queue is empty', async () => {
    const user = await start(new MemoryBackend())
    expect(screen.queryByRole('group')).not.toBeInTheDocument()

    expect(urlInput()).toHaveFocus()
    await user.tab()
    expect(document.body).toHaveFocus()
  })
})

describe('a failed Download Job', () => {
  const failed = (error: DownloadJob['error'], fields: Partial<DownloadJob> = {}) =>
    rowOf({ status: 'failed', error, ...fields })

  it.each([
    ['not_found', '작품 또는 이미지를 찾을 수 없습니다. 삭제되었거나 잘못된 주소입니다.'],
    ['access_denied', '사이트에서 접근을 거부했습니다.'],
    ['rate_limited', '서버 요청 제한에 도달했습니다. 잠시 후 다시 다운로드할 수 있습니다.'],
    ['http_error', '서버에서 오류 응답을 반환했습니다.'],
    ['network_error', '네트워크 연결 또는 시간 초과로 서버와 통신하지 못했습니다.'],
    [
      'challenge_required',
      '사이트와 다른 서버(예: 이미지 서버)에서 보안 인증을 요청해 인증 창으로 처리할 수 없습니다. 잠시 후 URL을 다시 추가할 수 있습니다.',
    ],
    ['clearance_rejected', '보안 인증이 취소되어 다운로드를 진행할 수 없습니다.'],
    [
      'clearance_unavailable',
      "보안 인증이 필요합니다. 오른쪽 위 '보안 인증' 버튼에서 인증을 마친 뒤 URL을 다시 추가할 수 있습니다.",
    ],
    [
      'connection_reset_exhausted',
      '서버에 연결하는 과정에서 연결이 반복적으로 끊어져 접속하지 못했습니다. 잠시 후 URL을 다시 추가할 수 있습니다.',
    ],
    [
      'unexpected_content',
      '서버에서 예상과 다른 형식의 응답을 받았습니다. 손상되었거나 차단된 응답일 수 있습니다.',
    ],
    ['site_layout_changed', '사이트 구조가 변경되어 작품 정보나 이미지 구성을 읽을 수 없습니다.'],
    [
      'io_error',
      '파일을 저장하지 못했습니다. 저장 폴더의 권한 부족 또는 디스크 공간 부족일 수 있습니다.',
    ],
    ['configuration_error', '앱의 사이트 주소 설정이 올바르지 않아 요청을 만들 수 없습니다.'],
    [
      'storage_error',
      '앱 데이터를 읽거나 저장하지 못했습니다. 데이터 폴더의 권한 부족 또는 디스크 공간 부족일 수 있습니다.',
    ],
    ['internal_error', '앱 내부 오류가 발생하여 다운로드 작업을 완료하지 못했습니다.'],
    ['brand_new_code', '알 수 없는 오류로 다운로드에 실패했습니다.'],
    ['toString', '알 수 없는 오류로 다운로드에 실패했습니다.'],
  ])('explains %s in Korean', async (code, message) => {
    const { row } = await failed({ code, message: 'raw detail' })
    expect(row).toHaveTextContent('실패')
    expect(within(row).getByText(message)).toBeVisible()
    expect(within(row).getByText(`${code} · raw detail`)).toHaveAttribute('lang', 'en')
  })

  it('includes the waiting time and the HTTP status when the engine sends them', async () => {
    const { row, update } = await failed({
      code: 'rate_limited',
      message: 'slow down',
      status: 429,
      retryAfterSeconds: 30,
    })
    expect(row).toHaveTextContent('약 30초 후 다시 다운로드할 수 있습니다.')

    await update({ error: { code: 'http_error', message: 'bad gateway', status: 502 } })
    expect(row).toHaveTextContent('서버에서 오류 응답을 반환했습니다. (HTTP 502)')
  })

  it('says where it stopped and where the saved Slides are', async () => {
    const { row } = await failed(
      { code: 'io_error', message: 'disk full', path: 'C:\\Out\\013.webp', slideIndex: 13 },
      { progress: { completed: 12, total: 45 }, outputFolder: 'C:\\Out', metadata: metadata() },
    )
    expect(row).toHaveTextContent('오류 위치: 이미지 #13 · 이미지 45장 중 12장 저장 후 중단됨')
    expect(row).toHaveTextContent('저장 위치:')
    expect(within(row).getByText('C:\\Out')).toBeVisible()
    expect(row).toHaveTextContent('문제 경로:')
    expect(within(row).getByText('C:\\Out\\013.webp')).toBeVisible()
    expect(within(row).queryByRole('button')).not.toBeInTheDocument()
  })

  it('does not point at a folder when nothing was saved', async () => {
    const { row } = await failed(
      { code: 'not_found', message: 'gone', slideIndex: 1 },
      { progress: { completed: 0, total: 45 }, outputFolder: 'C:\\Out' },
    )
    expect(row).toHaveTextContent('오류 위치: 이미지 #1')
    expect(row).not.toHaveTextContent('중단됨')
    expect(row).not.toHaveTextContent('저장 위치:')
  })

  it('counts saved Slides without a total, and shows the URL without metadata', async () => {
    const { row } = await failed(
      { code: 'network_error', message: 'timeout' },
      {
        progress: { completed: 4, total: null },
        sourceUrl: 'https://hentaipaw.com/articles/5',
      },
    )
    expect(row).toHaveTextContent('이미지 4장 저장 후 중단됨')
    expect(within(row).getByText('https://hentaipaw.com/articles/5')).toBeVisible()
  })
})

describe('Article metadata', () => {
  const withMetadata = async (fields: Partial<ArticleMetadata>) =>
    (await rowOf({ articleId: 55, metadata: metadata(fields) })).row
  const names = (...list: string[]) => list.map((name, id) => ({ id, name }))

  it('falls back to the Article number for a blank title', async () => {
    expect(await withMetadata({ title: '  ' })).toHaveTextContent('작품 #55')
  })

  it.each([
    { artists: ['Artist A', 'Artist B'], shown: 'Artist A, Artist B' },
    { artists: [' ', 'Artist A'], shown: 'Artist A' },
    {
      artists: ['Artist A', 'Artist B', 'C', 'D', 'E'],
      shown: 'Artist A, Artist B 외 3명',
      tooltip: 'Artist A, Artist B, C, D, E',
    },
    { artists: [], groups: ['Circle'], shown: 'Circle', tooltip: '그룹: Circle' },
    {
      artists: [],
      groups: ['P', 'Q', 'R'],
      shown: 'P, Q 외 1명',
      tooltip: '그룹: P, Q, R',
    },
    { artists: [], shown: '작가 미상' },
  ])('credits $shown', async ({ artists, groups = [], shown, tooltip }) => {
    const row = await withMetadata({ artists: names(...artists), groups: names(...groups) })
    expect(within(row).getByText(shown)).toBeVisible()
    if (tooltip) expect(within(row).getByTitle(tooltip)).toHaveTextContent(shown)
  })

  it.each([
    ['ja', '일본어'],
    ['KO', '한국어'],
    ['en', '영어'],
    ['zh', '중국어'],
    ['pl', '폴란드어'],
    ['zz', 'Site Name'],
    ['not a code', 'Site Name'],
  ])('names the mapped language %s in Korean', async (code, shown) => {
    const row = await withMetadata({
      title: 'Title',
      language: { kind: 'mapped', name: 'Site Name', code },
    })
    expect(within(row).getByText(shown)).toBeVisible()
    expect(within(row).getByText('Title')).toHaveAttribute('lang', code)
  })

  it('shows an unrecognized language as the site wrote it', async () => {
    const row = await withMetadata({
      title: 'Title',
      language: { kind: 'unrecognized', name: 'Klingon' },
    })
    expect(within(row).getByLabelText('언어: Klingon')).toHaveTextContent('Klingon')
    expect(within(row).getByTitle('Klingon')).toBeVisible()
    expect(within(row).getByText('Title')).not.toHaveAttribute('lang')
  })

  it.each([{ kind: 'missing' } as const, { kind: 'unrecognized', name: ' ' } as const])(
    'says so when the language is unknown ($kind)',
    async (language) => {
      const row = await withMetadata({ title: 'Title', language })
      expect(within(row).getByLabelText('언어: 알 수 없음')).toHaveTextContent('알 수 없음')
      expect(within(row).getByText('Title')).not.toHaveAttribute('lang')
    },
  )

  it('keeps the complete title available on hover', async () => {
    const title = '긴 제목 '.repeat(60).trim()
    const row = await withMetadata({ title })
    expect(within(row).getByTitle(title)).toHaveTextContent(title)
  })
})
