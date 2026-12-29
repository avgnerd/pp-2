import type { DownloadJob, EngineSnapshot, ProgressUpdate } from './backend'

/**
 * Answers and events travel separately, so either can overtake the other. 바뀌지
 * 않은 작업은 `current`의 객체를 그대로 써서, 그 행을 다시 그리지 않게 한다.
 */
export function newer(current: EngineSnapshot, incoming: EngineSnapshot): EngineSnapshot {
  if (incoming.revision <= current.revision) return current
  const known = new Map(current.jobs.map((job) => [job.id, job]))
  const jobs = incoming.jobs.map((job) => {
    const before = known.get(job.id)
    return before && isSame(before, job) ? before : job
  })
  return { ...incoming, jobs }
}

/** `snapshot`에 `update`를 반영한 것. 그사이 없어진 작업은 되살리지 않는다. */
export function withProgress(snapshot: EngineSnapshot, update: ProgressUpdate): EngineSnapshot {
  const changed = new Map(update.jobs.map(({ id, progress }) => [id, progress]))
  const jobs = snapshot.jobs.map((job): DownloadJob => {
    const progress = changed.get(job.id)
    return progress ? { ...job, progress } : job
  })
  return { ...snapshot, revision: update.revision, jobs }
}

/** JSON으로 온 두 값이 같은지. */
function isSame(a: unknown, b: unknown): boolean {
  if (a === b) return true
  if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return false
  const entries = Object.entries(a)
  return (
    entries.length === Object.keys(b).length &&
    entries.every(([key, value]) => isSame(value, (b as Record<string, unknown>)[key]))
  )
}
