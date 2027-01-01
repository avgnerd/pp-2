/**
 * Development only: `<App />` on the in-memory backend, without Tauri. Run
 * `npm run dev` and open `/src/preview/index.html?state=<name>` with one of the
 * names in `scenarios`. The production build starts from the root `index.html`
 * and never reaches this file.
 */
import { StrictMode } from 'react'
import { flushSync } from 'react-dom'
import { createRoot } from 'react-dom/client'
import { App } from '../App'
import type {
  ClearanceState,
  DownloadJob,
  EngineError,
  ErrorCode,
  Language,
  ListingKind,
  OutputMode,
  ProxyMode,
  QueueHold,
} from '../backend'
import '../styles.css'
import { exampleCover, type JobFields, MemoryBackend, metadata } from '../test/memoryBackend'

const ja: Language = { kind: 'mapped', name: '日本語', code: 'ja' }
const ko: Language = { kind: 'mapped', name: '한국어', code: 'ko' }
const zh: Language = { kind: 'mapped', name: '中文', code: 'zh' }
const en: Language = { kind: 'mapped', name: 'English', code: 'en' }
const names = (...list: string[]) => list.map((name, id) => ({ id, name }))

const longKorean =
  '아주 긴 자리표시자 제목이 두 줄을 넘어갈 때 단어 사이에서 자연스럽게 줄이 바뀌고 나머지는 말줄임표로 표시되는지 확인하기 위한 한국어 예시 문장이며 창이 넓어도 두 줄을 넘도록 조금 더 이어서 적은 견본 제목입니다'
const longJapanese =
  '[見本サークル (見本作者)] とても長い仮の題名が二行を超えたときに文字の間で自然に折り返され残りが省略記号で表示されることを確認するための日本語の例文であり、窓が広くても二行を超えるようにもう少し続けて書いた見本の題名です'
const longChinese =
  '[示例社团 (示例作者)] 用于确认很长的占位标题在超过两行时能够在字符之间自然换行并以省略号显示其余部分的中文示例句子，为了在较宽的窗口中也能超过两行，这里继续补充一些文字作为示例标题内容，直到长度足够为止'

const paused = 'Paused Sketchbook'
const broken = 'Broken Mirror Anthology'
const rainy = 'Rainy Station Anthology'

/** Every row state, oldest first. The engine never runs this many at once. */
const everyState: JobFields[] = [
  {
    status: 'failed',
    metadata: metadata({ title: broken, language: { kind: 'missing' } }),
    progress: { completed: 12, total: 45 },
    error: {
      code: 'io_error',
      message: 'could not write Slide 13: There is not enough space on the disk. (os error 112)',
      path: 'C:\\Users\\sample\\Downloads\\HentaiPaw\\984077\\a-very-long-folder-name-without-any-spaces-to-break-at\\013.webp',
      slideIndex: 13,
    },
  },
  {
    status: 'failed',
    error: { code: 'http_error', message: 'the site returned HTTP 502', status: 502 },
  },
  {
    status: 'completed',
    metadata: metadata({
      title: 'Quiet Harbor Sketches',
      artists: [],
      groups: names('Studio North'),
      language: { kind: 'unrecognized', name: 'A site language with a very long name' },
    }),
    progress: { completed: 32, total: 32 },
    outputFolder: 'C:\\Users\\sample\\AppData\\Local\\hentaipaw-downloader\\downloads\\984102',
  },
  {
    status: 'completed',
    metadata: metadata({ title: rainy, language: ja }),
    progress: { completed: 24, total: 24 },
    outputFolder: null,
    outputArchive: 'C:\\Users\\sample\\Downloads\\HentaiPaw\\[Artist A] Rainy Station Anthology (984080).cbz',
  },
  {
    status: 'completed',
    metadata: metadata({ title: longChinese, artists: names('示例作者'), language: zh }),
    progress: { completed: 1200, total: 1200 },
    outputFolder:
      'D:\\보관함\\긴 폴더 이름을 가진 저장 위치\\한 줄에 다 들어가지 않는 경로\\또 하나의 긴 하위 폴더 이름\\984103',
    outputArchive:
      'D:\\보관함\\긴 폴더 이름을 가진 저장 위치\\한 줄에 다 들어가지 않는 경로\\또 하나의 긴 하위 폴더 이름\\984103.cbz',
  },
  /** 파일을 휴지통으로 보낸 뒤. */
  {
    status: 'completed',
    metadata: metadata({ title: 'Autumn Sketchbook' }),
    progress: { completed: 18, total: 18 },
    outputFolder: null,
    outputArchive: null,
  },
  {
    status: 'failed',
    isReplacement: true,
    metadata: metadata({ title: 'Replaced Anthology', language: ja }),
    progress: { completed: 24, total: 24 },
    error: {
      code: 'replacement_backup_remaining',
      message:
        'could not restore the previous output: The process cannot access the file. (os error 32)',
      path: 'C:\\Users\\sample\\Downloads\\HentaiPaw\\[Artist A] Replaced Anthology (984083).bak',
    },
  },
  { status: 'cancelled' },
  {
    status: 'cancelled',
    metadata: metadata({ title: 'Cancelled Sketchbook' }),
    progress: { completed: 9, total: 30 },
  },
  {
    status: 'failed',
    metadata: metadata({ title: 'Revised Sketchbook', language: ja }),
    progress: { completed: 12, total: 45 },
    error: { code: 'article_changed', message: 'the Slide Sequence has changed' },
  },
  { status: 'paused' },
  {
    status: 'paused',
    metadata: metadata({ title: 'Paused Without A Total' }),
    progress: { completed: 7, total: null },
  },
  {
    status: 'paused',
    metadata: metadata({ title: paused, artists: names('Artist A', 'Artist B', 'C', 'D', 'E') }),
    progress: { completed: 12, total: 45 },
  },
  {
    status: 'downloading',
    isReplacement: true,
    metadata: metadata({ title: longKorean, artists: [], language: ko }),
    progress: { completed: 18, total: 45, bytesPerSecond: 12.4 * 1024 * 1024 },
  },
  {
    status: 'downloading',
    metadata: metadata({
      title: longJapanese,
      artists: names('Artist A', 'Artist B', 'C', 'D', 'E'),
      language: ja,
    }),
    progress: { completed: 7, total: null },
  },
  {
    status: 'downloading',
    metadata: metadata({ title: 'Unbroken'.repeat(30), language: en }),
  },
  { status: 'resolving' },
  { status: 'queued' },
]

function filled(jobs: JobFields[]): MemoryBackend {
  const backend = new MemoryBackend({ listings })
  jobs.forEach((job, index) => backend.addJob({ articleId: 984077 + index, ...job }))
  backend.drawCover = (articleId) => {
    // 받지 못한 표지, 가로로 긴 표지, 배경과 색이 같은 표지도 하나씩 섞는다.
    if (articleId === 984079) throw { code: 'network_error', message: 'the connection was closed' }
    if (articleId === 984080) return exampleCover(articleId, 480, 240)
    if (articleId === 984081) return plainCover('#ffffff')
    if (articleId === 984082) return plainCover('#000000')
    return exampleCover(articleId)
  }
  return backend
}

const plainCover = (color: string) =>
  `data:image/svg+xml;base64,${btoa(
    `<svg xmlns="http://www.w3.org/2000/svg" width="240" height="340"><rect width="240" height="340" fill="${color}"/></svg>`,
  )}`

/** 실제 표지만큼 큰, 작품마다 다른 JPEG. */
function heavyCover(articleId: number): string {
  const canvas = document.createElement('canvas')
  canvas.width = 480
  canvas.height = 680
  const context = canvas.getContext('2d')!
  const picture = context.createImageData(canvas.width, canvas.height)
  const pixels = new Uint32Array(picture.data.buffer)
  const color = (articleId * 0x9e3779) & 0x7f7f7f
  for (let at = 0; at < pixels.length; at++) {
    pixels[at] = 0xff000000 + color + Math.floor(Math.random() * 64) * 0x010101
  }
  context.putImageData(picture, 0, 0)
  return canvas.toDataURL('image/jpeg', 0.8)
}

const scenarios: Record<string, () => MemoryBackend> = {
  /** Submitted jobs run to completion, several updates a second. */
  live() {
    const backend = new MemoryBackend()
    setInterval(() => advance(backend), 200)
    return backend
  },
  empty: () => new MemoryBackend(),
  loading() {
    const backend = new MemoryBackend()
    backend.hold('listJobs')
    return backend
  },
  unreachable() {
    const backend = new MemoryBackend()
    backend.failNext('listJobs', 'IPC error: backend service unreachable')
    return backend
  },
  rows: () => filled(everyState),
  /** 표지를 받는 중. */
  'covers-pending'() {
    const backend = filled(everyState)
    backend.hold('getCover')
    return backend
  },
  /** Fifty jobs, the newest of them running. */
  many() {
    const backend = filled(
      Array.from({ length: 50 }, (_, index) => everyState[index % everyState.length]!),
    )
    setInterval(() => advance(backend), 200)
    return backend
  },
  /** 작업 500개 가운데 두 개가 초당 10번 갱신된다. 응답 시간을 잴 때 쓴다. */
  'queue-500': () => crowded(),
  /** 같은 목록이 보류되었다. 짧은 창에서는 도구 모음이 함께 스크롤된다. */
  'queue-500-held'() {
    const backend = crowded()
    backend.setQueueHold(needsClearance)
    backend.setClearance('verifying')
    return backend
  },
  // 결과물 열기와 URL 복사.
  'open-pending'() {
    const backend = pressing(`파일 열기: ${rainy}`)
    backend.hold('openJobOutput')
    return backend
  },
  'open-error'() {
    const backend = pressing(`파일 열기: ${rainy}`)
    backend.failNext('openJobOutput', {
      code: 'output_missing',
      message: 'output file does not exist',
      path: 'C:\\Users\\sample\\Downloads\\HentaiPaw\\[Artist A] Rainy Station Anthology (984080).cbz',
    })
    return backend
  },
  'copy-done': () => pressing(`URL 복사: ${rainy}`),
  'copy-error'() {
    const backend = pressing(`URL 복사: ${rainy}`)
    backend.failNext('copyText', new Error('Failed to write to the clipboard.'))
    return backend
  },
  // 작업별 제어. 명령마다 결과는 `live`와 `rows`에서 직접 눌러 볼 수 있다.
  'control-pending'() {
    const backend = controlling('재개')
    backend.hold('controlJob')
    return backend
  },
  'control-confirm': () => controlling('취소'),
  'control-confirm-pending'() {
    const backend = controlling('취소', '이미지 지우고 취소')
    backend.hold('controlJob')
    // 응답보다 먼저 온 이벤트도 붙잡아, 확인 막대가 닫히지 않게 한다.
    backend.holdEvents()
    return backend
  },
  'control-error'() {
    const backend = controlling('재개')
    backend.failNext('controlJob', {
      code: 'storage_error',
      message: 'database is locked',
      path: 'C:\\Users\\sample\\AppData\\Local\\hentaipaw-downloader\\state.sqlite',
    })
    return backend
  },
  // 목록 정리와 파일 삭제.
  'remove-confirm': () => pressing(`목록에서 제거: ${broken}`),
  'remove-error'() {
    const backend = pressing(`목록에서 제거: ${broken}`, `임시 파일 지우고 제거: ${broken}`)
    backend.failNext('controlJob', {
      code: 'io_error',
      message: 'The process cannot access the file. (os error 32)',
      path: 'C:\\Users\\sample\\Downloads\\HentaiPaw\\.staging\\984077',
    })
    return backend
  },
  'delete-confirm': () => pressing(`파일 삭제: ${longChinese}`),
  'delete-pending'() {
    const backend = pressing(`파일 삭제: ${rainy}`, `휴지통으로 보내기: ${rainy}`)
    backend.hold('controlJob')
    backend.holdEvents()
    return backend
  },
  'delete-error'() {
    const backend = pressing(`파일 삭제: ${rainy}`, `휴지통으로 보내기: ${rainy}`)
    backend.failNext('controlJob', {
      code: 'trash_unavailable',
      message: 'the drive has no recycle bin',
      path: 'Z:\\HentaiPaw\\[Artist A] Rainy Station Anthology (984080).cbz',
    })
    return backend
  },
  'clear-error'() {
    const backend = filled(everyState)
    backend.failNext('clearCompletedJobs', { code: 'storage_error', message: 'database is locked' })
    whenReady(() => document.querySelector<HTMLElement>('.queue-toolbar button:not([role=tab])')?.click())
    return backend
  },
  // 중복 확인. 이미 받은 작품을 창에 놓은 것처럼 연다.
  'duplicates-one': () => duplicating(1),
  'duplicates-many': () => duplicating(120, article(900), article(901), article(902)),
  'duplicates-pending'() {
    const backend = duplicating(2)
    backend.hold('forceRedownload')
    whenShown('#duplicate-dialog-desc', () => press('모두 다시 받기'))
    return backend
  },
  'duplicates-error'() {
    const backend = duplicating(1)
    backend.failNext('forceRedownload', { code: 'storage_error', message: 'database is locked' })
    whenShown('#duplicate-dialog-desc', () => press('다시 받기'))
    return backend
  },
  // 목록 선택 창. 상태마다 하나씩 둔다.
  'listing-ready': () => choosing(1),
  /** 여러 목록의 첫째에서 이미 받은 작품까지 골랐다. */
  'listing-redownload'() {
    const backend = choosing(3)
    whenShown('#listing-item-2', (checkbox) => flushSync(() => checkbox.click()))
    return backend
  },
  /** 이미 받은 작품을 먼저 묻고, 목록 세 개를 차례로 연다. */
  'listing-after-duplicates'() {
    const backend = duplicating(2, ...listings.map(({ url }) => url))
    listItems(backend)
    return backend
  },
  'listing-loading'() {
    const backend = choosing(3)
    backend.hold('loadListing')
    return backend
  },
  'listing-empty'() {
    const backend = choosing(1)
    backend.pages.clear()
    return backend
  },
  'listing-layout-error': () =>
    unreadable({ code: 'site_layout_changed', message: 'missing title' }),
  'listing-error': () =>
    unreadable({ code: 'rate_limited', message: 'the site returned HTTP 429', retryAfterSeconds: 30 }),
  'listing-hold-clearance': () => heldListing(needsClearance, 'required'),
  'listing-hold-verifying': () => heldListing(needsClearance, 'verifying'),
  'listing-hold-checking': () => heldListing(needsClearance, 'checking'),
  'listing-hold-failed': () =>
    heldListing(needsClearance, 'failed', {
      code: 'connection_reset_exhausted',
      message: 'the connection was reset 12 times',
    }),
  'listing-hold-rejected': () =>
    heldListing({ kind: 'clearanceRequired', rejected: true }, 'required'),
  'listing-hold-network': () => heldListing({ kind: 'networkBlocked' }),
  'listing-hold-refused'() {
    const backend = heldListing(needsClearance, 'required')
    backend.failNext('openClearanceWindow', {
      code: 'clearance_unavailable',
      message: 'clearance window is unavailable',
    })
    whenShown('.listing-hold-box button', (action) => flushSync(() => action.click()))
    return backend
  },
  /** 인증 창을 열면 몇 초 뒤 통과하고, 목록을 이어서 읽는다. */
  'listing-hold-live'() {
    const backend = heldListing(needsClearance, 'required')
    passSoon(backend)
    return backend
  },
  /** 끝나면 저절로 이어서 읽는다. */
  'listing-rate-limit'() {
    const backend = heldListing(null)
    backend.setRateLimit({ listings: after(75) })
    setTimeout(() => backend.setRateLimit(), 76_000)
    return backend
  },
  // 여러 쪽 모으기. 세 쪽을 읽은 뒤의 일이다.
  'listing-pages-paused': () => collecting(),
  'listing-pages-collecting': () =>
    collecting((backend) => {
      backend.hold('loadListing')
      press(threeMore)
    }),
  'listing-pages-stopped': () =>
    collecting((backend) => {
      backend.hold('loadListing')
      press(threeMore)
      press('불러오기 멈추기')
    }),
  'listing-pages-complete': () => collecting(undefined, 10, 3),
  'listing-pages-error': () =>
    collecting((backend) => {
      backend.failNext('loadListing', { code: 'network_error', message: 'timed out' })
      press(threeMore)
    }),
  'listing-pages-hold': () =>
    collecting((backend) => {
      backend.setClearance('required')
      backend.setQueueHold(needsClearance)
      press(threeMore)
    }),
  'listing-pages-rate-limit': () =>
    collecting((backend) => {
      backend.setRateLimit({ listings: after(75) })
      press(threeMore)
    }),
  /** 작품 400개. 더 불러오면 쪽마다 0.3초씩 걸린다. */
  'listing-pages-many': () => collecting(slowDown, 10, 30),
  // 언어로 거르기. 모르는 작품이 섞인 목록은 위의 장면들에 있다.
  'listing-languages-known': () => speaking([ko, ja, en, zh]),
  'listing-languages-filtered'() {
    const backend = choosing(1)
    whenShown('.listing-lang-chip:nth-child(2)', (chip) => {
      chip.focus()
      flushSync(() => chip.click())
    })
    return backend
  },
  'listing-languages-many': () =>
    speaking([
      ...['ko', 'ja', 'en', 'zh', 'es', 'ru', 'pt', 'fr', 'th', 'vi', 'it', 'de', 'id', 'pl'].map(
        (code): Language => ({ kind: 'mapped', name: code, code }),
      ),
      { kind: 'unrecognized', name: 'A Very Long Language Name The App Does Not Know' },
      { kind: 'missing' },
    ]),
  // 언어 확인. 필터를 켜고 모르는 작품 여덟 개 가운데 앞의 몇 개를 알아낸다.
  'listing-resolve-running': () => resolving(),
  'listing-resolve-done'() {
    const backend = resolving()
    const failed: EngineError = { code: 'network_error', message: 'timed out' }
    for (const articleId of [19, 24]) backend.languages.set(articleId, failed)
    for (const articleId of [29, 34]) backend.languages.set(articleId, { kind: 'missing' })
    backend.languages.set(39, en)
    return backend
  },
  'listing-resolve-hold': () =>
    resolving((backend) => {
      backend.setClearance('required')
      backend.setQueueHold(needsClearance)
    }),
  'listing-resolve-rate-limit': () =>
    resolving((backend) => {
      backend.setRateLimit({ resolves: after(75) })
      backend.answerLanguage(19, ko)
    }),
  'listing-resolve-hold-both': () =>
    collecting((backend) => {
      backend.hold('loadListing')
      press(threeMore)
      press('언어 확인 (24)')
      backend.setClearance('required')
      backend.setQueueHold(needsClearance)
    }),
  /** 작품 400개를 하나에 0.05초씩 확인한다. 확인은 직접 시작한다. */
  'listing-resolve-many'() {
    const backend = collecting(undefined, 10, 10)
    const languages = [ko, ja, en, zh]
    for (const pages of [
      backend.pages.get(listings[2]!.url)!,
      ...backend.laterPages.get(listings[2]!.url)!,
    ]) {
      for (const article of pages) article.language = { kind: 'missing' }
    }
    backend.resolveLanguage = async (articleId) => {
      await new Promise((resolve) => setTimeout(resolve, 50))
      return languages[articleId % languages.length]!
    }
    return backend
  },
  // 3쪽이 붙은 주소. 여섯 쪽짜리 목록이다.
  'listing-single': () => onThirdPage(),
  'listing-single-empty'() {
    const backend = onThirdPage()
    backend.laterPages.set(listings[1]!.url, [[], []])
    return backend
  },
  'listing-range-open': () => onThirdPage(() => press('페이지 범위')),
  'listing-range-error': () =>
    onThirdPage(() => {
      press('페이지 범위')
      press('불러오기')
    }),
  'listing-range-collecting': () =>
    onThirdPage((backend) => {
      backend.hold('loadListing')
      readRange('2', '5')
    }),
  'listing-range-paused': () => onThirdPage(() => readRange('2', '6')),
  'listing-range-complete': () => onThirdPage(() => readRange('2', '4')),
  /** 쪽마다 0.3초씩 걸린다. 3쪽의 첫 작품과 셋째 작품이 2쪽에도 나온다. */
  'listing-single-live'() {
    const backend = onThirdPage(slowDown)
    const [second, third] = backend.laterPages.get(listings[1]!.url)!
    second!.splice(5, 0, third![0]!, third![2]!)
    return backend
  },
  'listing-adding'() {
    const backend = choosing(3)
    backend.hold('addListingSelection')
    backend.holdEvents()
    whenShown('#listing-item-1', () => press('작품 34개 추가'))
    return backend
  },
  'listing-add-error'() {
    const backend = choosing(3)
    backend.failNext('addListingSelection', {
      code: 'storage_error',
      message: 'database is locked',
      path: 'C:\\Users\\sample\\AppData\\Local\\hentaipaw-downloader\\state.sqlite',
    })
    whenShown('#listing-item-2', (checkbox) => {
      flushSync(() => checkbox.click())
      press('작품 35개 추가')
    })
    return backend
  },
  'summary-listing-none'() {
    const backend = choosing(1)
    whenShown('#listing-item-1', () => press('닫기'))
    return backend
  },
  // One state per summary sentence, reached by dropping a text on the window.
  'summary-none': () => dropping('nothing to see here'),
  'summary-added': () => dropping(article(1), article(2)),
  'summary-duplicates': () => dropping(running),
  'summary-added-duplicates': () => dropping(article(1), article(1), running),
  'summary-empty-drop': () => dropping(' '),
  'submit-error'() {
    const backend = dropping(article(1))
    backend.failNext('submitText', 'IPC error: backend service unreachable')
    return backend
  },
  // The overlay, held open as if a drag had stopped over the window.
  'overlay-link'() {
    whenReady(() => dispatchDrag('dragenter', article(1)))
    return filled(everyState)
  },
  'overlay-files'() {
    whenReady(() => dispatchDrag('dragenter', new File([], 'picture.png')))
    return filled(everyState)
  },
  /** Submits stay pending. */
  pending() {
    const backend = filled(everyState)
    backend.hold('submitText')
    return backend
  },
  // Settings, one state of the dialog each.
  settings: () => inSettings(() => {}),
  'settings-cbz': () => inSettingsWith('cbz'),
  'settings-both': () => inSettingsWith('folderAndCbz'),
  /** The folder picker answers, and a new path can be saved. */
  'settings-long-path'() {
    const backend = inSettings(() => {})
    backend.settings = { ...backend.settings, downloadRoot: longFolder }
    backend.folderToPick = `${longFolder}\\2026`
    return backend
  },
  'settings-loading'() {
    const backend = inSettings()
    backend.hold('getSettings')
    return backend
  },
  'settings-load-error'() {
    const backend = inSettings()
    // Twice, because StrictMode loads twice.
    for (let count = 0; count < 2; count++) {
      backend.failNext('getSettings', {
        code: 'storage_error',
        message: 'database is locked',
        path: 'C:\\Users\\sample\\AppData\\Local\\hentaipaw-downloader\\state.sqlite',
      })
    }
    return backend
  },
  'settings-retrying'() {
    const backend = inSettings()
    for (let count = 0; count < 2; count++) backend.failNext('getSettings', 'IPC error: no answer')
    whenShown('#settings-retry', (retry) => {
      backend.hold('getSettings')
      retry.click()
    })
    return backend
  },
  'settings-picking'() {
    const backend = inSettings(() => press('찾아보기...'))
    backend.hold('pickDownloadRoot')
    return backend
  },
  'settings-picker-error'() {
    const backend = inSettings(() => press('찾아보기...'))
    backend.failNext('pickDownloadRoot', 'the folder dialog could not be created')
    return backend
  },
  'settings-saving'() {
    const backend = inSettings((input) => {
      type(input, 'D:\\Comics')
      press('저장')
    })
    backend.hold('updateSettings')
    return backend
  },
  'settings-refused': () => refusing('Z:\\Archive\\HentaiPaw', 'download_root_not_writable'),
  /** The longest message, about a long path. */
  'settings-refused-long': () => refusing(longFolder, 'download_root_unavailable'),
  /** 경로 탓이 아닌 실패. 메타데이터 파일 저장만 바꿨다. */
  'settings-save-error'() {
    const backend = inSettings(() => {
      const checkbox = document.querySelector<HTMLElement>('#settings-metadata-sidecars-input')
      flushSync(() => checkbox?.click())
      press('저장')
    })
    backend.failNext('updateSettings', {
      code: 'storage_error',
      message: 'database is locked',
      path: 'C:\\Users\\sample\\AppData\\Local\\hentaipaw-downloader\\state.sqlite',
    })
    return backend
  },
  'settings-concurrency': () => inSettings(showConcurrency),
  /** 엔진이 거부한 동시 다운로드 값. */
  'settings-concurrency-refused'() {
    const backend = inSettings(() => {
      const checkbox = document.querySelector<HTMLElement>('#settings-metadata-sidecars-input')
      flushSync(() => checkbox?.click())
      press('저장')
      whenShown('#settings-concurrency-error', showConcurrency)
    })
    backend.failNext('updateSettings', {
      code: 'max_concurrent_jobs_out_of_range',
      message: 'the number of concurrent jobs is out of range',
    })
    return backend
  },
  'settings-listing': () => inSettings(showListingGroup),
  /** 엔진이 거부한 한 번에 불러올 페이지 수. */
  'settings-listing-refused'() {
    const backend = inSettings(() => {
      const checkbox = document.querySelector<HTMLElement>('#settings-metadata-sidecars-input')
      flushSync(() => checkbox?.click())
      press('저장')
      whenShown('#settings-listing-batch-pages-error', showListingGroup)
    })
    backend.failNext('updateSettings', {
      code: 'listing_batch_pages_out_of_range',
      message: 'the number of listing pages per batch is out of range',
    })
    return backend
  },
  'settings-proxy': () => inSettings(showProxy),
  /** 주소를 아직 적지 않은 프록시. */
  'settings-proxy-address': () => inSettings(() => chooseProxy('http')),
  /** 엔진이 거부한 프록시 주소. */
  'settings-proxy-refused'() {
    const backend = inSettings(() => {
      chooseProxy('socks5')
      type(document.querySelector<HTMLInputElement>('#settings-proxy-address-input')!, '127.0.0.1')
      press('저장')
    })
    backend.failNext('updateSettings', {
      code: 'proxy_port_invalid',
      message: 'the proxy port is missing or out of range',
    })
    return backend
  },
  /** 입력하는 중의 오류. 예시 경로 자리에 나온다. */
  'settings-template-error': () =>
    inSettings(() => typeTemplate('[{artist}] {unknown} ({id})')),
  /** 저장이 거부된 이름 규칙. 가장 긴 문구다. */
  'settings-template-refused': () =>
    inSettings(() => {
      typeTemplate('{artist}//{title}')
      press('저장')
    }),
  /** 앞의 예시 경로를 둔 채 다시 계산한다. */
  'settings-template-slow'() {
    const backend = inSettings()
    whenShown('#settings-output-template-preview code', () => {
      backend.hold('previewOutputPath')
      typeTemplate('{language}/{artist}/{title}')
    })
    return backend
  },
  /** 앞의 오류를 둔 채 다시 계산한다. */
  'settings-template-error-slow'() {
    const backend = inSettings(() => typeTemplate('{artist}//{title}'))
    whenShown('#settings-output-template-error', () => {
      backend.hold('previewOutputPath')
      typeTemplate('{artist}/{title}')
    })
    return backend
  },
  'settings-discard': () => inSettings(startToDiscard),
  // 설정의 완료 기록 묶음.
  'settings-history': () => inSettings(() => showHistory()),
  'settings-history-confirm': () => inSettings(() => showHistory('완료 기록 초기화')),
  'settings-history-done': () =>
    inSettings(() => showHistory('완료 기록 초기화', '완료 기록 지우기')),
  'settings-history-error'() {
    const backend = inSettings(() => showHistory('완료 기록 초기화', '완료 기록 지우기'))
    backend.failNext('resetCompletedHistory', {
      code: 'storage_error',
      message: 'database is locked',
    })
    return backend
  },
  // 보안 인증. 팝오버를 연 채로 상태마다 하나씩 둔다.
  'clearance-idle': () => inClearance('idle'),
  'clearance-required': () => inClearance('required'),
  'clearance-verifying': () => inClearance('verifying'),
  'clearance-checking': () => inClearance('checking'),
  'clearance-ready': () => inClearance('ready'),
  'clearance-failed': () =>
    inClearance('failed', {
      code: 'challenge_required',
      message: 'the site answered with a challenge again',
    }),
  'clearance-opening'() {
    const backend = inClearance('required', undefined, '인증 창 열기')
    backend.hold('openClearanceWindow')
    return backend
  },
  /** 실패 이유와 거부 이유가 함께 있는 가장 긴 팝오버. */
  'clearance-refused'() {
    const backend = inClearance(
      'failed',
      { code: 'connection_reset_exhausted', message: 'the connection was reset 12 times' },
      '인증 창 다시 열기',
    )
    backend.failNext('openClearanceWindow', {
      code: 'io_error',
      message: 'Access is denied. (os error 5)',
      path: 'C:\\Users\\sample\\AppData\\Local\\hentaipaw-downloader\\clearance',
    })
    return backend
  },
  // 대기열 보류. 배너마다 하나씩 둔다.
  'hold-clearance': () => held(needsClearance, 'required'),
  'hold-verifying': () => held(needsClearance, 'verifying'),
  'hold-checking': () => held(needsClearance, 'checking'),
  'hold-failed': () => held(needsClearance, 'failed'),
  'hold-rejected': () => held({ kind: 'clearanceRequired', rejected: true }, 'required'),
  'hold-network': () => held({ kind: 'networkBlocked' }),
  'hold-refused'() {
    const backend = held(needsClearance, 'required')
    backend.failNext('openClearanceWindow', {
      code: 'clearance_unavailable',
      message: 'clearance window is unavailable',
    })
    whenShown('#queue-hold-banner button', (action) => flushSync(() => action.click()))
    return backend
  },
  /** 인증 창을 열면 몇 초 뒤 통과하고 보류가 풀린다. */
  'hold-live'() {
    const backend = held(needsClearance, 'required')
    passSoon(backend)
    return backend
  },
  // 서버 요청 제한. 끝나면 `곧`을 잠깐 보여 준 뒤 저절로 풀린다.
  'rate-limit': () => rateLimited(75),
  'rate-limit-hours': () => rateLimited(3_900),
  /** 인증 창을 열어 보류가 풀리면 요청 제한 대기가 이어서 보인다. */
  'rate-limit-under-hold'() {
    const backend = rateLimited(125)
    backend.setQueueHold(needsClearance)
    backend.setClearance('required')
    passSoon(backend)
    return backend
  },
  /** 인증 창을 열면 몇 초 뒤 통과한다. */
  'clearance-live'() {
    const backend = filled(everyState)
    backend.setClearance('required')
    passSoon(backend)
    return backend
  },
}

const needsClearance: QueueHold = { kind: 'clearanceRequired', rejected: false }

function held(hold: QueueHold, state?: ClearanceState): MemoryBackend {
  const backend = filled(everyState)
  backend.setQueueHold(hold)
  if (state) backend.setClearance(state)
  return backend
}

/** 지금부터 `seconds`초 뒤. */
const after = (seconds: number) => new Date(Date.now() + seconds * 1_000).toISOString()

function rateLimited(seconds: number): MemoryBackend {
  const backend = filled(everyState)
  const resumeAt = after(seconds)
  const active = backend
    .snapshot()
    .jobs.filter(({ status }) => status === 'resolving' || status === 'downloading')
  backend.setRateLimit({ jobs: active.map(({ id }) => ({ jobId: id, resumeAt })) })
  setTimeout(() => backend.setRateLimit(), (seconds + 1) * 1_000)
  return backend
}

/** 인증 창을 열 때마다 몇 초 뒤 통과시킨다. */
function passSoon(backend: MemoryBackend) {
  let requests = 0
  setInterval(() => {
    if (backend.clearanceWindowRequests === requests) return
    requests = backend.clearanceWindowRequests
    setTimeout(() => backend.setClearance('checking'), 2_000)
    setTimeout(() => {
      backend.setClearance('ready')
      if (backend.snapshot().hold) backend.setQueueHold(null)
    }, 4_000)
  }, 200)
}

/** 일시정지한 작업의 버튼을 차례로 누른다. */
const controlling = (...labels: string[]) =>
  pressing(...labels.map((label) => `${label}: ${paused}`))

/** 접근 가능한 이름으로 찾은 버튼을 차례로 누른다. */
function pressing(...names: string[]): MemoryBackend {
  whenReady(() => {
    for (const name of names) {
      const button = document.querySelector<HTMLElement>(`[aria-label="${name}"]`)
      flushSync(() => button?.click())
    }
  })
  return filled(everyState)
}

/** 대부분 끝난 작업 500개. 위에서 두 개만 받는 중이다. */
function crowded(): MemoryBackend {
  const titles = ['Quiet Harbor Sketches', '봄날의 스케치북', '静かな港の画集', '雨天车站速写集', longKorean]
  const languages = [en, ko, ja, zh, ko]
  const backend = filled(
    Array.from({ length: 500 }, (_, index) => {
      const kind = index % titles.length
      const about = metadata({
        title: `${titles[kind]} ${index + 1}`,
        artists: names(`Artist ${index % 40}`),
        language: languages[kind],
      })
      if (index < 350) return { ...everyState[2], outputArchive: null, metadata: about }
      if (index < 380) return { ...everyState[0], metadata: about }
      if (index < 390) return { status: 'cancelled', metadata: about }
      if (index < 498) return { status: 'paused', metadata: about }
      return { status: 'downloading', metadata: about, progress: { completed: 0, total: 5000 } }
    }),
  )
  backend.drawCover = heavyCover
  const running = backend.snapshot().jobs.slice(-2)
  let count = 0
  setInterval(() => {
    count += 1
    running.forEach(({ id }, index) =>
      backend.updateJob(id, {
        progress: {
          completed: count % 5000,
          total: 5000,
          bytesPerSecond: (12 + index * 90 + Math.sin(count / 5) * 11) * 1024 * 1024,
        },
      }),
    )
  }, 100)
  return backend
}

/** 이미 받은 작품 `count`건을, 다른 `lines`와 함께 제출한다. */
function duplicating(count: number, ...lines: string[]): MemoryBackend {
  const ids = Array.from({ length: count }, (_, index) => index + 1)
  const backend = dropping(...ids.map(article), ...lines)
  for (const articleId of ids) {
    const output = `C:\\Users\\sample\\Downloads\\HentaiPaw\\[Studio North] Quiet Harbor (${articleId})`
    backend.history.set(articleId, {
      articleId,
      title: articleId % 4 === 2 ? longJapanese : `Quiet Harbor Sketches ${articleId}`,
      completedAt: '2026-12-28T12:30:00Z',
      outputFolder: articleId % 4 === 3 ? null : output,
      outputArchive: articleId % 4 === 1 ? `${output}.cbz` : null,
    })
  }
  return backend
}

/** 작품 40개가 나오는 목록 `count`개를 창에 놓는다. 여섯 개는 이미 받았거나 작업이 있다. */
function choosing(count: number): MemoryBackend {
  const backend = dropping(...listings.slice(0, count).map(({ url }) => url))
  listItems(backend)
  for (const articleId of [2, 3, 9, 15]) {
    backend.history.set(articleId, {
      articleId,
      title: '',
      completedAt: '2026-12-28T12:30:00Z',
      outputFolder: null,
      outputArchive: null,
    })
  }
  for (const articleId of [4, 20]) backend.addJob({ articleId, status: 'paused' })
  return backend
}

/** 작품들의 언어가 `languages`를 차례로 되풀이하는 목록을 창에 놓는다. */
function speaking(languages: Language[]): MemoryBackend {
  const backend = choosing(1)
  backend.pages.get(listings[0]!.url)!.forEach((article, index) => {
    article.language = languages[index % languages.length]!
  })
  return backend
}

/** 한국어만 보면서 모르는 작품들의 언어를 확인하고, 19와 24의 답을 기다릴 때 `then`을 한다. */
function resolving(then?: (backend: MemoryBackend) => void): MemoryBackend {
  const backend = speaking([ko, ja, en, { kind: 'missing' }, zh])
  for (const [articleId, language] of [[4, ko], [9, ja], [14, ko]] as const) {
    backend.languages.set(articleId, language)
  }
  whenShown('#listing-item-9', (chosen) => {
    press('한국어 8개')
    flushSync(() => chosen.click())
    press('언어 확인 (8)')
    // 직접 고른 9가 일본어로 밝혀지고 나면 19와 24를 기다린다.
    whenShown('#listing-item-14:checked', () =>
      setTimeout(() => then?.(backend), 100),
    )
  })
  return backend
}

const threeMore = '페이지 3개 더 불러오기'

/** `total`쪽짜리 목록을 `batch`쪽 읽은 뒤 `then`을 한다. */
function collecting(then?: (backend: MemoryBackend) => void, batch = 3, total = 5) {
  const backend = droppingPages(listings[2]!.url, batch, total)
  if (then) whenShown(`#listing-item-${40 * Math.min(batch, total)}`, () => then(backend))
  return backend
}

/** 3쪽이 붙은 주소에서 그 쪽을 읽은 뒤 `then`을 한다. 한 번에 두 쪽씩 읽는다. */
function onThirdPage(then?: (backend: MemoryBackend) => void) {
  const backend = droppingPages(listings[1]!.url, 2, 6)
  if (then) whenShown('#listing-item-81', () => then(backend))
  return backend
}

/** 쪽마다 작품 40개가 나오는 `total`쪽짜리 목록을 창에 놓는다. */
function droppingPages(url: string, batch: number, total: number) {
  const backend = dropping(url)
  listItems(backend)
  const first = backend.pages.get(url)!
  backend.laterPages.set(
    url,
    Array.from({ length: total - 1 }, (_, page) =>
      first.map((article) => ({ ...article, articleId: article.articleId + 40 * (page + 1) })),
    ),
  )
  backend.settings = { ...backend.settings, listingBatchPages: batch }
  return backend
}

/** 이제부터 목록을 읽는 데 쪽마다 0.3초씩 걸린다. */
function slowDown(backend: MemoryBackend) {
  const load = backend.loadListing.bind(backend)
  backend.loadListing = async (...request) => {
    await new Promise((resolve) => setTimeout(resolve, 300))
    return load(...request)
  }
}

function readRange(from: string, to: string) {
  press('페이지 범위')
  type(document.querySelector<HTMLInputElement>('#listing-range-start')!, from)
  type(document.querySelector<HTMLInputElement>('#listing-range-end')!, to)
  press('불러오기')
}

function listItems(backend: MemoryBackend) {
  const titles = [longKorean, longJapanese, 'Quiet Harbor Sketches', rainy, longChinese]
  const languages: Language[] = [ko, ja, en, { kind: 'missing' }, zh]
  for (const { url } of listings) {
    backend.pages.set(
      url,
      Array.from({ length: 40 }, (_, index) => ({
        articleId: index + 1,
        title: titles[index % titles.length]!,
        language: languages[index % languages.length]!,
      })),
    )
  }
}

/** 처음에는 읽지 못한다. */
function unreadable(error: EngineError): MemoryBackend {
  const backend = choosing(3)
  // StrictMode에서는 두 번 읽는다.
  for (let count = 0; count < 2; count++) backend.failNext('loadListing', error)
  return backend
}

/** 대기열이 빈 채로, 읽던 목록이 보류되었다. */
function heldListing(hold: QueueHold | null, state?: ClearanceState, error?: EngineError): MemoryBackend {
  const backend = new MemoryBackend({ listings })
  listItems(backend)
  backend.setQueueHold(hold)
  if (state) backend.setClearance(state, error)
  whenReady(() => dispatchDrag('drop', listings[0]!.url))
  return backend
}

function showConcurrency() {
  document.querySelector('[aria-labelledby="settings-group-concurrency"]')?.scrollIntoView()
}

function showListingGroup() {
  document.querySelector('[aria-labelledby="settings-group-listing"]')?.scrollIntoView()
}

function showProxy() {
  document.querySelector('[aria-labelledby="settings-group-proxy"]')?.scrollIntoView()
}

function chooseProxy(mode: ProxyMode) {
  const radio = document.querySelector<HTMLElement>(`#settings-proxy-mode-${mode}-input`)
  flushSync(() => radio?.click())
  document.querySelector('#settings-proxy-address-help')?.scrollIntoView(false)
}

/** 버튼을 차례로 누르고, 완료 기록 묶음이 보이게 내린다. */
function showHistory(...labels: string[]) {
  labels.forEach(press)
  document.querySelector('[aria-labelledby="settings-group-history"]')?.scrollIntoView(false)
}

const longFolder =
  '\\\\NAS-01\\Media\\보관함\\긴 폴더 이름을 가진 저장 위치\\한 줄에 다 들어가지 않는 경로\\a-very-long-folder-name-without-any-spaces-to-break-at\\또 하나의 긴 하위 폴더 이름\\HentaiPaw'

/** 상태를 정하고 팝오버를 연다. `action`이 있으면 그 버튼까지 누른다. */
function inClearance(
  state: ClearanceState,
  error?: EngineError,
  action?: string,
): MemoryBackend {
  const backend = filled(everyState)
  if (state !== 'idle') backend.setClearance(state, error)
  // 배지는 첫 상태를 읽기 전에도 누를 수 있으므로, 다음 프레임까지 기다린다.
  whenReady(() =>
    requestAnimationFrame(() => {
      flushSync(() =>
        document.querySelector<HTMLElement>('[aria-controls="clearance-popover"]')?.click(),
      )
      if (action) press(action)
    }),
  )
  return backend
}

/** A filled queue behind Settings. `then` runs once they have been loaded. */
function inSettings(then?: (input: HTMLInputElement) => void): MemoryBackend {
  whenReady(() => press('설정'))
  if (then) whenShown<HTMLInputElement>('#settings-download-root-input', then)
  return filled(everyState)
}

/** 저장 형식을 골라 둔 설정. 예시 경로와 저장 형식이 보이게 내려 둔다. */
function inSettingsWith(outputMode: OutputMode): MemoryBackend {
  const backend = inSettings(() =>
    document.querySelector('#settings-output-template-preview')?.scrollIntoView(),
  )
  backend.settings = { ...backend.settings, outputMode }
  return backend
}

/** Settings after a refused attempt to save `path`. */
function refusing(path: string, code: ErrorCode): MemoryBackend {
  const backend = inSettings((input) => {
    type(input, path)
    press('저장')
  })
  backend.failNext('updateSettings', {
    code,
    message: 'the download root was refused: Access is denied. (os error 5)',
    path,
  })
  return backend
}

function startToDiscard(input: HTMLInputElement) {
  type(input, 'D:\\Comics\\HentaiPaw')
  press('취소')
}

function typeTemplate(value: string) {
  type(document.querySelector<HTMLInputElement>('#settings-output-template-input')!, value)
}

/** Enters text the way React notices. */
function type(input: HTMLInputElement, value: string) {
  flushSync(() => {
    input.select()
    document.execCommand('insertText', false, value)
  })
}

function press(label: string) {
  const button = [...document.querySelectorAll('button')].find(
    ({ textContent }) => textContent === label,
  )
  flushSync(() => button?.click())
}

const article = (id: number) => `https://hentaipaw.com/articles/${id}`
const listings: { kind: ListingKind; url: string }[] = [
  { kind: 'artist', url: 'https://hentaipaw.com/artists/1234?page=2' },
  {
    kind: 'search',
    url: 'https://hentaipaw.com/articles/search?keyword=a%20very%20long%20placeholder%20keyword%20that%20does%20not%20fit%20on%20one%20line&type=title&page=3',
  },
  { kind: 'rank', url: 'https://hentaipaw.com/rank?t=week' },
]
/** Already waiting in every filled queue: the newest job of `everyState`. */
const running = article(984077 + everyState.length - 1)

/** A filled queue on which `lines` are dropped as soon as it is shown. */
function dropping(...lines: string[]): MemoryBackend {
  whenReady(() => dispatchDrag('drop', lines.join('\n')))
  return filled(everyState)
}

/** Imitates a drag event. It says nothing about what a real drag would do. */
function dispatchDrag(type: 'dragenter' | 'drop', content: string | File) {
  const dataTransfer = new DataTransfer()
  if (typeof content === 'string') dataTransfer.setData('text/plain', content)
  else dataTransfer.items.add(content)
  document.body.dispatchEvent(
    new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer }),
  )
}

const whenReady = (action: () => void) => whenShown('#article-url-input:enabled', action)

function whenShown<E extends HTMLElement>(selector: string, action: (element: E) => void) {
  const element = document.querySelector<E>(selector)
  if (element) action(element)
  else requestAnimationFrame(() => whenShown(selector, action))
}

/** Moves every running job one step on. */
function advance(backend: MemoryBackend) {
  for (const job of backend.snapshot().jobs) step(backend, job)
}

function step(backend: MemoryBackend, job: DownloadJob) {
  if (job.status !== 'resolving' && job.status !== 'downloading') return
  const total = job.progress.total ?? 40
  const completed = job.progress.completed + 1
  if (job.status === 'resolving') {
    backend.updateJob(job.id, {
      status: 'downloading',
      metadata: metadata({ title: `Placeholder Title ${job.articleId}` }),
      progress: { completed: job.progress.completed, total },
    })
  } else {
    backend.updateJob(job.id, {
      status: completed >= total ? 'completed' : 'downloading',
      progress: { completed: Math.min(completed, total), total },
    })
  }
}

const name = new URLSearchParams(location.search).get('state') ?? 'live'
const scenario = scenarios[name]
if (!scenario) throw new Error(`Unknown state. Use one of: ${Object.keys(scenarios).join(', ')}`)

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App backend={scenario()} />
  </StrictMode>,
)
