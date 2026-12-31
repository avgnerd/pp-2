import { useEffect, useEffectEvent, useState } from 'react'
import type { BackendAdapter, Language } from './backend'
import { explain } from './failure'
import { languageErrorText } from './text'

/** 한꺼번에 보내는 요청의 수. 엔진이 동시에 보내는 만큼이라, 취소할 것이 쌓이지 않는다. */
const REQUESTS = 2

/**
 * 작품의 문서에서 언어를 알아본 결과. `resolving`은 차례를 기다리는 것도 들어가고,
 * `none`은 문서에도 언어가 없다는 뜻이다. `failed`의 `message`는 알릴 이유가 없으면 비어 있다.
 */
export type Lookup =
  | { kind: 'resolving' | 'none' }
  | { kind: 'found'; language: Language }
  | { kind: 'failed'; message: string }

/** 작품들의 언어를 문서에서 알아본다. `start`를 부른 때의 작품만 준 순서대로 알아본다. */
export function useLanguageLookups(
  backend: BackendAdapter,
  {
    onAnswered,
    onFinished,
  }: {
    /** `show`를 불러야 결과가 `lookups`에 들어간다. */
    onAnswered(articleId: number, lookup: Lookup, show: () => void): void
    /** 취소하지 않고 모두 알아보았다. */
    onFinished(found: number, missed: number): void
  },
) {
  const [lookups, setLookups] = useState<ReadonlyMap<number, Lookup>>(new Map())
  /** 지금 알아보는 작품들. */
  const [run, setRun] = useState<number[] | null>(null)
  /** 아직 답이 오지 않은 요청들. */
  const [requests, setRequests] = useState<ReadonlySet<string>>(new Set())

  const answered = useEffectEvent(onAnswered)
  const finished = useEffectEvent(onFinished)
  useEffect(() => {
    if (!run) return
    const waiting = [...run]
    const sent = new Set<string>()
    let found = 0

    function sendNext() {
      while (sent.size < REQUESTS && waiting.length > 0) void send(waiting.shift()!)
    }

    async function send(articleId: number) {
      const requestId = crypto.randomUUID()
      sent.add(requestId)
      const lookup = await backend.resolveLanguage(articleId, requestId).then(
        toLookup,
        (reason): Lookup => ({
          kind: 'failed',
          message: explain(reason, languageErrorText).message,
        }),
      )
      // 그만둔 뒤에 늦게 온 답이다.
      if (!sent.delete(requestId)) return
      if (lookup.kind === 'found') found += 1
      sendNext()
      const isLast = sent.size === 0
      answered(articleId, lookup, () => {
        setLookups((now) => new Map(now).set(articleId, lookup))
        setRequests(new Set(sent))
        if (isLast) setRun(null)
      })
      if (isLast) finished(found, run!.length - found)
    }

    sendNext()
    setRequests(new Set(sent))
    return () => {
      const left = [...sent]
      sent.clear()
      waiting.length = 0
      // 취소에 실패해도 늦게 온 답은 버린다.
      for (const requestId of left) backend.cancelResolveLanguage(requestId).catch(() => {})
    }
  }, [backend, run])

  return {
    lookups,
    requests,
    resolving: run !== null,
    start(articleIds: number[]) {
      setRun(articleIds)
      setLookups((now) => {
        const next = new Map(now)
        for (const articleId of articleIds) next.set(articleId, { kind: 'resolving' })
        return next
      })
    },
    /** 그만두고, 알아낸 수와 알아보지 못한 채 남은 수를 돌려준다. */
    cancel() {
      const kinds = (run ?? []).map((articleId) => lookups.get(articleId)!.kind)
      setRun(null)
      setLookups((now) => new Map([...now].filter(([, { kind }]) => kind !== 'resolving')))
      return {
        found: kinds.filter((kind) => kind === 'found').length,
        left: kinds.filter((kind) => kind === 'resolving').length,
      }
    },
  }
}

function toLookup(language: Language): Lookup {
  const isKnown =
    language.kind === 'mapped' || (language.kind === 'unrecognized' && language.name.trim() !== '')
  return isKnown ? { kind: 'found', language } : { kind: 'none' }
}
