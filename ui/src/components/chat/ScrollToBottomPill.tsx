// §1.3 Scroll-to-Bottom Floating Pill (shown when scrolled >48px away from bottom).
// Centered 12px above Composer/QueueBar, h-[30px], rounded-full bg-surface shadow-overlay ring-1 ring-line.
// Streaming new text -> 6px bg-accent-strong pulse dot + localized "New reply ↓"; otherwise ArrowDown.
import { useTranslation } from 'react-i18next'
import { ArrowDown } from 'lucide-react'

export function ScrollToBottomPill({
  visible,
  hasNewContent,
  isStreaming,
  onClick,
}: {
  visible: boolean
  hasNewContent: boolean
  isStreaming: boolean
  onClick: () => void
}) {
  const { t } = useTranslation()
  if (!visible) return null

  const showNewBadge = hasNewContent || isStreaming

  return (
    <div
      data-slot="scroll-to-bottom-dock"
      className="pointer-events-none absolute -top-[42px] right-6 left-6 z-10 mx-auto flex justify-end"
      style={{ maxWidth: 'var(--col-w)' }}
    >
      <button
        type="button"
        data-slot="scroll-to-bottom-pill"
        data-has-new-content={showNewBadge ? 'true' : 'false'}
        aria-label={showNewBadge ? t('chat.scrollToLatest') : t('chat.scrollToBottom')}
        title={showNewBadge ? t('chat.scrollToLatest') : t('chat.scrollToBottom')}
        onClick={onClick}
        className="hx-focus hx-press animate-hx-jumpin pointer-events-auto inline-flex h-[30px] cursor-pointer items-center gap-1.5 rounded-full bg-surface px-3 text-[12px] font-medium text-ink shadow-[var(--shadow-overlay)] ring-1 ring-line transition-colors hover:bg-hover"
      >
        {showNewBadge && (
          <span
            data-scroll-pill-live-dot
            aria-hidden="true"
            className="size-1.5 shrink-0 animate-hx-pulse rounded-full bg-accent-strong"
          />
        )}
        {showNewBadge && <span>{t('chat.scrollToLatest')}</span>}
        <ArrowDown className="size-3.5 text-ink-2" aria-hidden="true" />
      </button>
    </div>
  )
}
