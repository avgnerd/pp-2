import { type RefObject, useEffectEvent, useLayoutEffect } from 'react'

/** 요소가 초점을 안에 둔 채 제거되면, 제거되기 직전에 `onLost`를 부른다. */
export function useFocusLoss(element: RefObject<HTMLElement | null>, onLost: () => void) {
  const lost = useEffectEvent(onLost)
  useLayoutEffect(() => {
    const removed = element.current!
    return () => {
      if (removed.contains(document.activeElement)) lost()
    }
  }, [element])
}
