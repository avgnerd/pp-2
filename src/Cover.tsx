import { memo, useEffect, useRef, useState, useSyncExternalStore } from 'react'
import type { Covers } from './covers'

/**
 * 작품의 표지. 없으면 이유와 관계없이 같은 대체 그림이다. 진행률이 바뀔 때마다 다시
 * 그리지 않도록 작업 전체를 받지 않는다.
 */
export const Cover = memo(function Cover({
  covers,
  articleId,
  known,
  faded,
}: {
  covers: Covers
  articleId: number
  /** 작품 정보를 읽었다. 그 전에는 표지를 받을 수 없다. */
  known: boolean
  faded: boolean
}) {
  const box = useRef<HTMLDivElement>(null)
  const kept = useSyncExternalStore(covers.subscribe, () => covers.get(articleId))
  const cover = known ? kept : undefined
  // 처음부터 있던 표지는 나타나는 효과 없이 바로 보여 준다.
  const [awaited] = useState(cover === undefined)
  useEffect(
    () => (known ? covers.watch(box.current!, articleId) : undefined),
    [covers, articleId, known],
  )

  return (
    <div
      ref={box}
      aria-hidden="true"
      className="job-cover flex h-[68px] w-12 shrink-0 items-center justify-center overflow-hidden rounded-sm border border-divider bg-subtle"
    >
      {cover === undefined ? (
        <svg
          aria-hidden="true"
          focusable="false"
          width={20}
          height={20}
          viewBox="0 0 20 20"
          fill="none"
          stroke="currentColor"
          strokeWidth={1.5}
          strokeLinecap="round"
          strokeLinejoin="round"
          className="text-control"
        >
          <rect x="2.75" y="2.75" width="14.5" height="14.5" rx="2" />
          <circle cx="7" cy="7" r="1.5" />
          <path d="m3 14.5 4-4 3 3 3-3.5 4 4" />
        </svg>
      ) : (
        <img
          src={cover}
          alt=""
          width={48}
          height={68}
          decoding="async"
          draggable={false}
          onError={() => covers.discard(articleId)}
          className={`h-full w-full object-cover object-center ${awaited ? 'awaited' : ''} ${
            faded ? 'opacity-60' : ''
          }`}
        />
      )}
    </div>
  )
})
