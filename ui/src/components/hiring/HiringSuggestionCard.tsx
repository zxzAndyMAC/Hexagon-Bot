// Wave 3.5 Passive Inline Chat Stream Hiring Suggestion Card (<= 90L).
// D37 neutral inline card: carries active project & group straight into HiringDrawer.
import { useTranslation } from 'react-i18next'
import { UserPlus } from 'lucide-react'
import type { PassiveHiringSuggestion } from '@/lib/hiringHelpers'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'

export interface HiringSuggestionCardProps {
  suggestion: PassiveHiringSuggestion
  onStartInterview: () => void
  onDismiss: () => void
}

export function HiringSuggestionCard({
  suggestion,
  onStartInterview,
  onDismiss,
}: HiringSuggestionCardProps) {
  const { t } = useTranslation()

  return (
    <div
      role="region"
      aria-label={t('hiring.suggestionBadge')}
      data-slot="hiring-suggestion-card"
      className="mx-auto mt-3 flex w-full max-w-[var(--col-w,720px)] flex-col gap-2 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)] ring-1 ring-line-soft"
    >
      <div className="flex flex-wrap items-center gap-2">
        <UserPlus className="size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
        <span className="text-[13.5px] font-semibold text-ink" data-hiring-suggestion-title>
          {suggestion.customTitle?.trim() || t(suggestion.roleTitleKey)}
        </span>
        <Badge variant="neutral">{t('hiring.suggestionBadge')}</Badge>
      </div>
      <p className="line-clamp-2 text-[12.5px] leading-snug text-ink-2" data-hiring-suggestion-summary>
        {suggestion.customSummary?.trim() || t(suggestion.summaryKey)}
      </p>
      <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
        <div className="flex flex-wrap gap-1">
          {suggestion.suggestedSkills.map((skill) => (
            <span
              key={skill}
              className="rounded-full bg-inset px-2 py-0.5 font-mono text-[10.5px] text-ink-3"
            >
              {skill}
            </span>
          ))}
        </div>
        <div className="flex shrink-0 items-center gap-1.5">
          <Button
            size="xs"
            variant="ghost"
            data-hiring-suggestion-dismiss
            onClick={onDismiss}
          >
            {t('hiring.suggestionDismissBtn')}
          </Button>
          <Button
            size="xs"
            variant="ink"
            data-hiring-suggestion-start
            onClick={onStartInterview}
          >
            {t('hiring.suggestionStartBtn')}
          </Button>
        </div>
      </div>
    </div>
  )
}
