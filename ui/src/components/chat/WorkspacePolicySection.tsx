// Wave 3.2B-1 Workspace Project Instructions & .hexignore Privacy Shield Section (<= 190 lines, D37 neutral).
// Strictly displays relative paths (NEVER absolute host paths) and fail-closed .hexignore alerts.
import { useTranslation } from 'react-i18next'
import { FileText, ShieldAlert, ShieldCheck } from 'lucide-react'
import type { InstructionFileStatus, WorkspaceContextPolicySnapshot } from '@hexagon/protocol-ts'
import { formatBytes } from '@/lib/formatBytes'
import { formatBareProtocolEnumMessage, isBareProtocolEnumMessage } from '@/lib/formatProtocolError'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'

function instructionStatusMeta(status: InstructionFileStatus): {
  labelKey: string
  dotTone: 'on' | 'warn' | 'err' | 'neutral'
  isBlocked: boolean
} {
  switch (status) {
    case 'loaded':
      return { labelKey: 'contextWindow.instrStatusLoaded', dotTone: 'on', isBlocked: false }
    case 'truncated':
      return { labelKey: 'contextWindow.instrStatusTruncated', dotTone: 'warn', isBlocked: false }
    case 'deduplicated':
      return { labelKey: 'contextWindow.instrStatusDeduplicated', dotTone: 'neutral', isBlocked: false }
    case 'ignored_by_hexignore':
      return { labelKey: 'contextWindow.instrStatusIgnored', dotTone: 'neutral', isBlocked: false }
    case 'blocked_secret_redaction':
      return { labelKey: 'contextWindow.instrStatusBlockedSecret', dotTone: 'err', isBlocked: true }
    case 'blocked_unsafe_file':
      return { labelKey: 'contextWindow.instrStatusBlockedUnsafe', dotTone: 'err', isBlocked: true }
    case 'skipped_budget_exhausted':
      return { labelKey: 'contextWindow.instrStatusBudgetSkipped', dotTone: 'warn', isBlocked: false }
  }
}

export function WorkspacePolicySection({
  policy,
  loading,
  error,
}: {
  policy: WorkspaceContextPolicySnapshot | null
  loading: boolean
  error: string | null
}) {
  const { t } = useTranslation()

  if (loading && !policy) {
    return (
      <div
        data-slot="workspace-policy-section"
        className="mt-3 border-t border-line-soft pt-2.5 text-[11.5px] text-ink-3"
      >
        {t('contextWindow.policyLoading')}
      </div>
    )
  }

  if (error && !policy) {
    const displayError = isBareProtocolEnumMessage(error)
      ? formatBareProtocolEnumMessage(error)
      : error
    return (
      <div
        data-slot="workspace-policy-section"
        className="mt-3 border-t border-line-soft pt-2.5 text-[11.5px] text-red-ink"
      >
        {displayError}
      </div>
    )
  }

  if (!policy) return null

  const files = policy.instruction_files ?? []
  const hexStatus = policy.hexignore_status
  const builtinActive = policy.builtin_shield_active ?? true

  return (
    <div data-slot="workspace-policy-section" className="mt-3 flex flex-col gap-2.5 border-t border-line-soft pt-2.5">
      {/* 1. Discovered Project Instructions */}
      <div className="flex flex-col gap-1.5">
        <div className="flex items-center justify-between gap-2 text-[11.5px]">
          <span className="inline-flex items-center gap-1.5 font-medium text-ink">
            <FileText className="size-3.5 text-ink-3" />
            {t('contextWindow.instructionsTitle')}
          </span>
          <span className="font-mono text-[10.5px] text-ink-3 tabular-nums" data-policy-instruction-tokens>
            {policy.total_instruction_tokens.toLocaleString()} tok
          </span>
        </div>

        {files.length === 0 ? (
          <div className="rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11px] text-ink-3">
            {t('contextWindow.instructionsEmpty')}
          </div>
        ) : (
          <div className="flex flex-col gap-1" data-slot="policy-instruction-files">
            {files.map((file) => {
              const meta = instructionStatusMeta(file.status)
              return (
                <div
                  key={file.rel_path}
                  data-instruction-file={file.rel_path}
                  data-instruction-status={file.status}
                  className={[
                    'flex flex-col gap-1 rounded-[var(--r-xs)] bg-inset px-2 py-1.5 ring-1 ring-line-soft',
                    meta.isBlocked ? 'border-l-2 border-l-[var(--red)]' : '',
                  ].join(' ')}
                >
                  <div className="flex items-center justify-between gap-1.5">
                    <span className="min-w-0 truncate font-mono text-[11px] font-medium text-ink">
                      {file.rel_path}
                    </span>
                    <Badge variant="neutral" className="h-[18px] px-1.5 text-[10px]">
                      <Dot tone={meta.dotTone} />
                      {t(meta.labelKey)}
                    </Badge>
                  </div>
                  <div className="flex items-center justify-between font-mono text-[10px] text-ink-3 tabular-nums">
                    <span>
                      {formatBytes(file.included_bytes)} / {formatBytes(file.byte_len)}
                    </span>
                    <span>{file.estimated_tokens.toLocaleString()} tok</span>
                  </div>
                </div>
              )
            })}
          </div>
        )}
      </div>

      {/* 2. .hexignore Privacy Shield */}
      <div className="flex flex-col gap-1.5" data-slot="hexignore-shield-section">
        <div className="flex items-center justify-between gap-2 text-[11.5px]">
          <span className="inline-flex items-center gap-1.5 font-medium text-ink">
            {hexStatus.kind === 'error' ? (
              <ShieldAlert className="size-3.5 text-red-ink" />
            ) : (
              <ShieldCheck className="size-3.5 text-ink-3" />
            )}
            {t('contextWindow.privacyShieldTitle')}
          </span>
          <span className="font-mono text-[10.5px] text-ink-3 tabular-nums" data-shielded-entry-count>
            {t('contextWindow.shieldedCount', { count: policy.shielded_entry_count })}
            {policy.scan_truncated ? '+' : ''}
          </span>
        </div>

        {hexStatus.kind === 'error' ? (
          <div
            role="alert"
            data-slot="hexignore-error-alert"
            className="flex flex-col gap-1 rounded-[var(--r-xs)] border-l-2 border-l-[var(--red)] bg-inset px-2.5 py-2 text-[11.5px] ring-1 ring-line-soft"
          >
            <div className="flex items-center gap-1.5 font-medium text-ink">
              <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-red" />
              <span>{t('contextWindow.hexignoreErrorTitle')}</span>
            </div>
            <p className="text-[11px] leading-snug text-ink-2">{t('contextWindow.hexignoreErrorHint')}</p>
            <p className="font-mono text-[10.5px] text-red-ink" data-hexignore-error-reason>
              {hexStatus.reason}
            </p>
          </div>
        ) : hexStatus.kind === 'active' ? (
          <div
            data-slot="hexignore-active-status"
            className="flex items-center justify-between gap-2 rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11px] text-ink-2 ring-1 ring-line-soft"
          >
            <span className="inline-flex items-center gap-1.5">
              <span aria-hidden className="size-1.5 shrink-0 rounded-full bg-green" />
              <span>{t('contextWindow.hexignoreActive', { count: hexStatus.rule_count })}</span>
            </span>
            {builtinActive && (
              <span className="text-[10px] text-ink-3">{t('contextWindow.builtinShieldBadge')}</span>
            )}
          </div>
        ) : (
          <div
            data-slot="hexignore-absent-status"
            className="flex items-center justify-between gap-2 rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[11px] text-ink-3 ring-1 ring-line-soft"
          >
            <span>{t('contextWindow.hexignoreAbsent')}</span>
            {builtinActive && (
              <span className="inline-flex items-center gap-1 text-[10px] text-ink-2">
                <span aria-hidden className="size-1.5 rounded-full bg-green" />
                {t('contextWindow.builtinShieldBadge')}
              </span>
            )}
          </div>
        )}
      </div>
    </div>
  )
}
