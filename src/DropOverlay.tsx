import { text } from './text'
import type { DragContent } from './useWindowDrop'

/**
 * Covers the window while something is dragged over it. Pointer only, so
 * screen readers are left alone, and the drag passes through to the window.
 */
export function DropOverlay({ content }: { content: DragContent }) {
  const supported = content === 'text'
  return (
    <div
      aria-hidden="true"
      className="drop-overlay pointer-events-none fixed inset-0 z-50 flex items-center justify-center bg-drop-scrim p-6"
    >
      <div
        className={`drop-frame absolute inset-2 rounded-lg border-2 border-dashed ${supported ? 'border-accent' : 'unsupported border-failed-border'}`}
      />
      <div className="drop-card relative max-w-[380px] rounded-lg border border-divider bg-card px-6 py-5 text-center">
        <p className={`text-row-title ${supported ? 'text-primary' : 'text-failed-text'}`}>
          {supported ? text['drop.validTitle'] : text['drop.unsupportedTitle']}
        </p>
        <p className="mt-1 text-balance text-meta text-secondary">
          {supported ? text['drop.validBody'] : text['drop.unsupportedBody']}
        </p>
      </div>
    </div>
  )
}
