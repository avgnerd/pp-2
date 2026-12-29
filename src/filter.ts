import type { DownloadJob } from './backend'
import { creditedNames, isUnfinished } from './job'
import { text } from './text'

export const tabs = ['all', 'active', 'completed', 'failed'] as const
export type Tab = (typeof tabs)[number]

export function isInTab(tab: Tab, job: DownloadJob): boolean {
  switch (tab) {
    case 'all':
      return true
    case 'active':
      return isUnfinished(job)
    case 'completed':
    case 'failed':
      return job.status === tab
  }
}

/** 제목, 화면에 보이는 작가, 작품 번호 가운데 하나에 `query`가 들어 있는 작업들. */
export function search(jobs: DownloadJob[], query: string): DownloadJob[] {
  const wanted = query.trim().toLowerCase()
  if (!wanted) return jobs
  return jobs.filter(({ articleId, metadata }) => {
    const fields = metadata ? [metadata.title, ...creditedNames(metadata)] : []
    return [`#${articleId}`, ...fields].some((field) => field.toLowerCase().includes(wanted))
  })
}

/** 검색한 결과를 화면을 보지 않는 사용자에게 알리는 글. */
export function searchNews(jobs: DownloadJob[], tab: Tab, query: string): string {
  const everywhere = search(jobs, query)
  const count = everywhere.filter((job) => isInTab(tab, job)).length
  if (count > 0) return text['sr.searchResults'](count)
  if (everywhere.length === 0) return text['sr.searchNoResults']
  return text['sr.searchNoResultsOtherTab'](text[`queue.tab.${tab}`], everywhere.length)
}
