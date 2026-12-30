import { useCallback, useState, useSyncExternalStore } from 'react'
import { durationText } from './text'

/** 이 시간 안에 끝나는 대기는 새로 보여 주지 않는다. 곧바로 사라져 깜빡이기 때문이다. */
const SHORTEST_SHOWN = 3_000

/** 기다리는 요청들 가운데 가장 먼저 이어지는 때(Unix 밀리초). 없으면 `null`이다. */
export function earliestResume(waits: { resumeAt: string }[]): number | null {
  const times = waits.map(({ resumeAt }) => Date.parse(resumeAt)).filter(Number.isFinite)
  return times.length > 0 ? times.reduce((a, b) => Math.min(a, b)) : null
}

/** 대기를 보여 줄지. 이미 보이던 것은 끝날 때까지 둔다. */
export function isWorthShowing(resumeAt: number, shown: boolean, now: number): boolean {
  return shown || resumeAt - now > SHORTEST_SHOWN
}

/** `resumeAt` 가운데 보여 줄 것. `null`이 되면 다음 대기는 처음부터 다시 따진다. */
export function useShownWait(resumeAt: number | null): number | null {
  const [shown, setShown] = useState(false)
  const next = resumeAt !== null && isWorthShowing(resumeAt, shown, Date.now())
  if (next !== shown) setShown(next)
  return next ? resumeAt : null
}

/** `now`부터 `resumeAt`까지 남은 시간. 이미 지났으면 `null`이다. */
export function remainingText(resumeAt: number, now: number): string | null {
  const left = resumeAt - now
  return left > 0 ? durationText(Math.ceil(left / 1_000)) : null
}

/** 줄어드는 `remainingText`. 글이 바뀔 때만 다시 그린다. */
export function useRemaining(resumeAt: number): string | null {
  const subscribe = useCallback(
    (onChange: () => void) => {
      let timer: ReturnType<typeof setTimeout> | undefined
      // 아무리 먼 때라도 1초 안에 다시 보므로, 타이머가 넘치거나 시계와 어긋나지 않는다.
      function wait() {
        const left = resumeAt - Date.now()
        if (left <= 0) return
        timer = setTimeout(() => {
          onChange()
          wait()
        }, left % 1_000 || 1_000)
      }
      wait()
      return () => clearTimeout(timer)
    },
    [resumeAt],
  )
  return useSyncExternalStore(subscribe, () => remainingText(resumeAt, Date.now()))
}
