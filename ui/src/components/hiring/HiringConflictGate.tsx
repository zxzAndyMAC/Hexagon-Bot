// §5B Passive-Hiring & Manual-Start Conflict Gate (<= 110L, existing OKLCH tokens only).
// Displays compact summary metadata ONLY (zero old Q&A body) with 3 explicit actions; Cancel focused first.
import { useEffect, useRef } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle } from 'lucide-react'
import type { HiringSessionView } from '@hexagon/protocol-ts'
import type { HiringEntryContext } from '@/stores/hiringSliceTypes'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'

export interface HiringConflictGateProps {
  existingSession: HiringSessionView
  incoming: HiringEntryContext
  submitting: boolean
  error: string | null
  onContinue: () => void
  onReplace: () => void
  onCancel: () => void
}

export function HiringConflictGate({
  existingSession,
  incoming,
  submitting,
  error,
  onContinue,
  onReplace,
  onCancel,
}: HiringConflictGateProps) {
  const { t } = useTranslation()
  const cancelBtnRef = useRef<HTMLButtonElement | null>(null)

  useEffect(() => {
    cancelBtnRef.current?.focus()
  }, [])

  const existingCandidate =
    existingSession.current_candidate?.display_name?.trim() || existingSession.role_intent.slice(0, 32)
  const newRoleTitle = incoming.roleTitle?.trim() || incoming.roleIntent?.trim() || ''
  const newRoleIntent = incoming.roleIntent?.trim() || ''

  return (
    <div className="flex flex-1 items-center justify-center overflow-y-auto p-6">
      <div
        role="region"
        aria-label={t('hiring.conflictTitle')}
        data-slot="hiring-conflict-gate"
        className="flex w-full max-w-[540px] flex-col gap-4 rounded-[var(--r-card)] border-l-2 border-l-[var(--orange)] bg-surface p-5 shadow-[var(--shadow-card)] ring-1 ring-line"
      >
        <div className="flex items-start gap-2.5">
          <AlertTriangle className="mt-0.5 size-4 shrink-0 text-orange-ink" aria-hidden="true" />
          <div className="min-w-0 flex-1">
            <h2 className="text-[15px] font-semibold text-ink">{t('hiring.conflictTitle')}</h2>
            <p className="mt-1 text-[12.5px] leading-relaxed text-ink-2">{t('hiring.conflictDesc')}</p>
          </div>
        </div>

        <div className="grid grid-cols-1 gap-2.5">
          <div data-hiring-conflict-existing className="rounded-[var(--r-sm)] bg-inset p-3 ring-1 ring-line-soft">
            <div className="flex flex-wrap items-center justify-between gap-1.5">
              <span className="text-[11.5px] font-medium text-ink-3">{t('hiring.conflictExistingLabel')}</span>
              <Badge variant="neutral">
                {t('hiring.conflictExistingMeta', {
                  candidate: existingCandidate,
                  swaps: existingSession.swap_count ?? 0,
                })}
              </Badge>
            </div>
            <p className="mt-1 line-clamp-2 text-[12.5px] font-medium text-ink">{existingSession.role_intent}</p>
          </div>

          <div data-hiring-conflict-incoming className="rounded-[var(--r-sm)] bg-inset p-3 ring-1 ring-line-soft">
            <span className="text-[11.5px] font-medium text-ink-3">{t('hiring.conflictNewLabel')}</span>
            <div className="mt-1 text-[13px] font-semibold text-ink">{newRoleTitle}</div>
            {newRoleIntent && newRoleIntent !== newRoleTitle && (
              <p className="mt-0.5 line-clamp-2 text-[12px] text-ink-2">{newRoleIntent}</p>
            )}
          </div>
        </div>

        {error && (
          <div role="alert" data-hiring-conflict-error className="text-[12px] text-red-ink">
            {error}
          </div>
        )}

        <div className="flex flex-wrap items-center justify-end gap-2 pt-1">
          <Button ref={cancelBtnRef} size="sm" variant="ghost" disabled={submitting} data-hiring-conflict-cancel onClick={onCancel}>
            {t('hiring.conflictCancelBtn')}
          </Button>
          <Button size="sm" variant="default" disabled={submitting} data-hiring-conflict-continue onClick={onContinue}>
            {t('hiring.conflictContinueBtn')}
          </Button>
          <Button size="sm" variant="ink" loading={submitting} disabled={submitting} data-hiring-conflict-replace onClick={onReplace}>
            {t('hiring.conflictReplaceBtn')}
          </Button>
        </div>
      </div>
    </div>
  )
}
