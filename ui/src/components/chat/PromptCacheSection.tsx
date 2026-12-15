// Wave 3.2B-2 Prompt Cache Telemetry Section (<= 110 lines, D37 neutral restraint).
// Strictly hidden when unsampled (never fabricates 0%); low-noise left-border warning on regression.
import { useTranslation } from 'react-i18next'
import type { ContextUsage } from '@hexagon/protocol-ts'
import { fmtCompact } from '@/components/engines/enginesHelpers'
import { Dot } from '@/components/ui/dot'

export function PromptCacheSection({ usage }: { usage?: ContextUsage | null }) {
  const { t } = useTranslation()

  const hasSample =
    usage != null &&
    (usage.cache_hit_rate_bps != null ||
      usage.cache_read_tokens != null ||
      usage.cache_creation_tokens != null ||
      Boolean(usage.cache_regression_warning))

  if (!hasSample) return null

  const hitRateText =
    usage.cache_hit_rate_bps != null
      ? `${(Math.min(10_000, Math.max(0, usage.cache_hit_rate_bps)) / 100).toFixed(1)}%`
      : null

  const hasRead = usage.cache_read_tokens != null
  const hasWrite = usage.cache_creation_tokens != null
  const tokensText =
    hasRead && hasWrite
      ? t('contextWindow.cacheReadWrite', {
          read: fmtCompact(usage.cache_read_tokens!),
          write: fmtCompact(usage.cache_creation_tokens!),
        })
      : hasRead
        ? t('contextWindow.cacheReadOnly', { read: fmtCompact(usage.cache_read_tokens!) })
        : hasWrite
          ? t('contextWindow.cacheReadWrite', {
              read: '—',
              write: fmtCompact(usage.cache_creation_tokens!),
            })
          : null

  return (
    <div
      data-slot="prompt-cache-section"
      className="mt-2.5 rounded-lg bg-inset px-2.5 py-2 ring-1 ring-line-soft"
    >
      <div className="flex items-center justify-between gap-2">
        <span className="text-[11px] text-ink-2">{t('contextWindow.cacheTitle')}</span>
        {hitRateText != null && (
          <span
            data-prompt-cache-hit-rate
            aria-label={`${t('contextWindow.cacheHitRate')}: ${hitRateText}`}
            title={t('contextWindow.cacheHitRate')}
            className="font-mono text-[12px] text-ink tabular-nums"
          >
            {hitRateText}
          </span>
        )}
      </div>

      {tokensText != null && (
        <div
          data-prompt-cache-tokens
          className="mt-1 font-mono text-[10.5px] text-ink-3 tabular-nums"
        >
          {tokensText}
        </div>
      )}

      {usage.cache_regression_warning === true && (
        <div
          role="status"
          data-slot="prompt-cache-regression"
          className="mt-1.5 flex items-center gap-1.5 border-l-2 border-l-[var(--orange)] pl-2 text-[11px] text-ink-2"
        >
          <Dot tone="warn" />
          <span>{t('contextWindow.cacheRegressionHint')}</span>
        </div>
      )}
    </div>
  )
}
