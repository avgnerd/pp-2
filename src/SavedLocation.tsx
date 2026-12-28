import type { DownloadJob } from './backend'
import { text } from './text'

/** 실제로 만든 것의 위치. 둘 다 만들었으면 이름이 같으므로 폴더 뒤에 덧붙여 알린다. */
export function SavedLocation({
  label = text['completed.savedLabel'],
  output: { outputFolder, outputArchive },
  tinted,
}: {
  label?: string
  output: Pick<DownloadJob, 'outputFolder' | 'outputArchive'>
  /** 색이 있는 바탕 위에 놓인다. */
  tinted?: boolean
}) {
  const path = outputFolder ?? outputArchive
  if (!path) return null
  return (
    <p className="relative">
      {label}{' '}
      <code
        dir="ltr"
        className={`path box-decoration-clone rounded-sm text-primary ${
          tinted ? 'bg-card px-[5px] py-px' : 'bg-subtle px-1.5 py-0.5'
        }`}
      >
        {path}
      </code>
      {outputFolder && outputArchive && (
        <>
          {' '}
          <span aria-hidden="true" title={outputArchive} className="whitespace-nowrap">
            {text['completed.bothSuffix']}
          </span>
          <span className="sr-only">{text['completed.bothSuffixSr']}</span>
        </>
      )}
    </p>
  )
}
