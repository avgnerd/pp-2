/** A key that commits or cancels a Hangul syllable must not do anything else. */
export function isComposing({ isComposing, key, keyCode }: KeyboardEvent): boolean {
  return isComposing || key === 'Process' || keyCode === 229
}
