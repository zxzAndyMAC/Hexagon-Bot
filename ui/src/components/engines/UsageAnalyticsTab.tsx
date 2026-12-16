// Usage & Cost Analytics Tab (P0-3): 5h/7d dual-window subscription cards, 4 KPI cards,
// single-hue stacked AreaChart, and 3-dimension attribution table with click-to-jump.
import { useMemo } from 'react'
import { useTranslation } from 'react-i18next'
import { Area, AreaChart, CartesianGrid, XAxis, YAxis } from 'recharts'
import type { QuotaWindow, UsageAttributionDimension, UsageWindow } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceDisplayName } from '@/lib/workspaceScope'
import { partitionQuotaWindows } from '@/lib/quotaWindows'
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

export function UsageAnalyticsTab() {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const quotaWindows = useAppStore((s) => s.quotaWindows)
  const usageWindow = useAppStore((s) => s.usageWindow)
  const usageDimension = useAppStore((s) => s.usageDimension)
  const usageReport = useAppStore((s) => s.usageReport)
  const setUsageWindow = useAppStore((s) => s.setUsageWindow)
  const setUsageDimension = useAppStore((s) => s.setUsageDimension)
  const exportUsageReport = useAppStore((s) => s.exportUsageReport)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const selectSession = useAppStore((s) => s.selectSession)

  const { vendorWindows } = useMemo(() => partitionQuotaWindows(quotaWindows), [quotaWindows])

  const groupedVendorWindows = useMemo(() => {
    const map = new Map<string, QuotaWindow[]>()
    for (const w of vendorWindows) {
      if (!w.backend_id) continue
      const list = map.get(w.backend_id) ?? []
      list.push(w)
      map.set(w.backend_id, list)
    }
    return Array.from(map.entries()).map(([backendId, windows]) => {
      const backend = backends.find((b) => b.backend_id === backendId)
      return {
        backendId,
        backend,
        displayName: backend?.display_name ?? backendId,
        windows: windows.slice(0, 3),
      }
    })
  }, [vendorWindows, backends])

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

  return (
    <section aria-label={t('engines.sectionUsage')} className="flex flex-col gap-4" data-slot="usage-analytics-tab">
      {/* 5h / 7d Subscription Quota Window Cards */}
      {groupedVendorWindows.length > 0 && (
        <div
          className="grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-3"
          data-slot="subscription-quota-cards"
        >
          {groupedVendorWindows.map((group) => (
            <Card key={group.backendId} className="gap-3 p-4" data-subscription-quota-card={group.backendId}>
              <div className="flex items-center justify-between gap-2">
                <div className="flex min-w-0 items-center gap-2">
                  <ProviderIcon iconKey={iconKeyForBackendStatus(group.backend ?? { backend_id: group.backendId })} size={20} />
                  <span className="truncate text-[13px] font-semibold text-ink">{group.displayName}</span>
                </div>
                <Badge variant="neutral">
                  {t(`quota.trust.${group.windows[0]?.trust_tier ?? 'estimated'}`)}
                </Badge>
              </div>
              <div className="flex flex-col gap-2.5">
                {group.windows.map((w) => {
                  const pct =
                    w.remaining_bps != null
                      ? Math.max(0, Math.min(100, Math.round(w.remaining_bps / 100)))
                      : null
                  const est = w.trust_tier === 'estimated'
                  return (
                    <div key={`${w.backend_id}-${w.window_id}`} className="flex flex-col gap-1">
                      <div className="flex items-center justify-between text-[11.5px]">
                        <span className="font-mono text-ink-2">{formatWindowDuration(w)}</span>
                        <span className="font-mono tabular-nums text-ink">
                          {pct != null ? `${est ? '~' : ''}${pct}%` : '—'}
                          {w.reset_at_ms != null && (
                            <span className="ml-1.5 text-[10.5px] text-ink-3">
                              {fmtTime(w.reset_at_ms)}
                            </span>
                          )}
                        </span>
                      </div>
                      <div className="h-[3px] w-full overflow-hidden rounded-full bg-inset">
                        <div
                          className={`h-full rounded-full transition-[width] duration-200 ${quotaBarToneClass(pct ?? 100)}`}
                          style={{ width: `${pct ?? 0}%` }}
                        />
                      </div>
                    </div>
                  )
                })}
              </div>
            </Card>
          ))}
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
            <div className="font-mono text-[22px] font-semibold tracking-[-.02em] text-ink tabular-nums">
              {kpi.live_tok_per_sec != null ? `${kpi.live_tok_per_sec.toFixed(1)} tok/s` : '—'}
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
            <span className="font-mono text-[12px] text-ink-3 tabular-nums">
              {t('engines.kpiAvgTtft', { ms: kpi.avg_ttft_ms })}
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
                        : '—'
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
