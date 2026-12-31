import { act, render, screen } from '@testing-library/react'
import userEvent, { type UserEvent } from '@testing-library/user-event'
import { App } from '../App'
import type { MemoryBackend } from './memoryBackend'

export const urlInput = () => screen.getByRole('textbox', { name: '작품·목록 URL' })
export const submitButton = () => screen.getByRole('button', { name: '다운로드' })
/** The inline outcome of the last submission, found by its close button. */
export const summary = () =>
  screen.queryByRole('button', { name: '결과 닫기' })?.parentElement ?? null
export const rows = () => screen.getAllByRole('listitem')

/**
 * Occupies both places for running jobs, so that new ones have to wait. The
 * returned function completes one of them, which lets the next job start.
 */
export function keepBusy(backend: MemoryBackend): () => void {
  const id = backend.addJob({ status: 'downloading' })
  backend.addJob({ status: 'downloading' })
  return () => backend.updateJob(id, { status: 'completed' })
}

/** Runs a backend change and lets the interface settle. */
export const settle = (change: () => void) => act(async () => change())

/**
 * Collects what a screen reader is given from now on: the text of the live
 * region after every change to it, however the change was made.
 */
export function listen(): string[] {
  const region = screen.getByRole('status')
  const heard: string[] = []
  new MutationObserver(() => heard.push(region.textContent)).observe(region, {
    childList: true,
    characterData: true,
    subtree: true,
  })
  return heard
}

/** Renders `<App />` and lets the first exchange with the backend settle. */
export async function start(backend: MemoryBackend) {
  const user = userEvent.setup()
  render(<App backend={backend} />)
  await settle(() => {})
  return user
}

/** 누른 뒤 백엔드의 응답이 화면과 알림에 반영될 때까지 기다린다. */
export async function click(user: UserEvent, target: Element) {
  await user.click(target)
  await settle(() => {})
}
/** `click`처럼 기다리는 키 입력. */
export async function type(user: UserEvent, keys: string) {
  await user.keyboard(keys)
  await settle(() => {})
}

export const settingsButton = () => screen.getByRole('button', { name: '설정' })
export const settingsDialog = () => screen.queryByRole('dialog', { name: '설정' })
export const rootInput = () => screen.getByRole('textbox', { name: '저장 폴더' })
export const templateInput = () =>
  screen.getByRole<HTMLInputElement>('textbox', { name: '저장 경로 이름 규칙' })
export const sidecarsCheckbox = () =>
  screen.getByRole('checkbox', { name: '메타데이터 파일 저장' })
export const limitSelect = (name: string) => screen.getByRole<HTMLSelectElement>('combobox', { name })
export const modeRadio = (name: string) => screen.getByRole('radio', { name })
/** 이름이 같은 버튼이 여럿이면 `at`번째(0부터)를 찾는다. */
export const button = (name: string, at?: number) =>
  at === undefined
    ? screen.getByRole('button', { name })
    : screen.getAllByRole('button', { name })[at]!

/** Starts the app and opens Settings. */
export async function startInSettings(backend: MemoryBackend) {
  const user = await start(backend)
  await user.click(settingsButton())
  return user
}

/** 헤더의 배지. 팝오버를 연다. */
export const badge = () => {
  const found = document.querySelector<HTMLElement>('[aria-controls="clearance-popover"]')
  if (!found) throw new Error('보안 인증 배지가 없다')
  return found
}
export const popover = () => document.getElementById('clearance-popover')
