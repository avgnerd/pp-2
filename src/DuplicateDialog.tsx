import { useLayoutEffect, useRef, useState } from 'react'
import type { DownloadedArticle } from './backend'
import { primaryButton, secondaryButton } from './buttons'
import { Dialog } from './Dialog'
import { FailureCallout } from './ErrorDetails'
import { explain, type Failure } from './failure'
import { SavedLocation } from './SavedLocation'
import { storageErrorText, text } from './text'
import type { DuplicateQuestion } from './useIntake'

/** 이미 받은 작품을 건너뛸지 다시 받을지 묻는다. 닫으면 건너뛴다. */
export function DuplicateDialog({ question }: { question: DuplicateQuestion }) {
  const { articles, added, skip, redownload } = question
  const [forcing, setForcing] = useState(false)
  const [failure, setFailure] = useState<Failure | null>(null)
  const failureCount = useRef(0)
  const skipButton = useRef<HTMLButtonElement>(null)
  useLayoutEffect(() => skipButton.current!.focus(), [])
  const single = articles.length === 1

  function dismiss() {
    if (!forcing) skip()
  }

  async function force() {
    setForcing(true)
    setFailure(null)
    try {
      await redownload()
    } catch (reason) {
      failureCount.current += 1
      setFailure(explain(reason, (error) => storageErrorText('duplicate', error)))
      setForcing(false)
    }
  }

  return (
    <Dialog
      id="duplicate-dialog"
      title={
        single ? text['duplicate.titleSingle'] : text['duplicate.titleMultiple'](articles.length)
      }
      describedBy="duplicate-dialog-desc"
      closeLabel={text['duplicate.closeAria']}
      closeDisabled={forcing}
      onClose={dismiss}
    >
      <div className="min-h-0 flex-1 overflow-y-auto p-4">
        {added > 0 && (
          <p className="summary mb-3 rounded-sm bg-done px-2.5 py-1.5 text-meta font-medium text-done-text">
            {text['duplicate.addedNotice'](added)}
          </p>
        )}
        <div id="duplicate-dialog-desc" className="space-y-2 text-meta text-secondary">
          <p>{text['duplicate.replaceInfo']}</p>
          <p>{text['duplicate.replaceScope']}</p>
        </div>
        <div className="mt-3 rounded-md border border-divider bg-subtle">
          {single ? (
            <div className="p-3">
              <Downloaded article={articles[0]!} titleClass="line-clamp-2" />
            </div>
          ) : (
            <ul
              role="list"
              aria-label={text['duplicate.listAriaLabel']}
              className="divide-y divide-divider"
            >
              {articles.map((article) => (
                <li key={article.articleId} className="px-3 py-2.5">
                  <Downloaded article={article} titleClass="truncate" />
                </li>
              ))}
            </ul>
          )}
        </div>
        {failure && (
          <div className="mt-3">
            <FailureCallout
              id="duplicate-confirm-error"
              failure={failure}
              alertId={failureCount.current}
            />
          </div>
        )}
      </div>
      <footer className="flex shrink-0 items-center justify-end gap-2 border-t border-divider bg-subtle px-4 py-3">
        <button
          ref={skipButton}
          type="button"
          disabled={forcing}
          onClick={dismiss}
          className={`${secondaryButton} min-w-[88px]`}
        >
          {text['duplicate.skip']}
        </button>
        <button
          type="button"
          aria-disabled={forcing || undefined}
          aria-busy={forcing || undefined}
          onClick={forcing ? undefined : force}
          className={`${primaryButton} min-w-[112px]`}
        >
          {forcing && <span aria-hidden="true" className="spinner" />}
          {forcing
            ? text['duplicate.forcing']
            : text[single ? 'duplicate.forceSingle' : 'duplicate.forceMultiple']}
        </button>
      </footer>
    </Dialog>
  )
}

function Downloaded({ article, titleClass }: { article: DownloadedArticle; titleClass: string }) {
  const title = article.title.trim() || text['row.articleIdFallback'](article.articleId)
  return (
    <div className="space-y-0.5 text-meta text-secondary">
      <div className="flex items-baseline gap-3">
        <p
          dir="auto"
          title={title}
          className={`site-text min-w-0 flex-1 text-row-title text-primary ${titleClass}`}
        >
          {title}
        </p>
        <span className="shrink-0 text-muted">#{article.articleId}</span>
      </div>
      <p>
        {text['duplicate.completedAtLabel']} {localTime(article.completedAt)}
      </p>
      {article.outputFolder || article.outputArchive ? (
        <SavedLocation label={text['duplicate.lastLocationLabel']} output={article} tinted />
      ) : (
        <p>
          {text['duplicate.lastLocationLabel']}{' '}
          <span className="text-muted">{text['duplicate.noLocation']}</span>
        </p>
      )}
    </div>
  )
}

const timeFormat = new Intl.DateTimeFormat('ko-KR', {
  year: 'numeric',
  month: 'numeric',
  day: 'numeric',
  hour: '2-digit',
  minute: '2-digit',
  hourCycle: 'h23',
})

/** 사용자가 있는 곳의 시각. 읽을 수 없는 값은 그대로 보여 준다. */
function localTime(rfc3339: string): string {
  const time = new Date(rfc3339)
  return Number.isNaN(time.getTime()) ? rfc3339 : timeFormat.format(time)
}
