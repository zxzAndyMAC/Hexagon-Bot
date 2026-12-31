// Usage & Cost Analytics Tab (P0-3): 5h/7d dual-window subscription cards, 4 KPI cards,
// single-hue stacked AreaChart, and 3-dimension attribution table with click-to-jump.
import { useEffect, useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Area, AreaChart, CartesianGrid, XAxis, YAxis } from 'recharts'
import type { MeasurementSource, UsageAttributionDimension, UsageWindow } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceDisplayName } from '@/lib/workspaceScope'
import {
  buildHonestQuotaCards,
  formatBurnRateEta,
  formatHonestPaygText,
  formatObservedAge,
  formatQuotaResetCountdown,
  isQuotaWindowStale,
  needsOnDemandQuotaRefresh,
  partitionQuotaWindows,
} from '@/lib/quotaWindows'
import { toastOk } from '@/toast'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Empty } from '@/components/ui/empty'
import {
  ChartContainer,
  ChartLegend,
  ChartLegendContent,
  ChartTooltip,
  ChartTooltipContent,
  type ChartConfig,
} from '@/components/ui/chart'
import {
  fmtCompact,
  fmtTime,
  formatWindowDuration,
  quotaBarToneClass,
  triggerFileDownload,
} from './enginesHelpers'

let lastUsageMountQuotaAutoRefresh: {
  client: unknown
  windows: unknown
  atMs: number
} | null = null

export function UsageAnalyticsTab() {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const quotaWindows = useAppStore((s) => s.quotaWindows)
  const quotaRefreshing = useAppStore((s) => s.quotaRefreshing)
  const refreshQuotaWindows = useAppStore((s) => s.refreshQuotaWindows)
  const setEnginesActiveTab = useAppStore((s) => s.setEnginesActiveTab)
  const usageMicroCard = useAppStore((s) => s.usageMicroCard)
  const usageWindow = useAppStore((s) => s.usageWindow)
  const usageDimension = useAppStore((s) => s.usageDimension)
  const usageReport = useAppStore((s) => s.usageReport)
  const lastBackendModelUsageReport = useAppStore((s) => s.lastBackendModelUsageReport)
  const setUsageWindow = useAppStore((s) => s.setUsageWindow)
  const setUsageDimension = useAppStore((s) => s.setUsageDimension)
  const exportUsageReport = useAppStore((s) => s.exportUsageReport)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const selectSession = useAppStore((s) => s.selectSession)

  const [nowMs, setNowMs] = useState(() => Date.now())
  const { vendorWindows } = useMemo(() => partitionQuotaWindows(quotaWindows), [quotaWindows])

  // V412 §13E: On-demand quota refresh on mount when any authenticated CLI card is stale,
  // awaiting observation, or missing 5h while holding 7d (0 timers, StrictMode-safe).
  useEffect(() => {
    const st = useAppStore.getState()
    if (st.quotaRefreshing) return
    const now = Date.now()
    if (
      lastUsageMountQuotaAutoRefresh &&
      lastUsageMountQuotaAutoRefresh.client === st.client &&
      lastUsageMountQuotaAutoRefresh.windows === st.quotaWindows &&
      now - lastUsageMountQuotaAutoRefresh.atMs < 50
    ) {
      return
    }
    const { vendorWindows: currentVendorWindows } = partitionQuotaWindows(st.quotaWindows)
    const cards = buildHonestQuotaCards(
      st.backends,
      currentVendorWindows,
      st.usageReport,
      st.lastBackendModelUsageReport,
      st.usageDimension,
      now,
    )
    if (needsOnDemandQuotaRefresh(cards)) {
      lastUsageMountQuotaAutoRefresh = { client: st.client, windows: st.quotaWindows, atMs: now }
      void st.refreshQuotaWindows(null, { forceRefresh: true })
    }
  }, [])

  const honestQuotaCards = useMemo(
    () =>
      buildHonestQuotaCards(
        backends,
        vendorWindows,
        usageReport,
        lastBackendModelUsageReport,
        usageDimension,
        nowMs,
      ),
    [backends, vendorWindows, usageReport, lastBackendModelUsageReport, usageDimension, nowMs],
  )

  const handleExport = async (format: 'csv' | 'json') => {
    const payload = await exportUsageReport(format)
    if (!payload) return
    triggerFileDownload(payload.filename, payload.mime_type, payload.content)
    toastOk(
      payload.row_count === 1
        ? t('engines.exportDoneOne', { filename: payload.filename, count: payload.row_count })
        : t('engines.exportDone', { filename: payload.filename, count: payload.row_count }),
    )
  }

  const chartConfig: ChartConfig = {
    input_tokens: { label: t('engines.chartInput'), color: 'var(--chart-1)' },
    output_tokens: { label: t('engines.chartOutput'), color: 'var(--chart-2)' },
    cache_read_tokens: { label: t('engines.chartCacheRead'), color: 'var(--chart-3)' },
  }

  const chartData = useMemo(
    () =>
      (usageReport?.series ?? []).map((pt) => ({
        time: fmtTime(pt.bucket_start_ms),
        input_tokens: pt.input_tokens,
        output_tokens: pt.output_tokens,
        cache_read_tokens: pt.cache_read_tokens,
      })),
    [usageReport],
  )

  const kpi = usageReport?.kpi ?? null
  const sparkPoints = (kpi?.live_tok_per_sec_sparkline ?? []).filter((v): v is number => v != null)
  const sparkMax = Math.max(1, ...sparkPoints)
  const kpiRateSource: MeasurementSource = useMemo(() => {
    if (usageMicroCard != null) return usageMicroCard.measurement_source
    const speedRows = (usageReport?.attribution ?? []).filter((r) => r.avg_tok_per_sec != null)
    if (speedRows.length > 0 && speedRows.every((r) => r.source === 'estimated')) return 'estimated'
    return 'exact'
  }, [usageMicroCard, usageReport])
  const kpiRatePrefix = kpiRateSource === 'estimated' ? '~' : ''

  return (
    <section aria-label={t('engines.sectionUsage')} className="flex flex-col gap-4" data-slot="usage-analytics-tab">
      {/* Honest 3-State Quota & Pricing Cards (verified_live / payg / unknown; local_spend_guard isolated) */}
      {honestQuotaCards.length > 0 && (
        <div className="flex flex-col gap-2.5" data-slot="honest-quota-section">
          <div className="flex items-center justify-between gap-2">
            <span className="text-[12px] font-medium text-ink-2">{t('quota.windowsHeading')}</span>
            <Button
              size="xs"
              variant="ghost"
              loading={quotaRefreshing}
              data-quota-refresh-btn
              onClick={() => {
                setNowMs(Date.now())
                void refreshQuotaWindows(null, { forceRefresh: true })
              }}
            >
              <Icon name="refresh" size={12} />
              <span>{t('common.refresh')}</span>
            </Button>
          </div>
          <div
            className="grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-3"
            data-slot="subscription-quota-cards"
          >
            {honestQuotaCards.map((card) => (
              <Card
                key={card.backendId}
                className="gap-3 p-4"
                data-subscription-quota-card={card.backendId}
                data-quota-state={card.state}
              >
                <div className="flex items-center justify-between gap-2">
                  <div className="flex min-w-0 items-center gap-2">
                    <ProviderIcon
                      iconKey={iconKeyForBackendStatus(card.backend ?? { backend_id: card.backendId })}
                      size={20}
                    />
                    <span className="truncate text-[13px] font-semibold text-ink">{card.displayName}</span>
                  </div>
                  {card.state === 'verified_live' ? (
                    <Badge variant="neutral">
                      {t(`quota.trust.${card.windows[0]?.trust_tier ?? 'authoritative'}`)}
                    </Badge>
                  ) : card.state === 'stale_cached' ? (
                    <Badge variant="neutral" data-quota-stale-badge>
                      {t('quota.staleBadge')}
                    </Badge>
                  ) : card.state === 'payg' ? (
                    <Badge variant="neutral">{t('quota.paygBadge')}</Badge>
                  ) : card.state === 'awaiting_observation' ||
                    card.state === 'opt_in_status_line' ||
                    card.state === 'unsupported_local' ? (
                    <Badge variant="neutral">
                      <span className="size-1.5 shrink-0 rounded-full bg-green" aria-hidden="true" />
                      <span className="truncate">{t('engines.stateReady')}</span>
                    </Badge>
                  ) : (
                    <Badge variant="neutral">
                      <span className="size-1.5 shrink-0 rounded-full ring-1 ring-ink-3" aria-hidden="true" />
                      <span className="truncate">{t('common.unknown')}</span>
                    </Badge>
                  )}
                </div>

                {(card.state === 'verified_live' || card.state === 'stale_cached') && (
                  <div className="flex flex-col gap-2.5">
                    {card.windows.map((w) => {
                      const pct =
                        w.remaining_bps != null
                          ? Math.max(0, Math.min(100, Math.round(w.remaining_bps / 100)))
                          : null
                      if (pct == null) return null
                      const est = w.trust_tier === 'estimated'
                      const durationLabel = formatWindowDuration(w)
                      const stale = isQuotaWindowStale(w, nowMs)
                      const burnEta = formatBurnRateEta(w.burn_rate_eta_s)
                      return (
                        <div
                          key={`${w.backend_id}-${w.window_id}`}
                          data-quota-window-row={w.window_id}
                          data-quota-window-stale={stale ? 'true' : 'false'}
                          className="flex flex-col gap-1"
                        >
                          <div className="flex items-center justify-between text-[11.5px]">
                            <span className="flex items-center gap-1.5 font-mono text-ink-2">
                              <span data-quota-window-duration>{durationLabel}</span>
                              {stale && (
                                <span
                                  data-quota-window-stale-badge
                                  className="rounded-[4px] bg-inset px-1 py-0.5 font-sans text-[10px] text-ink-3 ring-1 ring-line-soft"
                                >
                                  {t('quota.staleBadge')}
                                </span>
                              )}
                            </span>
                            <span className="font-mono tabular-nums text-ink">
                              {`${est ? '~' : ''}${pct}%`}
                              {w.reset_at_ms != null && (
                                <span className="ml-1.5 text-[10.5px] text-ink-3">
                                  {formatQuotaResetCountdown(w.reset_at_ms, nowMs)}
                                </span>
                              )}
                            </span>
                          </div>
                          <div
                            role="progressbar"
                            aria-valuenow={pct}
                            aria-valuemin={0}
                            aria-valuemax={100}
                            aria-label={`${card.displayName} ${durationLabel}`}
                            className="h-[3px] w-full overflow-hidden rounded-full bg-hover-2"
                          >
                            <div
                              data-quota-fill-bar
                              className={`h-full rounded-full transition-[width] duration-200 ${quotaBarToneClass(pct)} ${stale ? 'opacity-65' : ''}`}
                              style={{ width: `${pct}%` }}
                            />
                          </div>
                          {(stale || burnEta) && (
                            <div className="flex flex-wrap items-center justify-between gap-1 text-[10.5px] text-ink-3">
                              {stale && (
                                <span data-quota-observed-at className="font-mono tabular-nums">
                                  {t('quota.observedAgo', { age: formatObservedAge(w.observed_at_ms, nowMs) })}
                                </span>
                              )}
                              {burnEta && (
                                <span data-quota-burn-rate-eta className="ml-auto font-mono tabular-nums">
                                  {t('quota.burnRateEta', { eta: burnEta })}
                                </span>
                              )}
                            </div>
                          )}
                        </div>
                      )
                    })}
                  </div>
                )}

                {card.state === 'payg' && (
                  <div data-quota-payg-line className="flex flex-col gap-1 text-[11.5px] text-ink-2">
                    {card.pricingState === 'known' ? (
                      <span className="font-mono tabular-nums text-ink">
                        {formatHonestPaygText(card, t)}
                      </span>
                    ) : card.pricingState === 'unavailable_for_dimension' ? (
                      <span data-quota-payg-neutral className="text-ink-3">
                        {formatHonestPaygText(card, t)}
                      </span>
                    ) : (
                      <span data-quota-unknown-pricing className="text-ink-3">
                        {formatHonestPaygText(card, t)}
                      </span>
                    )}
                  </div>
                )}

                {card.state === 'awaiting_observation' && (
                  <div data-quota-awaiting-observation className="flex items-center justify-between gap-2 text-[11.5px] text-ink-3">
                    <span>{t('quota.awaitingTelemetryHint')}</span>
                    <button
                      type="button"
                      data-quota-awaiting-refresh
                      onClick={() => void refreshQuotaWindows(null, { forceRefresh: true })}
                      className="hx-focus shrink-0 cursor-pointer font-medium text-accent-ink hover:underline"
                    >
                      {t('common.refresh')}
                    </button>
                  </div>
                )}

                {card.state === 'opt_in_status_line' && (
                  <div data-quota-claude-statusline-hint className="text-[11.5px] leading-snug text-ink-3">
                    {t('quota.claudeStatusLineHint')}
                  </div>
                )}

                {card.state === 'unsupported_local' && (
                  <div data-quota-unsupported-block className="flex flex-col gap-1.5">
                    <div className="text-[11.5px] text-ink-3">
                      {card.hintKind === 'local_usage_only'
                        ? t('quota.localUsageOnlyHint')
                        : t('quota.cliQueryUnsupportedHint')}
                    </div>
                  </div>
                )}

                {card.state === 'unknown' && (
                  <div data-quota-unknown-block className="flex flex-col gap-2">
                    <div className="h-[3px] w-full rounded-full bg-line-soft" aria-hidden="true" />
                    <div className="flex items-center justify-between gap-2 text-[11.5px] text-ink-3">
                      <span className="truncate">
                        {card.signedOut ? t('quota.signedOutHint') : t('quota.apiUnavailableHint')}
                      </span>
                      {card.signedOut && (
                        <button
                          type="button"
                          data-quota-sign-in-link
                          onClick={() => setEnginesActiveTab('engines')}
                          className="hx-focus shrink-0 cursor-pointer font-medium text-accent-ink hover:underline"
                        >
                          {t('quota.signInLink')}
                        </button>
                      )}
                    </div>
                  </div>
                )}
              </Card>
            ))}
          </div>
        </div>
      )}

      {/* Timeframe + Export Header */}
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="text-[16px] font-semibold tracking-[-.01em] text-ink">
          {t('engines.sectionUsage')}
        </h2>

        <div className="flex flex-wrap items-center gap-2">
          <Segmented
            value={usageWindow}
            onValueChange={(v) => void setUsageWindow(v as UsageWindow)}
            aria-label={t('engines.sectionUsage')}
          >
            <SegmentedItem value="one_hour">{t('engines.window1h')}</SegmentedItem>
            <SegmentedItem value="twenty_four_hours">{t('engines.window24h')}</SegmentedItem>
            <SegmentedItem value="seven_days">{t('engines.window7d')}</SegmentedItem>
            <SegmentedItem value="thirty_days">{t('engines.window30d')}</SegmentedItem>
          </Segmented>

          <Button size="xs" data-export-csv onClick={() => void handleExport('csv')}>
            <Icon name="export" size={12} />
            {t('engines.exportCsv')}
          </Button>
          <Button size="xs" data-export-json onClick={() => void handleExport('json')}>
            <Icon name="export" size={12} />
            {t('engines.exportJson')}
          </Button>
        </div>
      </div>

      {/* 4 KPI Cards */}
      {kpi && (
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-4" data-slot="usage-kpis">
          <Card className="gap-2 p-4">
            <span className="text-[12px] text-ink-3">{t('engines.kpiThroughput')}</span>
            <div
              data-kpi-throughput-value
              data-measurement-source={kpiRateSource}
              className="font-mono text-[22px] font-semibold tracking-[-.02em] text-ink tabular-nums"
            >
              {kpi.live_tok_per_sec != null
                ? `${kpiRatePrefix}${kpi.live_tok_per_sec.toFixed(1)} tok/s`
                : '—'}
            </div>
            {sparkPoints.length > 0 && (
              <div className="flex h-6 items-end gap-0.5" aria-hidden>
                {sparkPoints.slice(-24).map((val, i) => (
                  <span
                    key={i}
                    className="flex-1 rounded-[1px] bg-ink/55"
                    style={{ height: `${Math.max(15, Math.round((val / sparkMax) * 100))}%` }}
                  />
                ))}
              </div>
            )}
          </Card>

          <Card className="gap-2 p-4" data-kpi-cost>
            <span className="text-[12px] text-ink-3">{t('engines.kpiTotalTokens')}</span>
            <div className="font-mono text-[22px] font-semibold tracking-[-.02em] text-ink tabular-nums">
              {fmtCompact(kpi.total_input_tokens + kpi.total_output_tokens)}
            </div>
            <div className="font-mono text-[12px] text-ink-2 tabular-nums">
              {kpi.estimated_cost_usd != null
                ? `${kpi.cost_source === 'estimated' ? '~' : ''}$${kpi.estimated_cost_usd.toFixed(2)}`
                : '—'}
            </div>
          </Card>

          <Card className="gap-2 p-4">
            <span className="text-[12px] text-ink-3">{t('engines.kpiPrimaryQuota')}</span>
            {kpi.primary_quota && kpi.primary_quota.remaining_percent != null ? (
              <>
                <div className="font-mono text-[22px] font-semibold tracking-[-.02em] text-ink tabular-nums">
                  {kpi.primary_quota.source === 'estimated' ? '~' : ''}
                  {Math.round(kpi.primary_quota.remaining_percent)}%
                </div>
                <div className="h-[3px] w-full overflow-hidden rounded-full bg-inset">
                  <div
                    className={`h-full rounded-full ${quotaBarToneClass(kpi.primary_quota.remaining_percent)}`}
                    style={{ width: `${Math.max(0, Math.min(100, kpi.primary_quota.remaining_percent))}%` }}
                  />
                </div>
                {kpi.primary_quota.reset_at_ms != null && (
                  <span className="font-mono text-[11px] text-ink-3">
                    {t('engines.kpiResetIn', { time: fmtTime(kpi.primary_quota.reset_at_ms) })}
                  </span>
                )}
              </>
            ) : (
              <span className="text-[12.5px] text-ink-3">{t('engines.kpiNoQuota')}</span>
            )}
          </Card>

          <Card className="gap-2 p-4">
            <span className="text-[12px] text-ink-3">{t('engines.kpiCacheHit')}</span>
            <div className="font-mono text-[22px] font-semibold tracking-[-.02em] text-ink tabular-nums">
              {kpi.cache_hit_ratio != null ? `${Math.round(kpi.cache_hit_ratio * 100)}%` : '—'}
            </div>
            <span className="font-mono text-[12px] text-ink-3 tabular-nums" data-kpi-avg-ttft>
              {kpi.avg_ttft_ms > 0
                ? t('engines.kpiAvgTtft', { ms: Math.round(kpi.avg_ttft_ms) })
                : t('engines.kpiAvgTtftEmpty')}
            </span>
            <span className="font-mono text-[11px] text-ink-3 tabular-nums" data-kpi-cache-tokens>
              {t('engines.kpiCacheTokens', {
                read: fmtCompact(kpi.total_cache_read_tokens ?? 0),
                write: fmtCompact(kpi.total_cache_write_tokens ?? 0),
              })}
            </span>
          </Card>
        </div>
      )}

      {/* Recharts Stacked Trend Chart */}
      <Card>
        <CardHeader>
          <CardTitle>{t('engines.chartTitle')}</CardTitle>
        </CardHeader>
        <CardContent>
          {chartData.length > 0 ? (
            <ChartContainer
              config={chartConfig}
              className="h-[220px]"
              aria-label={t('engines.chartTitle')}
            >
              <AreaChart data={chartData} margin={{ top: 8, right: 12, left: 0, bottom: 0 }}>
                <CartesianGrid vertical={false} />
                <XAxis dataKey="time" tickLine={false} axisLine={false} />
                <YAxis tickLine={false} axisLine={false} tickFormatter={(v) => fmtCompact(Number(v))} />
                <ChartTooltip
                  content={<ChartTooltipContent valueFormatter={(v) => `${fmtCompact(v)} tok`} />}
                />
                <ChartLegend content={<ChartLegendContent />} />
                <Area
                  type="monotone"
                  dataKey="input_tokens"
                  stackId="1"
                  stroke="var(--chart-1)"
                  fill="var(--chart-1)"
                  fillOpacity={0.35}
                />
                <Area
                  type="monotone"
                  dataKey="output_tokens"
                  stackId="1"
                  stroke="var(--chart-2)"
                  fill="var(--chart-2)"
                  fillOpacity={0.35}
                />
                <Area
                  type="monotone"
                  dataKey="cache_read_tokens"
                  stackId="1"
                  stroke="var(--chart-3)"
                  fill="var(--chart-3)"
                  fillOpacity={0.35}
                />
              </AreaChart>
            </ChartContainer>
          ) : (
            <Empty icon="chart-column" title={t('engines.usageEmpty')} />
          )}
        </CardContent>
      </Card>

      {/* 3-Dimension Attribution Table */}
      <Card>
        <CardHeader className="flex flex-row flex-wrap items-center justify-between gap-2">
          <CardTitle>{t('engines.sectionUsage')}</CardTitle>
          <Segmented
            value={usageDimension}
            onValueChange={(v) => void setUsageDimension(v as UsageAttributionDimension)}
            aria-label={t('engines.colLabel')}
          >
            <SegmentedItem value="backend_model">{t('engines.dimBackend')}</SegmentedItem>
            <SegmentedItem value="bot_or_group">{t('engines.dimBotGroup')}</SegmentedItem>
            <SegmentedItem value="session_workspace">{t('engines.dimSession')}</SegmentedItem>
          </Segmented>
        </CardHeader>
        <CardContent className="overflow-x-auto">
          {usageReport && usageReport.attribution.length > 0 ? (
            <table className="w-full border-collapse text-left text-[12.5px]" data-slot="attribution-table">
              <thead>
                <tr className="border-b border-line text-[11.5px] text-ink-3">
                  <th className="py-2 pr-3 font-medium">{t('engines.colLabel')}</th>
                  <th className="py-2 pr-3 text-right font-medium">{t('engines.colInput')}</th>
                  <th className="py-2 pr-3 text-right font-medium">{t('engines.colOutput')}</th>
                  <th className="py-2 pr-3 text-right font-medium">{t('engines.colCache')}</th>
                  <th className="py-2 pr-3 text-right font-medium">{t('engines.colSpeed')}</th>
                  <th className="py-2 text-right font-medium">{t('engines.colCost')}</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line-soft">
                {usageReport.attribution.map((row) => {
                  const est = row.source === 'estimated'
                  const prefix = est ? '~' : ''
                  const costText =
                    row.billing.kind === 'api_metered_usd'
                      ? row.billing.usd != null
                        ? `${prefix}$${row.billing.usd.toFixed(2)}`
                        : t('quota.priceUnknownTokensOnly')
                      : row.billing.estimated_usd != null
                        ? `${t('engines.billingIncluded')} (~$${row.billing.estimated_usd.toFixed(2)})`
                        : t('engines.billingIncluded')

                  return (
                    <tr
                      key={row.row_key}
                      data-attribution-row={row.row_key}
                      data-source={row.source}
                      className={row.session_id ? 'cursor-pointer hover:bg-hover' : ''}
                      onClick={() => {
                        if (row.session_id) {
                          setActiveView('chat')
                          void selectSession(row.session_id)
                        }
                      }}
                    >
                      <td className="py-2.5 pr-3">
                        <div className="flex items-center gap-2">
                          {row.session_id ? (
                            <button
                              type="button"
                              data-jump-session={row.session_id}
                              title={t('engines.jumpToSession')}
                              onClick={(e) => {
                                e.stopPropagation()
                                setActiveView('chat')
                                void selectSession(row.session_id!)
                              }}
                              className="hx-focus cursor-pointer rounded-[var(--r-xs)] font-medium text-accent-ink hover:underline"
                            >
                              {row.label}
                            </button>
                          ) : (
                            <span className="font-medium text-ink">{row.label}</span>
                          )}
                          {row.workspace_display_name && (
                            <Badge variant="line">
                              {readableWorkspaceDisplayName(
                                row.workspace_display_name,
                                t('chat.workspaceBoundLabel'),
                              )}
                            </Badge>
                          )}
                        </div>
                      </td>
                      <td className="py-2.5 pr-3 text-right font-mono tabular-nums text-ink-2">
                        {prefix}
                        {fmtCompact(row.input_tokens)}
                      </td>
                      <td className="py-2.5 pr-3 text-right font-mono tabular-nums text-ink-2">
                        {prefix}
                        {fmtCompact(row.output_tokens)}
                      </td>
                      <td className="py-2.5 pr-3 text-right font-mono tabular-nums text-ink-2">
                        {row.cache_hit_ratio != null ? `${prefix}${Math.round(row.cache_hit_ratio * 100)}%` : '—'}
                      </td>
                      <td className="py-2.5 pr-3 text-right font-mono tabular-nums text-ink-2">
                        {row.avg_tok_per_sec != null ? `${prefix}${row.avg_tok_per_sec.toFixed(1)}` : '—'}
                      </td>
                      <td className="py-2.5 text-right font-mono tabular-nums text-ink">{costText}</td>
                    </tr>
                  )
                })}
              </tbody>
            </table>
          ) : (
            <Empty icon="chart-column" title={t('engines.usageEmpty')} />
          )}
        </CardContent>
      </Card>
    </section>
  )
}
