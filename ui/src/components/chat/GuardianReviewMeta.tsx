// Wave 3.3B Campaign 2A: Approval card Guardian provenance badge & redacted risk note (D37 neutral, <= 150L).
// Strictly plain-text risk note rendering (no raw HTML injection, untranslated daemon/guardian note)
// and honest source labeling (NEVER fabricates human authorization).
import { useTranslation } from 'react-i18next'
import type { GuardianReviewSource, GuardianVerdictKind } from '@hexagon/protocol-ts'
import { localizeToolReceiptSummary } from '@/lib/formatProtocolError'
import { Dot } from '@/components/ui/dot'

export interface GuardianReviewMetaProps {
  source?: GuardianReviewSource | null
  verdict?: GuardianVerdictKind | null
  riskNote?: string | null
}

function sourceLabelKey(source: GuardianReviewSource): string {
  switch (source) {
    case 'deterministic_rule':
      return 'toolCard.guardianSourceDeterministic'
    case 'prewarmed_guardian':
      return 'toolCard.guardianSourcePrewarmed'
    case 'fail_closed_fallback':
      return 'toolCard.guardianSourceFallback'
  }
}

export function GuardianReviewMeta({ source, verdict, riskNote }: GuardianReviewMetaProps) {
  const { t } = useTranslation()
  const rawNote = riskNote?.trim() ?? ''
  const trimmedNote = rawNote ? localizeToolReceiptSummary(rawNote) : ''
  if (!source && trimmedNote.length === 0) return null

  return (
    <div
      data-slot="guardian-review-meta"
      data-guardian-verdict={verdict ?? undefined}
      className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
    >
      {source && (
        <div className="flex flex-wrap items-center gap-1.5">
          <span
            data-guardian-source={source}
            className="inline-flex h-[20px] items-center gap-1.5 rounded-full bg-surface px-2 text-[11px] font-medium text-ink-2 ring-1 ring-line-soft"
          >
            <Dot tone={source === 'fail_closed_fallback' ? 'warn' : 'neutral'} />
            <span>{t(sourceLabelKey(source))}</span>
          </span>
        </div>
      )}
      {trimmedNote.length > 0 && (
        <p data-guardian-risk-note className="m-0 break-words text-[11.5px] leading-[1.45] text-ink-2">
          {trimmedNote}
        </p>
      )}
    </div>
  )
}
