/** `aria-disabled`는 초점을 지켜야 하는 버튼이 `disabled` 대신 쓴다. */
const button =
  'inline-flex shrink-0 items-center justify-center gap-2 rounded-md font-medium whitespace-nowrap transition-colors duration-(--duration-fast) disabled:pointer-events-none disabled:bg-disabled disabled:text-disabled-text aria-disabled:cursor-default aria-disabled:bg-disabled aria-disabled:text-disabled-text aria-disabled:hover:bg-disabled'
const fullSize = 'h-9 px-4 text-body'
const compactSize = 'h-8 px-3 text-meta'
const rowSize = 'h-7 px-2.5 text-meta'
const secondary = `${button} border border-control bg-card text-primary hover:bg-hover disabled:border-divider`

const primary = `${button} bg-accent text-accent-text hover:bg-accent-hover`

export const primaryButton = `${primary} ${fullSize}`
export const secondaryButton = `${secondary} ${fullSize}`
/** 팝오버처럼 좁은 곳에 쓴다. */
export const compactPrimaryButton = `${primary} ${compactSize}`
export const compactSecondaryButton = `${secondary} ${compactSize}`
/** 작업 행 안에 놓이는 버튼. */
export const rowButton = `${secondary} ${rowSize}`
/** `rowButton` 옆에 놓이는 주요 버튼. */
export const rowPrimaryButton = `${primary} h-7 px-3 text-meta`

const accent = `${button} border border-accent bg-active text-active-text hover:bg-active-hover disabled:border-divider`
/** 완료된 행에서 가장 자주 쓰는 동작. */
export const rowAccentButton = `${accent} ${rowSize}`
const chipSize = 'h-[26px] px-2.5 text-meta'
/** 여럿을 켜고 끄는 작은 버튼. */
export const chipButton = `${secondary} ${chipSize}`
/** 켜진 `chipButton`. */
export const chipOnButton = `${accent} font-semibold ${chipSize}`
/** 방금 한 일이 되었음을 버튼 자리에서 보여 준다. */
export const rowDoneButton = `${button} border border-done-border bg-done text-done-text hover:bg-done-hover disabled:border-divider ${rowSize}`

/** For an answer that loses something. */
const danger = `${button} border border-failed-border bg-failed text-failed-text hover:bg-danger-hover`
export const dangerButton = `${danger} ${fullSize}`
export const rowDangerButton = `${danger} ${rowSize}`
/** Leaves room for the focus ring inside the header bar. */
export const headerButton = `${secondary} h-7 min-w-[56px] px-3 text-meta`
