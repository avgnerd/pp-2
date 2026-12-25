const button =
  'inline-flex shrink-0 items-center justify-center gap-2 rounded-md font-medium whitespace-nowrap transition-colors duration-(--duration-fast) disabled:pointer-events-none disabled:bg-disabled disabled:text-disabled-text'
const fullSize = 'h-9 px-4 text-body'
const secondary = `${button} border border-control bg-card text-primary hover:bg-hover disabled:border-divider`

export const primaryButton = `${button} ${fullSize} bg-accent text-accent-text hover:bg-accent-hover`
export const secondaryButton = `${secondary} ${fullSize}`
/** For an answer that loses something. */
export const dangerButton = `${button} ${fullSize} border border-failed-border bg-failed text-failed-text hover:bg-danger-hover`
/** Leaves room for the focus ring inside the header bar. */
export const headerButton = `${secondary} h-7 min-w-[56px] px-3 text-meta`
