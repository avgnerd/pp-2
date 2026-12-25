import type { DownloadJob } from './backend'
import { statusText, text } from './text'

export function JobRow({ job }: { job: DownloadJob }) {
  return (
    <li role="listitem">
      {text['row.articleIdFallback'](job.articleId)} {statusText[job.status]}
    </li>
  )
}
