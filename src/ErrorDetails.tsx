import { text } from './text'

/** The path an error is about. */
export function ProblemPath({ path }: { path: string }) {
  return (
    <p>
      {text['failed.pathLabel']} <code className="path text-primary">{path}</code>
    </p>
  )
}

/** The raw English text behind a Korean message. */
export function TechnicalDetail({ children }: { children: string }) {
  return (
    <p lang="en" className="font-mono text-tech wrap-anywhere text-muted">
      {children}
    </p>
  )
}
