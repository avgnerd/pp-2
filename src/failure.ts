import { type EngineError, isEngineError } from './backend'
import { text } from './text'

/** How a rejected backend call is explained to the user. */
export interface Failure {
  /** Korean, and the only part that is announced. */
  message: string
  /** English, for bug reports. */
  technicalDetail: string | null
  path: { label: string; value: string } | null
}

export function explain(reason: unknown, engineText: (error: EngineError) => string): Failure {
  if (isEngineError(reason)) {
    return {
      message: engineText(reason),
      technicalDetail: `${reason.code} · ${reason.message}`,
      path: problemPath(reason),
    }
  }
  return {
    message: text['error.ipc.unavailable'],
    technicalDetail: describe(reason),
    path: null,
  }
}

/** 오류가 가리키는 경로. 되돌리지 못한 이전 결과물이면 그 백업의 위치다. */
export function problemPath({ code, path }: EngineError): Failure['path'] {
  if (!path) return null
  const isBackup = code === 'replacement_backup_remaining'
  return { label: text[isBackup ? 'failed.backupPathLabel' : 'failed.pathLabel'], value: path }
}

/** The raw text of something thrown by the IPC layer, if it has any. */
export function describe(reason: unknown): string | null {
  if (typeof reason === 'string') return reason || null
  if (typeof reason === 'object' && reason !== null && 'message' in reason) {
    return String(reason.message) || null
  }
  return null
}
