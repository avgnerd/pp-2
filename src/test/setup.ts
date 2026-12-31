import '@testing-library/jest-dom/vitest'
import { cleanup } from '@testing-library/react'
import { afterEach } from 'vitest'
import { installViewport, resetViewport } from './viewport'

// jsdom has no layout to scroll.
Element.prototype.scrollIntoView = () => {}
window.ResizeObserver = class {
  observe() {}
  unobserve() {}
  disconnect() {}
}
installViewport()

afterEach(() => {
  cleanup()
  resetViewport()
})
