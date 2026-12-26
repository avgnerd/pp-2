import { useEffect, useEffectEvent, useState } from 'react'

/** What a drag seems to carry. Its content is unreadable until the drop. */
export type DragContent = 'text' | 'files'

/**
 * Makes the whole window a drop target for text and links from other programs.
 *
 * Every other drop is cancelled, since the webview would answer it by
 * navigating away from the app. The one exception is a drag within the window
 * that ends on `ownField`, such as moving selected text there.
 *
 * Returns what hovers over the window while a drop would be taken into account.
 */
export function useWindowDrop({
  accepting,
  ownField,
  onDrop,
}: {
  accepting: boolean
  /** Selector of the field that handles drags from within the window itself. */
  ownField: string
  /** Receives the dropped text, which can turn out to be empty. */
  onDrop(text: string): void
}): DragContent | null {
  const [hovering, setHovering] = useState<DragContent | null>(null)
  const dropped = useEffectEvent(onDrop)
  const isAccepting = useEffectEvent(() => accepting)

  useEffect(() => {
    let startedInside = false
    /**
     * The element entered last. The next one is entered before this one is
     * left, so leaving this one means leaving the window. Unlike a counter,
     * this survives elements that are removed under the pointer.
     */
    let entered: EventTarget | null = null

    const leftToBrowser = ({ target }: DragEvent) =>
      startedInside && target instanceof Element && target.closest(ownField) !== null

    function hover(event: DragEvent) {
      if (leftToBrowser(event) || !event.dataTransfer) return
      event.preventDefault()
      const content = startedInside ? null : contentOf(event.dataTransfer)
      event.dataTransfer.dropEffect = content === 'text' && isAccepting() ? 'copy' : 'none'
      setHovering(content)
    }

    function stopHovering() {
      entered = null
      setHovering(null)
    }

    function endDrag() {
      startedInside = false
      stopHovering()
    }

    const listeners = {
      dragstart: () => {
        startedInside = true
      },
      dragenter: (event: DragEvent) => {
        entered = event.target
        hover(event)
      },
      dragover: hover,
      dragleave: (event: DragEvent) => {
        if (event.target === entered) stopHovering()
      },
      drop: (event: DragEvent) => {
        if (!leftToBrowser(event)) {
          event.preventDefault()
          const wanted =
            !startedInside && event.dataTransfer && contentOf(event.dataTransfer) === 'text'
          if (wanted && isAccepting()) dropped(textOf(event.dataTransfer))
        }
        endDrag()
      },
      dragend: endDrag,
      // The browser does not always report the end of a drag.
      blur: endDrag,
    }
    const types = Object.keys(listeners) as (keyof typeof listeners)[]
    types.forEach((type) => window.addEventListener(type, listeners[type] as EventListener))
    return () =>
      types.forEach((type) => window.removeEventListener(type, listeners[type] as EventListener))
  }, [ownField])

  return accepting ? hovering : null
}

function contentOf({ types }: DataTransfer): DragContent | null {
  if (types.includes('text/uri-list') || types.includes('text/plain')) return 'text'
  return types.includes('Files') ? 'files' : null
}

/**
 * The dropped text, followed by the links it does not mention. Browsers put a
 * dragged link in both types. Whole words are compared, because one Article URL
 * can be the beginning of another.
 */
function textOf(transfer: DataTransfer): string {
  const plain = transfer.getData('text/plain').trim()
  const words = new Set(plain.split(/\s+/))
  const links = transfer
    .getData('text/uri-list')
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line && !line.startsWith('#') && !words.has(line))
  return [plain, ...links].filter(Boolean).join('\n')
}
