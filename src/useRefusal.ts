import { useLayoutEffect, useRef, useState } from 'react'
import type { Failure } from './failure'

/** 거부된 명령. `alertId`는 `FailureCallout`에 넘기는 값이다. */
export interface Refusal {
  failure: Failure
  alertId: number | undefined
}

/** 메인 창에서 보낸 명령이 거부된 이유 하나를 보여 준다. */
export function useRefusal(
  /** 대화상자가 열려 있어, 메인 창의 `alert`는 읽히지 않는다. */
  covered: boolean,
  /** `alert` 대신 알린다. */
  tell: (message: string) => void,
) {
  const [refusal, setRefusal] = useState<Refusal | null>(null)
  const count = useRef(0)
  // 응답이 왔을 때 무엇이 열려 있는지 알아야 한다. 행이 가려져 없어졌어도 읽히지 않는다.
  const isUnheard = useRef(covered)
  useLayoutEffect(() => {
    isUnheard.current = covered
    return () => {
      isUnheard.current = true
    }
  }, [covered])

  return {
    refusal,
    /** `spoken`은 `alert` 대신 알릴 때의 글이다. */
    refuse(failure: Failure, spoken: string) {
      count.current += 1
      if (isUnheard.current) tell(spoken)
      setRefusal({ failure, alertId: isUnheard.current ? undefined : count.current })
    },
    dismissRefusal: () => setRefusal(null),
  }
}
