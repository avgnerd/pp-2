import type { Language } from './backend'
import { languageText, text } from './text'

export function LanguagePill({ language }: { language: Language }) {
  const pill =
    'pill max-w-[140px] truncate rounded-sm border border-divider bg-subtle px-1.5 text-badge text-secondary'

  if (language.kind === 'mapped') {
    return <span className={pill}>{languageText(language.code, language.name)}</span>
  }
  if (language.kind === 'unrecognized' && language.name.trim()) {
    return (
      <span
        className={pill}
        title={language.name}
        aria-label={text['row.languageUnrecognizedAria'](language.name)}
      >
        {language.name}
      </span>
    )
  }
  return (
    <span className={pill} aria-label={text['row.languageMissingAria']}>
      {text['row.languageMissing']}
    </span>
  )
}
