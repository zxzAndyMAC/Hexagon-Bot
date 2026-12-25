// Compact 28px D37 floating selection capsule inside CM6 editor (UX §4.4).
// Offers 2 focused AI-Native actions: Quote to Chat (⇧⌘L) and Ask AI to Explain / Modify.
import { useTranslation } from 'react-i18next'
import { MessageSquareQuote, Sparkles } from 'lucide-react'
import { bindingFor, formatBinding } from '@/keymap'

export interface IdeSelectionPillProps {
  visible: boolean
  left: number
  top: number
  onQuoteToChat: () => void
  onAskAi: () => void
}

export function IdeSelectionPill({
  visible,
  left,
  top,
  onQuoteToChat,
  onAskAi,
}: IdeSelectionPillProps) {
  const { t } = useTranslation()
  if (!visible) return null

  return (
    <div
      data-slot="ide-selection-pill"
      role="toolbar"
      aria-label={t('ide.askAi')}
      style={{ left: `${Math.max(8, Math.round(left))}px`, top: `${Math.max(8, Math.round(top))}px` }}
      onMouseDown={(e) => e.preventDefault()}
      className="absolute z-20 inline-flex h-7 items-center gap-1 rounded-[var(--r-pill)] bg-surface px-1.5 text-[11.5px] text-ink shadow-[var(--shadow-raised)] ring-1 ring-line-strong"
    >
      <button
        type="button"
        data-ide-pill-quote
        onMouseDown={(e) => e.preventDefault()}
        onClick={onQuoteToChat}
        className="hx-focus inline-flex h-5 min-w-0 cursor-pointer items-center gap-1 rounded-[var(--r-pill)] px-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink"
      >
        <MessageSquareQuote className="size-3 shrink-0" aria-hidden="true" />
        <span className="truncate">{t('ide.quoteSelection')}</span>
        <span className="font-mono text-[10px] text-ink-3">{formatBinding(bindingFor('ideSendSelectionToAi'))}</span>
      </button>

      <span aria-hidden="true" className="h-3.5 w-px bg-line-soft" />

      <button
        type="button"
        data-ide-pill-ask-ai
        onMouseDown={(e) => e.preventDefault()}
        onClick={onAskAi}
        className="hx-focus inline-flex h-5 min-w-0 cursor-pointer items-center gap-1 rounded-[var(--r-pill)] px-2 font-medium text-ink transition-colors hover:bg-hover-2"
      >
        <Sparkles className="size-3 shrink-0 text-ink-2" aria-hidden="true" />
        <span className="truncate">{t('ide.askAi')}</span>
      </button>
    </div>
  )
}
