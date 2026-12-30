import type { SubmissionResult } from './backend'
import { text } from './text'

export interface Summary {
  text: string
  tone: 'done' | 'neutral' | 'warn'
}

/** 제출한 것이 각각 몇 건씩 어떻게 되었는지. */
export interface Tally {
  added: number
  duplicates: number
  /** 이미 받은 적이 있어 건너뛴 것. */
  downloaded: number
  listings: number
}

export function tally(result: SubmissionResult): Tally {
  return {
    added: result.added.length,
    duplicates: result.duplicates.length,
    downloaded: result.alreadyDownloaded.length,
    listings: result.listings.length,
  }
}

/** `tally`가 아직 답을 기다리는 것까지 셌는지. 사용자가 고른 뒤에야 결과를 알 수 있다. */
export function needsAnswer({ downloaded, listings }: Tally): boolean {
  return downloaded > 0 || listings > 0
}

/** `before`의 제출에서 고른 것을 더 추가한 뒤의 결과. */
export function plus(before: Tally, { added, duplicates, downloaded }: Tally): Tally {
  return {
    added: before.added + added,
    duplicates: before.duplicates + duplicates,
    downloaded: before.downloaded + downloaded,
    listings: before.listings,
  }
}

/** What became of a submission, in one sentence. */
export function summarize({ added, duplicates, downloaded, listings }: Tally): Summary {
  const skipped = duplicates + downloaded
  if (added > 0 && skipped > 0) {
    return { text: text['intake.summary.addedAndDup'](added, skipped), tone: 'done' }
  }
  if (added > 0) return { text: text['intake.summary.added'](added), tone: 'done' }
  if (skipped > 0) return { text: onlySkipped(duplicates, downloaded), tone: 'neutral' }
  if (listings > 0) return { text: text['intake.summary.listingNoneAdded'], tone: 'neutral' }
  return { text: text['intake.summary.none'], tone: 'warn' }
}

function onlySkipped(duplicates: number, downloaded: number): string {
  if (downloaded === 0) return text['intake.summary.dupOnly'](duplicates)
  if (duplicates === 0) return text['intake.summary.completedSkippedOnly'](downloaded)
  return text['intake.summary.mixedDupOnly'](duplicates + downloaded)
}

/** 제출한 글에서 작품이나 목록을 하나라도 찾았는지. */
export function foundAnything({ added, duplicates, downloaded, listings }: Tally): boolean {
  return added + duplicates + downloaded + listings > 0
}
