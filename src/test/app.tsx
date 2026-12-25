import { act, render, screen } from '@testing-library/react'
import userEvent from '@testing-library/user-event'
import { App } from '../App'
import type { MemoryBackend } from './memoryBackend'

export const urlInput = () => screen.getByRole('textbox', { name: '작품 URL' })
export const submitButton = () => screen.getByRole('button', { name: '다운로드' })
export const rows = () => screen.getAllByRole('listitem')

/** Runs a backend change and lets the interface settle. */
export const settle = (change: () => void) => act(async () => change())

/** Renders `<App />` and lets the first exchange with the backend settle. */
export async function start(backend: MemoryBackend) {
  const user = userEvent.setup()
  render(<App backend={backend} />)
  await settle(() => {})
  return user
}
