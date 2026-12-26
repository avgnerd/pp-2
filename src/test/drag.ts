import { act, createEvent, fireEvent } from '@testing-library/react'

/**
 * What a drag carries, by type. As in a browser, the types are always visible,
 * but the content only during the drop.
 */
export function dragOf(data: Record<string, string | undefined>) {
  let dropped = false
  return {
    types: Object.keys(data),
    dropEffect: 'none',
    getData: (type: string) => (dropped ? (data[type] ?? '') : ''),
    release: () => {
      dropped = true
    },
  }
}
type Drag = ReturnType<typeof dragOf>

export const linkDrag = (url: string) => dragOf({ 'text/uri-list': url, 'text/plain': url })
export const fileDrag = () => dragOf({ Files: '' })

type Step = 'dragStart' | 'dragEnter' | 'dragOver' | 'dragLeave' | 'drop' | 'dragEnd'

/**
 * Sends one drag event, and tells whether the interface took it over from the
 * browser. jsdom has no drag-and-drop rules of its own: a drop arrives here even
 * where a browser would have refused it because of the `dropEffect`.
 */
export async function send(step: Step, target: Element, drag: Drag): Promise<boolean> {
  if (step === 'drop') drag.release()
  const event = createEvent[step](target, { dataTransfer: drag })
  await act(async () => fireEvent(target, event))
  return event.defaultPrevented
}

/** Moves a drag from outside the window onto `target`. */
export async function dragOnto(target: Element, drag: Drag): Promise<boolean> {
  drag.dropEffect = 'none'
  await send('dragEnter', target, drag)
  return send('dragOver', target, drag)
}
