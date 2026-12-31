import { type KeyboardEvent, useLayoutEffect, useRef, useState } from 'react'
import { rowButton, rowPrimaryButton } from './buttons'
import { isComposing } from './keyboard'
import { text } from './text'
import type { PageRange } from './useListingPages'

interface Problem {
  message: string
  field: 'start' | 'end'
  /** 같은 오류라도 다시 읽게 한다. */
  id: number
}

/** 모을 쪽 범위를 정하는 한 줄. 열리면 초점을 받는다. */
export function ListingRangeForm({
  initialStart,
  disabled,
  onSubmit,
  onCancel,
}: {
  initialStart: number
  disabled: boolean
  onSubmit(range: PageRange): void
  onCancel(): void
}) {
  const [start, setStart] = useState(String(initialStart))
  const [end, setEnd] = useState('')
  const [problem, setProblem] = useState<Problem | null>(null)
  const problemCount = useRef(0)
  const startInput = useRef<HTMLInputElement>(null)
  const endInput = useRef<HTMLInputElement>(null)
  useLayoutEffect(() => {
    startInput.current!.focus()
    startInput.current!.select()
  }, [])

  function submit() {
    const found = findProblem(start.trim(), end.trim())
    if (!found) return onSubmit({ from: toPage(start), to: toPage(end) })
    problemCount.current += 1
    setProblem({ ...found, id: problemCount.current })
    const input = found.field === 'start' ? startInput : endInput
    input.current!.focus()
  }

  function submitOnEnter(event: KeyboardEvent) {
    if (event.key !== 'Enter' || isComposing(event.nativeEvent)) return
    // 초점이 버튼으로 옮겨 간 뒤에 그 버튼까지 누르지 않게 한다.
    event.preventDefault()
    // 이 줄을 연 `Enter`를 계속 누르고 있는 것일 수 있다.
    if (!event.repeat) submit()
  }

  const propsOf = (field: Problem['field']) => ({
    type: 'text',
    inputMode: 'numeric' as const,
    dir: 'ltr',
    autoComplete: 'off',
    disabled,
    'aria-invalid': problem?.field === field || undefined,
    'aria-describedby': problem?.field === field ? 'listing-range-error' : undefined,
    onKeyDown: submitOnEnter,
    className:
      'h-7 w-14 rounded-md border border-control bg-card px-2 font-mono text-meta text-primary tabular-nums placeholder:text-muted disabled:bg-disabled disabled:text-disabled-text aria-invalid:border-2 aria-invalid:border-failed-border aria-invalid:px-[7px]',
  })

  return (
    <div role="group" aria-label={text['listing.pages.rangeLabel']}>
      <div className="flex flex-wrap items-center gap-x-2 gap-y-1.5 text-secondary">
        <span className="font-medium">{text['listing.pages.rangeLabel']}</span>
        <input
          {...propsOf('start')}
          ref={startInput}
          id="listing-range-start"
          aria-label={text['listing.pages.rangeStartAria']}
          placeholder={text['listing.pages.rangeStartPlaceholder']}
          value={start}
          onChange={(event) => {
            setStart(event.target.value)
            setProblem(null)
          }}
        />
        <span aria-hidden="true" className="text-muted">
          ~
        </span>
        <input
          {...propsOf('end')}
          ref={endInput}
          id="listing-range-end"
          aria-label={text['listing.pages.rangeEndAria']}
          placeholder={text['listing.pages.rangeEndPlaceholder']}
          value={end}
          onChange={(event) => {
            setEnd(event.target.value)
            setProblem(null)
          }}
        />
        <span>{text['listing.pages.rangeUnit']}</span>
        <div className="ml-auto flex items-center gap-2">
          <button type="button" disabled={disabled} onClick={submit} className={rowPrimaryButton}>
            {text['listing.pages.rangeSubmit']}
          </button>
          <button type="button" disabled={disabled} onClick={onCancel} className={rowButton}>
            {text['listing.pages.rangeCancel']}
          </button>
        </div>
      </div>
      {problem && (
        <p
          key={problem.id}
          id="listing-range-error"
          role="alert"
          className="mt-1.5 text-failed-text"
        >
          {problem.message}
        </p>
      )}
    </div>
  )
}

/** 셸은 쪽 번호를 `u32`로 받는다. 그보다 큰 번호는 가장 큰 `u32`로 본다. */
const toPage = (value: string) => Math.min(Number(value), 0xffff_ffff)

function findProblem(start: string, end: string): Omit<Problem, 'id'> | null {
  const isPage = (value: string) => /^\d+$/.test(value) && Number(value) > 0
  const firstWrong = (isRight: (value: string) => boolean) => (isRight(start) ? 'end' : 'start')

  if (!start || !end) {
    return { message: text['listing.pages.rangeErrorEmpty'], field: firstWrong(Boolean) }
  }
  if (!isPage(start) || !isPage(end)) {
    return { message: text['listing.pages.rangeErrorInvalid'], field: firstWrong(isPage) }
  }
  // `Number`로는 아주 큰 두 수의 순서를 가릴 수 없다.
  if (BigInt(start) > BigInt(end)) {
    return { message: text['listing.pages.rangeErrorOrder'], field: 'start' }
  }
  return null
}
