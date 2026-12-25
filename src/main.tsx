import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import { App } from './App'
import './styles.css'
import { tauriBackend } from './tauriBackend'

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <App backend={tauriBackend} />
  </StrictMode>,
)
