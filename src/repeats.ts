import { type KeyboardEvent, type MouseEvent, useRef } from 'react'

/**
 * 한 번 누른 것이 화면이 바뀐 뒤의 다른 버튼까지 누르지 않게 한다. 누르고 있는
 * `Enter`는 버튼을 누르지 못하고, 더블 클릭의 두 번째 클릭은 첫 번째와 같은 것
 * 위에서만 통한다. 행이 사라지거나 대화상자가 열리면 같은 자리에 다른 것이 온다.
 */
export function useRepeatGuard() {
  const clicked = useRef<Element | null>(null)
  const buttonAt = (target: EventTarget) => (target as Element).closest('button')

  return {
    onKeyDownCapture(event: KeyboardEvent) {
      if (event.repeat && event.key === 'Enter' && buttonAt(event.target)) event.preventDefault()
    },
    onClickCapture(event: MouseEvent) {
      const target = buttonAt(event.target)
      if (event.detail > 1 && target !== clicked.current) {
        event.preventDefault()
        event.stopPropagation()
      } else clicked.current = target
    },
  }
}
