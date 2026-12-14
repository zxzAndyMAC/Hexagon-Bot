// View 3: Engines & Usage Center (interaction.md §3.3).
// Upper half: Unified engine probe (D09 3-axis orthogonal state -> 4 primary states + fine-grained
// ambiguous/blocked/unknown sub-badges) + contextual install/OAuth/API-key guide drawer.
// Lower half: token-monitor parity analytics (1h/24h/7d/30d, CSV/JSON export, 4 KPI cards with ~
// on estimated metrics, Recharts stacked chart using --chart-1/2/3, 3-dimension attribution table
// with click-to-jump into View 1 session).
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Area, AreaChart, CartesianGrid, XAxis, YAxis } from 'recharts'
import type {
  AgentBackendStatus,
  BackendKind,
  BackendUiPrimaryState,
  BackendUiSubBadge,
  InstallGuidePlan,
  ProtocolError,
  UsageAttributionDimension,
  UsageWindow,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { toastOk } from '@/toast'
import { iconKeyForBackend } from '@/providerIcons'
import { Icon, type IconName } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Progress } from '@/components/ui/progress'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Field, Input } from '@/components/ui/input'
import { Empty } from '@/components/ui/empty'
import { InlineError } from '@/components/ui/inline-error'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'
import {
  ChartContainer,
  ChartLegend,
  ChartLegendContent,
  ChartTooltip,
  ChartTooltipContent,
  type ChartConfig,
} from '@/components/ui/chart'

function fmtCompact(n: number): string {
  if (n >= 1_000_000) return `${(n / 1_000_000).toFixed(2)}M`
  if (n >= 1_000) return `${(n / 1_000).toFixed(1)}k`
  return String(Math.round(n))
}

function fmtTime(ms: number): string {
  try {
    return new Date(ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
  } catch {
    return ''
  }
}

function primaryBadgeMeta(
  state: BackendUiPrimaryState,
  t: (k: string) => string,
): { variant: 'ok' | 'warn' | 'err' | 'neutral'; icon: IconName; label: string; dot: 'on' | 'warn' | 'err' | 'off' } {
  switch (state) {
    case 'ready':
      return { variant: 'ok', icon: 'circle-check', label: t('engines.stateReady'), dot: 'on' }
    case 'unauthenticated':
      return { variant: 'warn', icon: 'key', label: t('engines.stateUnauthenticated'), dot: 'warn' }
    case 'not_installed':
      return { variant: 'neutral', icon: 'install', label: t('engines.stateNotInstalled'), dot: 'off' }
    case 'quota_exhausted':
      return { variant: 'err', icon: 'warn', label: t('engines.stateQuotaExhausted'), dot: 'err' }
  }
}

function subBadgeMeta(
  badge: BackendUiSubBadge,
  t: (k: string) => string,
): { variant: 'warn' | 'err' | 'flag' | 'info' | 'neutral'; label: string } {
  switch (badge) {
    case 'ambiguous_binary':
      return { variant: 'warn', label: t('engines.badgeAmbiguous') }
    case 'blocked_signature':
      return { variant: 'err', label: t('engines.badgeBlocked') }
    case 'protocol_incompatible':
      return { variant: 'err', label: t('engines.badgeIncompatible') }
    case 'auth_unknown':
      return { variant: 'flag', label: t('engines.badgeAuthUnknown') }
    case 'auth_expired':
      return { variant: 'warn', label: t('engines.badgeAuthExpired') }
    case 'degraded':
      return { variant: 'warn', label: t('engines.badgeDegraded') }
    case 'installing':
      return { variant: 'info', label: t('engines.badgeInstalling') }
    case 'authenticating':
      return { variant: 'info', label: t('engines.badgeAuthenticating') }
  }
}

function triggerFileDownload(filename: string, mimeType: string, content: string): void {
  if (typeof document === 'undefined' || typeof URL === 'undefined' || typeof URL.createObjectURL !== 'function') {
    return
  }
  const blob = new Blob([content], { type: mimeType })
  const url = URL.createObjectURL(blob)
  const a = document.createElement('a')
  a.href = url
  a.download = filename
  a.click()
  setTimeout(() => URL.revokeObjectURL(url), 1000)
}

export function EnginesUsageView() {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const backendFilter = useAppStore((s) => s.backendFilter)
  const probingBackends = useAppStore((s) => s.probingBackends)
  const setBackendFilter = useAppStore((s) => s.setBackendFilter)
  const probeAllBackends = useAppStore((s) => s.probeAllBackends)
  const guideBackend = useAppStore((s) => s.guideBackend)
  const bindBackendCredential = useAppStore((s) => s.bindBackendCredential)

  const usageWindow = useAppStore((s) => s.usageWindow)
  const usageDimension = useAppStore((s) => s.usageDimension)
  const usageReport = useAppStore((s) => s.usageReport)
  const setUsageWindow = useAppStore((s) => s.setUsageWindow)
  const setUsageDimension = useAppStore((s) => s.setUsageDimension)
  const exportUsageReport = useAppStore((s) => s.exportUsageReport)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const selectSession = useAppStore((s) => s.selectSession)

  const [guideTarget, setGuideTarget] = useState<AgentBackendStatus | null>(null)
  const [installPlan, setInstallPlan] = useState<InstallGuidePlan | null>(null)
  const [keychainEnrollment, setKeychainEnrollment] = useState<{ keychain_service: string; account_hint: string } | null>(null)
  const [credentialHandleInput, setCredentialHandleInput] = useState('')
  const [redactedFingerprintInput, setRedactedFingerprintInput] = useState('')
  const [guideError, setGuideError] = useState<ProtocolError | null>(null)
  const [guideNotice, setGuideNotice] = useState<string | null>(null)
  const [guideBusy, setGuideBusy] = useState(false)

  const filteredBackends = useMemo(() => {
    if (!backendFilter) return backends
    return backends.filter((b) => b.kind === backendFilter)
  }, [backends, backendFilter])

  const openGuide = async (backend: AgentBackendStatus) => {
    setGuideTarget(backend)
    setInstallPlan(null)
    setKeychainEnrollment(null)
    setCredentialHandleInput('')
    setRedactedFingerprintInput('')
    setGuideError(null)
    setGuideNotice(null)
    if (backend.ui_status.primary === 'not_installed' && backend.orthogonal.installation.kind === 'missing') {
      setGuideBusy(true)
      try {
        const res = await guideBackend(backend.backend_id, { kind: 'request_install_plan' })
        if (!res.ok) {
          setGuideError(res.error)
        } else if (res.result.kind === 'install_plan_ready') {
          setInstallPlan(res.result.plan)
        }
      } finally {
        setGuideBusy(false)
      }
    }
  }

  const handleRequestInstallPlan = async () => {
    if (!guideTarget) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      const res = await guideBackend(guideTarget.backend_id, { kind: 'request_install_plan' })
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      if (res.result.kind === 'install_plan_ready') {
        setInstallPlan(res.result.plan)
      }
    } finally {
      setGuideBusy(false)
    }
  }

  const handleConfirmInstall = async () => {
    if (!guideTarget || !installPlan) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      const res = await guideBackend(guideTarget.backend_id, { kind: 'confirm_install', plan_id: installPlan.plan_id })
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      toastOk(t('engines.guideInstallStarted'))
      setGuideTarget(null)
    } finally {
      setGuideBusy(false)
    }
  }

  const handlePinPath = async (binaryPath: string) => {
    if (!guideTarget) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      const res = await guideBackend(guideTarget.backend_id, { kind: 'pin_binary_path', binary_path: binaryPath })
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      toastOk(t('common.saved'))
      setGuideTarget(null)
    } finally {
      setGuideBusy(false)
    }
  }

  const handleStartOAuth = async () => {
    if (!guideTarget) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      // W1W-RECHECK Defect 1: NEVER show success toast or close dialog when StartOAuthLogin fails
      // (e.g. Unsupported on daemon). Surface structured error honestly instead.
      const res = await guideBackend(guideTarget.backend_id, { kind: 'start_oauth_login' })
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      toastOk(t('engines.guideOAuthLaunched'))
      setGuideTarget(null)
    } finally {
      setGuideBusy(false)
    }
  }

  const handleStartPtyLogin = async () => {
    if (!guideTarget) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      const res = await guideBackend(guideTarget.backend_id, { kind: 'start_pty_login' })
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      if (res.result.kind === 'pty_login_opened') {
        setGuideNotice(t('engines.guidePtyOpened', { sessionId: res.result.pty_session_id }))
      }
    } finally {
      setGuideBusy(false)
    }
  }

  const handleOpenKeychainPrompt = async () => {
    if (!guideTarget) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      const res = await guideBackend(guideTarget.backend_id, {
        kind: 'open_keychain_prompt',
        service_label: guideTarget.display_name,
      })
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      if (res.result.kind === 'keychain_enrollment_required') {
        setKeychainEnrollment({
          keychain_service: res.result.keychain_service,
          account_hint: res.result.account_hint,
        })
      }
    } finally {
      setGuideBusy(false)
    }
  }

  const handleBindCredential = async () => {
    if (!guideTarget) return
    const handleId = credentialHandleInput.trim()
    const fingerprint = redactedFingerprintInput.trim()
    if (!handleId || !fingerprint) return
    setGuideBusy(true)
    setGuideError(null)
    setGuideNotice(null)
    try {
      // W1W-RECHECK Defect 1: NEVER forge placeholder credential handles (`kc_<id>_<ts>`) or derive
      // fingerprints from plaintext secrets in the renderer. Submit only host/Keychain-issued opaque
      // references, and NEVER clear inputs or emit a success toast when binding fails.
      const res = await bindBackendCredential(guideTarget.backend_id, handleId, fingerprint)
      if (!res.ok) {
        setGuideError(res.error)
        return
      }
      setCredentialHandleInput('')
      setRedactedFingerprintInput('')
      toastOk(t('common.saved'))
      setGuideTarget(null)
    } finally {
      setGuideBusy(false)
    }
  }

  const handleExport = async (format: 'csv' | 'json') => {
    const payload = await exportUsageReport(format)
    if (!payload) return
    triggerFileDownload(payload.filename, payload.mime_type, payload.content)
    toastOk(t('engines.exportDone', { filename: payload.filename, count: payload.row_count }))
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
    <div data-slot="engines-usage-view" className="flex h-full flex-col overflow-y-auto p-6">
      <div className="mx-auto flex w-full max-w-[1040px] flex-col gap-6">
        {/* UPPER HALF: Unified Engine Probe & Onboarding */}
        <section aria-label={t('engines.sectionBackends')} className="flex flex-col gap-3">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <h1 className="text-[18px] font-semibold tracking-[-.01em] text-ink">
              {t('engines.sectionBackends')}
            </h1>
            <div className="flex flex-wrap items-center gap-2">
              <Segmented
                value={backendFilter ?? 'all'}
                onValueChange={(v) => setBackendFilter(v === 'all' ? null : (v as BackendKind))}
                aria-label={t('engines.sectionBackends')}
              >
                <SegmentedItem value="all">{t('engines.filterAll')}</SegmentedItem>
                <SegmentedItem value="cli">{t('engines.filterCli')}</SegmentedItem>
                <SegmentedItem value="acp">{t('engines.filterAcp')}</SegmentedItem>
                <SegmentedItem value="direct_llm">{t('engines.filterApi')}</SegmentedItem>
              </Segmented>

              <Button
                size="sm"
                variant="primary"
                loading={probingBackends}
                data-probe-all-btn
                onClick={() => void probeAllBackends()}
              >
                <Icon name="refresh" size={13} />
                {probingBackends ? t('engines.probing') : t('engines.probeAll')}
              </Button>
            </div>
          </div>

          <div className="grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-3" data-slot="backend-grid">
            {filteredBackends.map((b) => {
              const pMeta = primaryBadgeMeta(b.ui_status.primary, t)
              const quotaEst = b.quota?.source === 'estimated'
              return (
                <Card key={b.backend_id} data-backend-card={b.backend_id} data-primary-state={b.ui_status.primary}>
                  <CardHeader className="flex flex-row items-start justify-between gap-2 pb-2">
                    <div className="flex min-w-0 items-center gap-2.5">
                      <ProviderIcon iconKey={iconKeyForBackend(b.backend_id)} size={28} />
                      <div className="min-w-0">
                        <CardTitle className="truncate">{b.display_name}</CardTitle>
                        <div className="flex items-center gap-1.5 text-[11.5px] text-ink-3">
                          <span className="font-mono uppercase">{b.kind}</span>
                          <span>·</span>
                          <span>
                            {b.orthogonal.privilege_boundary === 'local_user_privilege'
                              ? t('engines.privilegeLocal')
                              : t('engines.privilegeHelper')}
                          </span>
                        </div>
                      </div>
                    </div>
                    <Badge variant={pMeta.variant}>
                      <Dot tone={pMeta.dot} />
                      <Icon name={pMeta.icon} size={11} />
                      {pMeta.label}
                    </Badge>
                  </CardHeader>

                  <CardContent className="flex flex-col gap-2.5 pt-0">
                    {/* Fine-grained D09 orthogonal sub-badges (ambiguous / blocked / unknown / etc.) */}
                    {(b.ui_status.sub_badges.length > 0 || b.orthogonal.protocol.kind === 'unknown') && (
                      <div className="flex flex-wrap gap-1.5" data-sub-badges>
                        {b.ui_status.sub_badges.map((sb) => {
                          const meta = subBadgeMeta(sb, t)
                          return (
                            <Badge key={sb} variant={meta.variant} data-sub-badge={sb}>
                              {meta.label}
                            </Badge>
                          )
                        })}
                        {b.orthogonal.protocol.kind === 'unknown' && (
                          <Badge variant="line" data-protocol-unknown>
                            {t('engines.axisProtocol')}: {t('common.unknown')}
                          </Badge>
                        )}
                      </div>
                    )}

                    {/* D09 3-Axis summary */}
                    <div className="grid grid-cols-3 gap-1 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11px]">
                      <div>
                        <div className="text-ink-3">{t('engines.axisInstall')}</div>
                        <div className="font-mono font-medium text-ink">{b.orthogonal.installation.kind}</div>
                      </div>
                      <div>
                        <div className="text-ink-3">{t('engines.axisAuth')}</div>
                        <div className="font-mono font-medium text-ink">{b.orthogonal.auth}</div>
                      </div>
                      <div>
                        <div className="text-ink-3">{t('engines.axisProtocol')}</div>
                        <div className="font-mono font-medium text-ink">{b.orthogonal.protocol.kind}</div>
                      </div>
                    </div>

                    {b.quota && b.quota.remaining_percent != null && (
                      <div className="flex flex-col gap-1">
                        <div className="flex items-center justify-between text-[11.5px]">
                          <span className="text-ink-3">{t('sidebar.usageCardQuota')}</span>
                          <span className="font-mono text-ink tabular-nums">
                            {quotaEst ? '~' : ''}
                            {Math.round(b.quota.remaining_percent)}%
                          </span>
                        </div>
                        <Progress
                          value={b.quota.remaining_percent}
                          tone={b.quota.remaining_percent <= 10 ? 'cap' : b.quota.remaining_percent <= 25 ? 'warn' : 'accent'}
                          aria-label={b.display_name}
                        />
                      </div>
                    )}

                    <div className="mt-auto flex items-center justify-between pt-1">
                      <span className="font-mono text-[11px] text-ink-3">
                        {t('engines.lastProbed', { time: fmtTime(b.orthogonal.inspected_at_ms) })}
                      </span>
                      <Button size="xs" data-open-guide-btn={b.backend_id} onClick={() => void openGuide(b)}>
                        {b.ui_status.primary === 'not_installed'
                          ? t('engines.actionInstall')
                          : b.ui_status.primary === 'unauthenticated'
                            ? b.kind === 'direct_llm'
                              ? t('engines.actionBindKey')
                              : t('engines.actionLogin')
                            : t('engines.actionGuide')}
                      </Button>
                    </div>
                  </CardContent>
                </Card>
              )
            })}
          </div>
        </section>

        {/* LOWER HALF: Usage & Cost Analytics (token-monitor parity) */}
        <section aria-label={t('engines.sectionUsage')} className="flex flex-col gap-4 border-t border-line pt-5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <h2 className="text-[18px] font-semibold tracking-[-.01em] text-ink">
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
              {/* KPI 1: Live Throughput + 24-pt sparkline */}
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
                        className="flex-1 rounded-[1px] bg-primary opacity-75"
                        style={{ height: `${Math.max(15, Math.round((val / sparkMax) * 100))}%` }}
                      />
                    ))}
                  </div>
                )}
              </Card>

              {/* KPI 2: Total Tokens & Cost (~ when estimated) */}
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

              {/* KPI 3: Primary Engine Quota */}
              <Card className="gap-2 p-4">
                <span className="text-[12px] text-ink-3">{t('engines.kpiPrimaryQuota')}</span>
                {kpi.primary_quota && kpi.primary_quota.remaining_percent != null ? (
                  <>
                    <div className="font-mono text-[22px] font-semibold tracking-[-.02em] text-ink tabular-nums">
                      {kpi.primary_quota.source === 'estimated' ? '~' : ''}
                      {Math.round(kpi.primary_quota.remaining_percent)}%
                    </div>
                    <Progress
                      value={kpi.primary_quota.remaining_percent}
                      tone={kpi.primary_quota.remaining_percent <= 20 ? 'warn' : 'accent'}
                      aria-label={t('engines.kpiPrimaryQuota')}
                    />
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

              {/* KPI 4: Cache Hit Ratio + Avg TTFT */}
              <Card className="gap-2 p-4">
                <span className="text-[12px] text-ink-3">{t('engines.kpiCacheHit')}</span>
                <div className="font-mono text-[22px] font-semibold tracking-[-.02em] text-ink tabular-nums">
                  {kpi.cache_hit_ratio != null ? `${Math.round(kpi.cache_hit_ratio * 100)}%` : '—'}
                </div>
                <span className="font-mono text-[12px] text-ink-3 tabular-nums">
                  {t('engines.kpiAvgTtft', { ms: kpi.avg_ttft_ms })}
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
                                <Badge variant="line">{row.workspace_display_name}</Badge>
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
                          <td className="py-2.5 text-right font-mono tabular-nums text-ink">
                            {costText}
                          </td>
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
      </div>

      {/* Contextual Engine Setup / Install / Auth / Keychain Guide Dialog */}
      <Dialog open={guideTarget !== null} onOpenChange={(o) => { if (!o) setGuideTarget(null) }}>
        <DialogContent className="w-[min(520px,calc(100vw-32px))]" data-slot="engine-guide-dialog">
          {guideTarget && (
            <>
              <DialogHeader>
                <ProviderIcon iconKey={iconKeyForBackend(guideTarget.backend_id)} size={28} />
                <DialogTitle>{t('engines.guideTitle', { name: guideTarget.display_name })}</DialogTitle>
              </DialogHeader>
              <DialogDescription>
                {guideTarget.kind.toUpperCase()} · {guideTarget.orthogonal.installation.kind} / {guideTarget.orthogonal.auth} / {guideTarget.orthogonal.protocol.kind}
              </DialogDescription>

              {guideError && (
                <InlineError
                  data-slot="engine-guide-error"
                  title={guideError.message}
                  code={guideError.code}
                />
              )}

              {guideNotice && (
                <div
                  role="status"
                  data-slot="engine-guide-notice"
                  className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2"
                >
                  {guideNotice}
                </div>
              )}

              {/* Ambiguous binary path pinning */}
              {guideTarget.orthogonal.installation.kind === 'ambiguous' && (
                <div className="flex flex-col gap-2 rounded-[var(--r-card)] bg-inset p-3">
                  <div className="text-[12.5px] font-medium text-ink">{t('engines.guideAmbiguousTitle')}</div>
                  {guideTarget.orthogonal.installation.candidate_paths.map((p) => (
                    <div key={p} className="flex items-center justify-between gap-2">
                      <code className="truncate font-mono text-[11.5px] text-ink-2">{p}</code>
                      <Button
                        size="xs"
                        variant="primary"
                        loading={guideBusy}
                        data-guide-pin-path={p}
                        onClick={() => void handlePinPath(p)}
                      >
                        {t('engines.guidePinPath')}
                      </Button>
                    </div>
                  ))}
                </div>
              )}

              {/* Install Plan */}
              {installPlan ? (
                <div className="flex flex-col gap-1.5 rounded-[var(--r-card)] bg-inset p-3 text-[12px]">
                  <div className="font-medium text-ink">{t('engines.guideInstallPlanTitle')}</div>
                  <div className="text-ink-2">
                    <span className="text-ink-3">{t('engines.guideSource')}: </span>
                    <span className="font-mono">{installPlan.official_source_url}</span>
                  </div>
                  <div className="text-ink-2">
                    <span className="text-ink-3">{t('engines.guideTargetDir')}: </span>
                    <span className="font-mono">{installPlan.target_dir}</span>
                  </div>
                  <div className="text-ink-2">
                    <span className="text-ink-3">{t('engines.guideCommand')}: </span>
                    <code className="font-mono text-ink">{installPlan.display_command}</code>
                  </div>
                  <div className="text-ink-3">{installPlan.signature_verification_hint}</div>
                  <div className="pt-1">
                    <Button
                      size="sm"
                      variant="primary"
                      loading={guideBusy}
                      data-guide-confirm-install
                      onClick={() => void handleConfirmInstall()}
                    >
                      {t('engines.guideConfirmInstall')}
                    </Button>
                  </div>
                </div>
              ) : (
                <div className="flex flex-wrap gap-2">
                  <Button
                    size="sm"
                    loading={guideBusy}
                    data-guide-request-install
                    onClick={() => void handleRequestInstallPlan()}
                  >
                    <Icon name="install" size={13} />
                    {t('engines.actionInstall')}
                  </Button>
                  <Button
                    size="sm"
                    loading={guideBusy}
                    data-guide-oauth-btn
                    onClick={() => void handleStartOAuth()}
                  >
                    <Icon name="web" size={13} />
                    {t('engines.guideOAuth')}
                  </Button>
                  <Button
                    size="sm"
                    loading={guideBusy}
                    data-guide-pty-btn
                    onClick={() => void handleStartPtyLogin()}
                  >
                    <Icon name="terminal" size={13} />
                    {t('engines.guidePtyLogin')}
                  </Button>
                  <Button
                    size="sm"
                    loading={guideBusy}
                    data-guide-keychain-btn
                    onClick={() => void handleOpenKeychainPrompt()}
                  >
                    <Icon name="key" size={13} />
                    {t('engines.guideKeychainEnroll')}
                  </Button>
                </div>
              )}

              {keychainEnrollment && (
                <div
                  role="note"
                  data-slot="engine-keychain-enrollment"
                  className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2"
                >
                  {t('engines.guideKeychainEnrollmentHint', {
                    service: keychainEnrollment.keychain_service,
                    account: keychainEnrollment.account_hint,
                  })}
                </div>
              )}

              {/* Opaque Keychain Credential Reference Binding (zero forged handles, zero plaintext secrets) */}
              <form
                className="flex flex-col gap-2.5 border-t border-line-soft pt-3"
                onSubmit={(e) => {
                  e.preventDefault()
                  void handleBindCredential()
                }}
              >
                <Field label={t('engines.guideCredentialHandleLabel')} help={t('engines.guideCredentialHandleHelp')}>
                  <Input
                    type="text"
                    autoComplete="off"
                    data-guide-credential-handle
                    value={credentialHandleInput}
                    onChange={(e) => setCredentialHandleInput(e.target.value)}
                    placeholder={t('engines.guideCredentialHandlePlaceholder')}
                    className="font-mono text-[12px]"
                  />
                </Field>
                <Field label={t('engines.guideCredentialFingerprintLabel')}>
                  <Input
                    type="text"
                    autoComplete="off"
                    data-guide-credential-fingerprint
                    value={redactedFingerprintInput}
                    onChange={(e) => setRedactedFingerprintInput(e.target.value)}
                    placeholder={t('engines.guideCredentialFingerprintPlaceholder')}
                    className="font-mono text-[12px]"
                  />
                </Field>
                <DialogFooter>
                  <Button size="sm" variant="ghost" onClick={() => setGuideTarget(null)}>
                    {t('common.close')}
                  </Button>
                  <Button
                    type="submit"
                    size="sm"
                    variant="primary"
                    loading={guideBusy}
                    data-guide-credential-submit
                    disabled={!credentialHandleInput.trim() || !redactedFingerprintInput.trim()}
                  >
                    <Icon name="key" size={13} />
                    {t('engines.guideCredentialSubmit')}
                  </Button>
                </DialogFooter>
              </form>
            </>
          )}
        </DialogContent>
      </Dialog>
    </div>
  )
}
