// D58 UX §3.2 Structured human-readable error card (<= 180L, D37 neutral surface + 2px left --red stripe).
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertCircle, Check, ChevronDown, ChevronUp, Copy, RotateCcw } from 'lucide-react'
import type { StructuredErrorActionKind, StructuredErrorModel } from '@/lib/formatProtocolError'
import { toastOk } from '@/toast'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'

const CAUSE_TOKEN_RE = /\[cause=[^\]]+\]/g

function splitCauseDiagnosticDetails(rawDetails: string | null): {
  causeText: string | null
  remainingDetails: string | null
} {
  if (!rawDetails) return { causeText: null, remainingDetails: null }
  const causeTokens: string[] = []
  const seen = new Set<string>()
  const keptLines: string[] = []
  for (const rawLine of rawDetails.split(/\r?\n/)) {
    const stripped = rawLine
      .replace(CAUSE_TOKEN_RE, (match) => {
        const trimmed = match.trim()
        if (trimmed && !seen.has(trimmed)) {
          seen.add(trimmed)
          causeTokens.push(trimmed)
        }
        return ' '
      })
      .replace(/[ \t]{2,}/g, ' ')
      .trim()
    if (stripped) keptLines.push(stripped)
  }
  return {
    causeText: causeTokens.length > 0 ? causeTokens.join(' ') : null,
    remainingDetails: keptLines.length > 0 ? keptLines.join('\n') : null,
  }
}

export interface StructuredErrorCardProps {
  model: StructuredErrorModel
  slotName?: string
  botLabel?: string | null
  resolved?: boolean
  canRetryTurn?: boolean
  canResendDraft?: boolean
  canRevertTurnCheckpoint?: boolean
  revertingTurnCheckpoint?: boolean
  hideSwitchBackend?: boolean
  retrying?: boolean
  continuing?: boolean
  onAction: (kind: StructuredErrorActionKind, turnId?: string) => void
  onRetryTurn?: () => void
  onResendDraft?: () => void
  onContinueTruncatedTurn?: () => void
  onRevertTurnCheckpoint?: () => Promise<boolean> | void
  className?: string
}

export function StructuredErrorCard({
  model, slotName = 'structured-error-card', botLabel = null, resolved = false, canRetryTurn = false, canResendDraft = false,
  canRevertTurnCheckpoint = false, revertingTurnCheckpoint = false,
  hideSwitchBackend = false, retrying = false, continuing = false, onAction, onRetryTurn, onResendDraft, onContinueTruncatedTurn, onRevertTurnCheckpoint, className,
}: StructuredErrorCardProps) {
  const { t } = useTranslation()
  const [detailsOpen, setDetailsOpen] = useState(false)
  const [copied, setCopied] = useState(false)
  const [revertConfirmOpen, setRevertConfirmOpen] = useState(false)
  const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const cancelRevertBtnRef = useRef<HTMLButtonElement | null>(null)

  useEffect(() => () => {
    if (timerRef.current) clearTimeout(timerRef.current)
  }, [])

  useEffect(() => {
    if (!revertConfirmOpen) return
    cancelRevertBtnRef.current?.focus()
  }, [revertConfirmOpen])

  const { causeText, remainingDetails } = splitCauseDiagnosticDetails(model.rawDetails)
  const hasTechnicalDetails = Boolean(model.rawCode || model.rawDetails)
  const copyPayload = [model.rawCode && `code: ${model.rawCode}`, model.rawDetails && `details: ${model.rawDetails}`]
    .filter(Boolean)
    .join('\n')

  const handleCopy = () => {
    if (!copyPayload) return
    void navigator.clipboard?.writeText(copyPayload).catch(() => {})
    setCopied(true)
    toastOk(t('common.copied'))
    if (timerRef.current) clearTimeout(timerRef.current)
    timerRef.current = setTimeout(() => setCopied(false), 1800)
  }

  const effectivePrimary =
    resolved && model.primaryAction?.kind === 'inspect_unknown_side_effect'
      ? null
      : hideSwitchBackend && model.primaryAction?.kind === 'switch_backend'
        ? null
        : model.primaryAction
  const primaryIsRetry = effectivePrimary?.kind === 'retry_last_turn'
  const primaryIsContinueTruncated = effectivePrimary?.kind === 'continue_truncated_turn'
  const canPerformPrimaryRetry =
    (canRetryTurn && Boolean(onRetryTurn)) || (canResendDraft && Boolean(onResendDraft))
  const showPrimary =
    effectivePrimary != null &&
    (!primaryIsRetry || canPerformPrimaryRetry) &&
    (!primaryIsContinueTruncated || Boolean(onContinueTruncatedTurn))
  const showExtraTurnRetry = canRetryTurn && !primaryIsRetry && !primaryIsContinueTruncated && Boolean(onRetryTurn)
  const showExtraDraftRetry = !canRetryTurn && canResendDraft && !primaryIsRetry && !primaryIsContinueTruncated && Boolean(onResendDraft)
  const isRetryVisible = (primaryIsRetry && showPrimary) || showExtraTurnRetry || showExtraDraftRetry
  const effectiveSecondary =
    hideSwitchBackend && model.secondaryAction?.kind === 'switch_backend'
      ? null
      : model.secondaryAction
  const showRevertTurn = Boolean(canRevertTurnCheckpoint && onRevertTurnCheckpoint)
  const showActions =
    showPrimary || effectiveSecondary != null || showExtraTurnRetry || showExtraDraftRetry || showRevertTurn
  const displayReason = !isRetryVisible && model.noRetryReason ? model.noRetryReason : model.reason

  return (
    <div
      role={resolved ? 'status' : 'alert'}
      data-slot={slotName}
      data-structured-error-card="true"
      data-error-category={model.category}
      data-error-resolved={resolved ? 'true' : undefined}
      className={[
        'rounded-[var(--r-sm)] border-l-2 bg-inset px-3.5 py-3 shadow-[inset_0_0_0_1px_var(--line-soft)]',
        resolved ? 'border-l-[var(--line-strong)] opacity-85' : 'border-l-[var(--red)]',
        className ?? '',
      ].join(' ')}
    >
      <div className="flex items-start gap-2">
        {resolved ? (
          <Check className="mt-0.5 size-4 shrink-0 text-ink-3" aria-hidden="true" />
        ) : (
          <AlertCircle className="mt-0.5 size-4 shrink-0 text-red" aria-hidden="true" />
        )}
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-1.5">
            <div
              className={['text-[13px] font-semibold leading-snug', resolved ? 'text-ink-2' : 'text-ink'].join(' ')}
              data-structured-error-title
            >
              {model.title}
            </div>
            {resolved && (
              <Badge variant="neutral" data-error-resolved-badge>
                {t('chat.unknownSideEffectResolvedBadge')}
              </Badge>
            )}
            {botLabel && (
              <span data-structured-error-bot className="hx-role-pill shrink-0">
                {botLabel}
              </span>
            )}
          </div>
          {displayReason && (
            <p className="mt-1 mb-0 text-[12px] leading-relaxed text-ink-2" data-structured-error-reason>{displayReason}</p>
          )}
        </div>
      </div>

      {showActions && (
        <div className="mt-2.5 flex flex-wrap items-center gap-1.5 pl-6">
          {showPrimary && effectivePrimary && (
            <Button
              size="xs"
              variant="primary"
              loading={primaryIsRetry ? retrying : primaryIsContinueTruncated ? continuing : false}
              disabled={primaryIsContinueTruncated && continuing}
              data-error-primary-action={effectivePrimary.kind}
              data-retry-last-turn-btn={primaryIsRetry && canRetryTurn ? '' : undefined}
              data-continue-truncated-btn={primaryIsContinueTruncated ? '' : undefined}
              data-inspect-unknown-btn={effectivePrimary.kind === 'inspect_unknown_side_effect' ? '' : undefined}
              onClick={() => {
                if (primaryIsRetry) {
                  if (canRetryTurn && onRetryTurn) onRetryTurn()
                  else if (canResendDraft && onResendDraft) onResendDraft()
                } else if (primaryIsContinueTruncated) {
                  if (onContinueTruncatedTurn) onContinueTruncatedTurn()
                  else onAction(effectivePrimary.kind, effectivePrimary.turnId)
                } else {
                  onAction(effectivePrimary.kind, effectivePrimary.turnId)
                }
              }}
            >
              {effectivePrimary.label}
            </Button>
          )}
          {effectiveSecondary && (
            <Button
              size="xs"
              variant="default"
              data-error-secondary-action={effectiveSecondary.kind}
              onClick={() => onAction(effectiveSecondary.kind)}
            >
              {effectiveSecondary.label}
            </Button>
          )}
          {showExtraTurnRetry && (
            <Button size="xs" variant="default" loading={retrying} data-retry-last-turn-btn="" onClick={onRetryTurn}>
              {t('chat.retryLastTurn')}
            </Button>
          )}
          {showExtraDraftRetry && (
            <Button size="xs" variant="default" onClick={onResendDraft}>
              {t('common.retry')}
            </Button>
          )}
          {showRevertTurn && !revertConfirmOpen && (
            <Button
              size="xs"
              variant="ghost"
              className="text-red-ink"
              loading={revertingTurnCheckpoint}
              disabled={revertingTurnCheckpoint}
              data-revert-turn-checkpoint-btn
              onClick={() => setRevertConfirmOpen(true)}
            >
              <RotateCcw className="size-3" />
              {t('diff.revertTurnAction')}
            </Button>
          )}
        </div>
      )}

      {showRevertTurn && revertConfirmOpen && (
        <div
          role="alertdialog"
          aria-modal="false"
          aria-label={t('diff.revertTurnConfirmTitle')}
          data-slot="revert-turn-confirm-dialog"
          onKeyDown={(e) => {
            if (e.key === 'Escape') {
              e.preventDefault()
              e.stopPropagation()
              setRevertConfirmOpen(false)
            }
          }}
          className="mt-2 ml-6 flex flex-col gap-2 rounded-[var(--r-sm)] bg-surface p-2.5 text-[12px] text-ink ring-1 ring-line"
        >
          <div className="font-medium text-ink">{t('diff.revertTurnConfirmTitle')}</div>
          <p className="m-0 text-[11.5px] text-ink-2">{t('diff.revertTurnConfirmDesc')}</p>
          <div className="flex flex-wrap items-center justify-end gap-1.5">
            <Button
              ref={cancelRevertBtnRef}
              size="xs"
              variant="ghost"
              data-revert-turn-cancel-btn
              onClick={() => setRevertConfirmOpen(false)}
            >
              {t('common.cancel')}
            </Button>
            <Button
              size="xs"
              variant="danger"
              loading={revertingTurnCheckpoint}
              disabled={revertingTurnCheckpoint}
              data-revert-turn-confirm-btn
              onClick={() => {
                setRevertConfirmOpen(false)
                void onRevertTurnCheckpoint?.()
              }}
            >
              {t('diff.revertTurnConfirmAction')}
            </Button>
          </div>
        </div>
      )}

      {hasTechnicalDetails && (
        <Collapsible open={detailsOpen} onOpenChange={setDetailsOpen} className="mt-2 pl-6">
          <CollapsibleTrigger asChild>
            <button
              type="button"
              data-structured-error-details-trigger
              data-inline-error-details-trigger
              aria-expanded={detailsOpen}
              className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] text-[11.5px] text-ink-3 hover:text-ink"
            >
              <span>{t('common.technicalDetails')}</span>
              {detailsOpen ? <ChevronUp className="size-3" /> : <ChevronDown className="size-3" />}
            </button>
          </CollapsibleTrigger>
          <CollapsibleContent>
            <div
              data-structured-error-details
              data-inline-error-details
              className="mt-1.5 flex items-start justify-between gap-2 rounded-[var(--r-sm)] bg-surface/90 px-2.5 py-2 font-mono text-[11.5px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line)]"
            >
              <div className="flex min-w-0 flex-1 flex-col gap-0.5 break-all">
                {model.rawCode && (
                  <div data-inline-error-code>
                    <span className="text-ink-3">{t('common.errorCodeLabel')}: </span>
                    <span className="text-ink">{model.rawCode}</span>
                    {causeText && <span className="text-ink-3"> · {causeText}</span>}
                  </div>
                )}
                {causeText && (
                  <div data-inline-error-cause className="text-ink-2">
                    {causeText}
                  </div>
                )}
                {remainingDetails && (
                  <div className="whitespace-pre-wrap text-ink-3">{remainingDetails}</div>
                )}
              </div>
              {copyPayload && (
                <button
                  type="button"
                  data-structured-error-copy
                  data-inline-error-copy
                  onClick={handleCopy}
                  className="hx-focus inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-[var(--r-xs)] px-1.5 py-0.5 text-[11px] text-ink-2 hover:bg-hover hover:text-ink"
                >
                  {copied ? <Check className="size-3" /> : <Copy className="size-3" />}
                  <span>{copied ? t('common.copied') : t('common.copy')}</span>
                </button>
              )}
            </div>
          </CollapsibleContent>
        </Collapsible>
      )}
    </div>
  )
}
