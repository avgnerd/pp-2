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

/** What became of a submission, in one sentence. */
export function summarize({ added, duplicates, downloaded, listings }: Tally): Summary {
  const skipped = duplicates + downloaded
  if (listings > 0) return { text: withListings(added, skipped, listings), tone: 'warn' }
  if (added > 0 && skipped > 0) {
    return { text: text['intake.summary.addedAndDup'](added, skipped), tone: 'done' }
  }
  if (added > 0) return { text: text['intake.summary.added'](added), tone: 'done' }
  if (skipped > 0) return { text: onlySkipped(duplicates, downloaded), tone: 'neutral' }
  return { text: text['intake.summary.none'], tone: 'warn' }
}

function onlySkipped(duplicates: number, downloaded: number): string {
  if (downloaded === 0) return text['intake.summary.dupOnly'](duplicates)
  if (duplicates === 0) return text['intake.summary.completedSkippedOnly'](downloaded)
  return text['intake.summary.mixedDupOnly'](duplicates + downloaded)
}

function withListings(added: number, duplicates: number, listings: number): string {
  if (added > 0 && duplicates > 0) {
    return text['intake.summary.all'](added, duplicates, listings)
  }
  if (added > 0) return text['intake.summary.addedAndListings'](added, listings)
  if (duplicates > 0) return text['intake.summary.dupAndListings'](duplicates, listings)
  return text['intake.summary.listingsOnly'](listings)
}

/** Whether nothing in the text is left for the user to correct or keep. */
export function isSettled({ added, duplicates, downloaded, listings }: Tally): boolean {
  return added > 0 || (duplicates + downloaded > 0 && listings === 0)
}
