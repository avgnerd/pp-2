/**
 * Development only: `<App />` on the in-memory backend, without Tauri. Run
 * `npm run dev` and open `/src/preview/index.html?state=<name>` with one of the
 * names in `scenarios`. The production build starts from the root `index.html`
 * and never reaches this file.
 */
import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { App } from '../App'
import type { DownloadJob, Language } from '../backend'
import '../styles.css'
import { MemoryBackend, metadata } from '../test/memoryBackend'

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

/** Every row state, oldest first. */
const everyState: Partial<DownloadJob>[] = [
  {
    status: 'failed',
    metadata: metadata({ title: 'Broken Mirror Anthology', language: { kind: 'missing' } }),
    progress: { completed: 12, total: 45 },
    outputFolder: 'C:\\Users\\sample\\Downloads\\HentaiPaw\\984077',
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
    metadata: metadata({ title: longChinese, artists: names('示例作者'), language: zh }),
    progress: { completed: 1200, total: 1200 },
    outputFolder:
      'D:\\보관함\\긴 폴더 이름을 가진 저장 위치\\한 줄에 다 들어가지 않는 경로\\또 하나의 긴 하위 폴더 이름\\984103',
  },
  {
    status: 'downloading',
    metadata: metadata({ title: longKorean, artists: [], language: ko }),
    progress: { completed: 18, total: 45 },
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

function filled(jobs: Partial<DownloadJob>[]): MemoryBackend {
  const backend = new MemoryBackend()
  jobs.forEach((job, index) => backend.addJob({ articleId: 984077 + index, ...job }))
  return backend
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
  /** Fifty jobs, the newest of them running. */
  many() {
    const backend = filled(
      Array.from({ length: 50 }, (_, index) => everyState[index % everyState.length]!),
    )
    setInterval(() => advance(backend), 200)
    return backend
  },
  /** Submits stay pending. */
  pending() {
    const backend = filled(everyState)
    backend.hold('submitArticleUrl')
    return backend
  },
}

/** Moves the oldest unfinished job one step on. */
function advance(backend: MemoryBackend) {
  const job = backend.snapshot().jobs.find(({ status }) => status !== 'completed' && status !== 'failed')
  if (!job) return
  const total = job.progress.total ?? 40
  const completed = job.progress.completed + 1
  if (job.status === 'queued') {
    backend.updateJob(job.id, { status: 'resolving' })
  } else if (job.status === 'resolving') {
    backend.updateJob(job.id, {
      status: 'downloading',
      metadata: metadata({ title: `Placeholder Title ${job.articleId}` }),
      outputFolder: `C:\\Downloads\\${job.articleId}`,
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
