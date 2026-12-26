import type { SubmissionResult } from './backend'
import { text } from './text'

export interface Summary {
  text: string
  tone: 'done' | 'neutral' | 'warn'
}

/** What became of a submission, in one sentence. */
export function summarize(result: SubmissionResult): Summary {
  const added = result.added.length
  const duplicates = result.duplicates.length
  const listings = result.listings.length

  if (listings > 0) return { text: withListings(added, duplicates, listings), tone: 'warn' }
  if (added > 0 && duplicates > 0) {
    return { text: text['intake.summary.addedAndDup'](added, duplicates), tone: 'done' }
  }
  if (added > 0) return { text: text['intake.summary.added'](added), tone: 'done' }
  if (duplicates > 0) return { text: text['intake.summary.dupOnly'](duplicates), tone: 'neutral' }
  return { text: text['intake.summary.none'], tone: 'warn' }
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
export function isSettled({ added, duplicates, listings }: SubmissionResult): boolean {
  return added.length > 0 || (duplicates.length > 0 && listings.length === 0)
}
