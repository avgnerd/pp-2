/** A key that commits or cancels a Hangul syllable must not do anything else. */
export function isComposing({ isComposing, key, keyCode }: KeyboardEvent): boolean {
  return isComposing || key === 'Process' || keyCode === 229
}

/** `Ctrl+L`: 입력란으로 간다. */
export function isJumpToInput(event: KeyboardEvent): boolean {
  const { ctrlKey, altKey, shiftKey, metaKey, key } = event
  return ctrlKey && !altKey && !shiftKey && !metaKey && key.toLowerCase() === 'l'
}
