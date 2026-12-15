// View 3: Engines & Usage Center (interaction.md §3.3; W1-UX-POLISH P0-2).
// Upper half: Clean human-friendly engine cards (brand icon, display name, 1 plain-language status
// pill, quota/speed bar, 1 primary CTA, diagnostics tucked in Collapsible) + state-contextualized
// onboarding modal hiding raw 3-axis enums and Keychain inputs until explicitly needed.
// Lower half: token-monitor parity analytics (1h/24h/7d/30d, CSV/JSON export, 4 KPI cards with ~
// on estimated metrics, Recharts stacked chart using --chart-1/2/3, 3-dimension attribution table
// with click-to-jump into View 1 session).
import { useMemo, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Area, AreaChart, CartesianGrid, XAxis, YAxis } from 'recharts'
import type {
  AgentBackendStatus,
  AuthState,
  BackendKind,
  BackendUiPrimaryState,
  BackendUiSubBadge,
  InstallGuidePlan,
  InstallationState,
  McpServerState,
  ProtocolError,
  ProtocolState,
  SkillScope,
  UsageAttributionDimension,
  UsageWindow,
} from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { readableWorkspaceDisplayName } from '@/lib/workspaceScope'
import { toastOk } from '@/toast'
import { formatBytes } from '@/lib/formatBytes'
import { iconKeyForBackend } from '@/providerIcons'
import { Icon, type IconName } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { EnginesToolbarAndUpdates } from './EnginesToolbarAndUpdates'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Card, CardContent, CardHeader, CardTitle } from '@/components/ui/card'
import { Progress } from '@/components/ui/progress'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Field, Input } from '@/components/ui/input'
import { Empty } from '@/components/ui/empty'
import { InlineError } from '@/components/ui/inline-error'
import { Collapsible, CollapsibleContent, CollapsibleTrigger } from '@/components/ui/collapsible'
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

function installStateLabel(state: InstallationState, t: (k: string) => string): string {
  switch (state.kind) {
    case 'available':
      return t('engines.diagInstallAvailable')
    case 'missing':
      return t('engines.diagInstallMissing')
    case 'ambiguous':
      return t('engines.badgeAmbiguous')
    case 'blocked':
      return t('engines.badgeBlocked')
  }
}

function authStateLabel(state: AuthState, t: (k: string) => string): string {
  switch (state) {
    case 'authenticated':
      return t('engines.diagAuthAuthenticated')
    case 'configured':
      return t('engines.diagAuthConfigured')
    case 'signed_out':
      return t('engines.stateUnauthenticated')
    case 'expired':
      return t('engines.badgeAuthExpired')
    case 'not_required':
      return t('engines.diagAuthNotRequired')
    case 'unknown':
      return t('common.unknown')
  }
}

function protocolStateLabel(state: ProtocolState, t: (k: string) => string): string {
  switch (state.kind) {
    case 'cli':
      return t('engines.filterCli')
    case 'acp':
      return t('engines.filterAcp')
    case 'incompatible':
      return t('engines.badgeIncompatible')
    case 'unknown':
      return t('common.unknown')
  }
}

function guideSummaryCopy(backend: AgentBackendStatus, t: (k: string) => string): string {
  if (backend.ui_status.primary === 'not_installed') {
    if (backend.orthogonal.installation.kind === 'ambiguous') {
      return t('engines.guideDescAmbiguous')
    }
    return t('engines.guideDescNotInstalled')
  }
  if (backend.ui_status.primary === 'quota_exhausted') {
    return t('engines.guideDescQuota')
  }
  if (backend.ui_status.primary === 'ready') {
    return t('engines.guideDescReady')
  }
  if (backend.kind === 'direct_llm') {
    return t('engines.guideDescApiKey')
  }
  return t('engines.guideDescCliAuth')
}

function mcpStateMeta(
  state: McpServerState,
  t: (k: string) => string,
): { variant: 'ok' | 'info' | 'warn' | 'err' | 'neutral'; dot: 'on' | 'info' | 'warn' | 'err' | 'off'; label: string } {
  switch (state.kind) {
    case 'dormant':
      return { variant: 'neutral', dot: 'off', label: t('mcp.stateDormant') }
    case 'starting':
      return { variant: 'info', dot: 'info', label: t('mcp.stateStarting') }
    case 'warm':
      return { variant: 'ok', dot: 'on', label: t('mcp.stateWarm') }
    case 'draining':
      return { variant: 'warn', dot: 'warn', label: t('mcp.stateDraining') }
    case 'tripped':
      return { variant: 'err', dot: 'err', label: t('mcp.stateTripped') }
  }
}

function skillScopeLabel(scope: SkillScope, t: (k: string) => string): string {
  switch (scope.kind) {
    case 'global':
      return t('skills.scopeGlobal')
    case 'workspace':
      return t('skills.scopeWorkspace')
    case 'bot':
      return t('skills.scopeBot')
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
  const mcpServers = useAppStore((s) => s.mcpServers)
  const mcpControllingId = useAppStore((s) => s.mcpControllingId)
  const refreshMcpServers = useAppStore((s) => s.refreshMcpServers)
  const controlMcpServer = useAppStore((s) => s.controlMcpServer)
  const skillManifests = useAppStore((s) => s.skillManifests)
  const hasWorkspaceSkills = skillManifests.some((sk) => sk.scope.kind === 'workspace')
  const refreshSkills = useAppStore((s) => s.refreshSkills)

  const [guideTarget, setGuideTarget] = useState<AgentBackendStatus | null>(null)
  const [installPlan, setInstallPlan] = useState<InstallGuidePlan | null>(null)
  const [keychainEnrollment, setKeychainEnrollment] = useState<{ keychain_service: string; account_hint: string } | null>(null)
  const [credentialHandleInput, setCredentialHandleInput] = useState('')
  const [redactedFingerprintInput, setRedactedFingerprintInput] = useState('')
  const [guideError, setGuideError] = useState<ProtocolError | null>(null)
  const [guideNotice, setGuideNotice] = useState<string | null>(null)
  const [guideBusy, setGuideBusy] = useState(false)
  const [guideAdvancedOpen, setGuideAdvancedOpen] = useState(false)
  const [expandedDiagnostics, setExpandedDiagnostics] = useState<Record<string, boolean>>({})
  const [engineSearch, setEngineSearch] = useState('')
  const enginesActiveTab = useAppStore((s) => s.enginesActiveTab)
  const enginesFilter = useAppStore((s) => s.enginesFilter)
  const enginesViewMode = useAppStore((s) => s.enginesViewMode)

  const filteredBackends = useMemo(() => {
    const q = engineSearch.trim().toLowerCase()
    return backends.filter((b) => {
      if (backendFilter && b.kind !== backendFilter) return false
      if (enginesFilter === 'ready' && b.ui_status.primary !== 'ready') return false
      if (enginesFilter === 'action_needed' && b.ui_status.primary === 'ready') return false
      if (enginesFilter === 'acp' && b.kind !== 'acp') return false
      if (enginesFilter === 'cli' && b.kind !== 'cli') return false
      if (enginesFilter === 'direct' && b.kind !== 'direct_llm') return false
      if (q && !b.display_name.toLowerCase().includes(q) && !b.backend_id.toLowerCase().includes(q)) {
        return false
      }
      return true
    })
  }, [backends, backendFilter, enginesFilter, engineSearch])

  // Derive per-backend observed average tok/s from usage attribution when available.
  const speedByBackend = useMemo(() => {
    const map = new Map<string, number>()
    for (const row of usageReport?.attribution ?? []) {
      if (row.backend_id && row.avg_tok_per_sec != null && !map.has(row.backend_id)) {
        map.set(row.backend_id, row.avg_tok_per_sec)
      }
    }
    return map
  }, [usageReport])

  const openGuide = async (backend: AgentBackendStatus) => {
    setGuideTarget(backend)
    setInstallPlan(null)
    setKeychainEnrollment(null)
    setCredentialHandleInput('')
    setRedactedFingerprintInput('')
    setGuideError(null)
    setGuideNotice(null)
    setGuideAdvancedOpen(false)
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

  const renderCredentialForm = () => (
    <form
      data-slot="engine-credential-form"
      className="flex flex-col gap-2.5 rounded-[var(--r-sm)] bg-inset p-3 shadow-[inset_0_0_0_1px_var(--line-soft)]"
      onSubmit={(e) => {
        e.preventDefault()
        void handleBindCredential()
      }}
    >
      {keychainEnrollment && (
        <div
          role="note"
          data-slot="engine-keychain-enrollment"
          className="rounded-[var(--r-xs)] bg-surface px-2.5 py-2 text-[12px] text-ink-2"
        >
          {t('engines.guideKeychainEnrollmentHint', {
            service: keychainEnrollment.keychain_service,
            account: keychainEnrollment.account_hint,
          })}
        </div>
      )}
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
      <div className="flex justify-end">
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
      </div>
    </form>
  )

  return (
    <div data-slot="engines-usage-view" className="flex h-full flex-col overflow-y-auto p-6">
      <div className="mx-auto flex w-full max-w-[1040px] flex-col gap-6">
        <EnginesToolbarAndUpdates
          backends={backends}
          searchQuery={engineSearch}
          onSearchChange={setEngineSearch}
        />

        {/* UPPER HALF: Unified Engine Probe & Onboarding (P0-2 calm cards) */}
        {enginesActiveTab !== 'usage' && (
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

          <div
            className={
              enginesViewMode === 'list'
                ? 'flex flex-col gap-2'
                : 'grid grid-cols-1 gap-3 md:grid-cols-2 lg:grid-cols-3'
            }
            data-slot="backend-grid"
          >
            {filteredBackends.map((b) => {
              const pMeta = primaryBadgeMeta(b.ui_status.primary, t)
              const quotaEst = b.quota?.source === 'estimated'
              const avgSpeed = speedByBackend.get(b.backend_id) ?? null
              const diagOpen = Boolean(expandedDiagnostics[b.backend_id])
              const primaryActionLabel =
                b.ui_status.primary === 'not_installed'
                  ? t('engines.actionInstall')
                  : b.ui_status.primary === 'unauthenticated'
                    ? b.kind === 'direct_llm'
                      ? t('engines.actionBindKey')
                      : t('engines.actionLogin')
                    : t('engines.actionGuide')
              const primaryActionVariant =
                b.ui_status.primary === 'not_installed' || b.ui_status.primary === 'unauthenticated'
                  ? 'primary'
                  : 'default'

              return (
                <Card
                  key={b.backend_id}
                  data-backend-card={b.backend_id}
                  data-primary-state={b.ui_status.primary}
                  className="flex flex-col"
                >
                  <CardHeader className="flex flex-row items-center justify-between gap-2 pb-2">
                    <div className="flex min-w-0 items-center gap-2.5">
                      <ProviderIcon iconKey={iconKeyForBackend(b.backend_id)} size={28} />
                      <CardTitle className="truncate">{b.display_name}</CardTitle>
                    </div>
                    <Badge variant={pMeta.variant} data-engine-status-pill>
                      <Dot tone={pMeta.dot} />
                      <Icon name={pMeta.icon} size={11} />
                      {pMeta.label}
                    </Badge>
                  </CardHeader>

                  <CardContent className="flex flex-1 flex-col gap-3 pt-0">
                    {(b.quota?.remaining_percent != null || avgSpeed != null) && (
                      <div className="flex flex-col gap-1.5">
                        <div className="flex items-center justify-between text-[11.5px]">
                          <span className="text-ink-3">
                            {b.quota?.remaining_percent != null
                              ? t('sidebar.usageCardQuota')
                              : t('engines.colSpeed')}
                          </span>
                          <span className="flex items-center gap-2 font-mono text-ink tabular-nums">
                            {avgSpeed != null && (
                              <span className="text-ink-2">{avgSpeed.toFixed(1)} tok/s</span>
                            )}
                            {b.quota?.remaining_percent != null && (
                              <span>
                                {quotaEst ? '~' : ''}
                                {Math.round(b.quota.remaining_percent)}%
                              </span>
                            )}
                          </span>
                        </div>
                        {b.quota?.remaining_percent != null && (
                          <Progress
                            value={b.quota.remaining_percent}
                            tone={
                              b.quota.remaining_percent <= 10
                                ? 'cap'
                                : b.quota.remaining_percent <= 25
                                  ? 'warn'
                                  : 'accent'
                            }
                            aria-label={b.display_name}
                          />
                        )}
                      </div>
                    )}

                    <div className="mt-auto flex items-center justify-between gap-2 pt-1">
                      <Collapsible
                        open={diagOpen}
                        onOpenChange={(open) =>
                          setExpandedDiagnostics((prev) => ({ ...prev, [b.backend_id]: open }))
                        }
                        className="min-w-0 flex-1"
                      >
                        <div className="flex items-center justify-between gap-2">
                          <CollapsibleTrigger asChild>
                            <button
                              type="button"
                              data-engine-diagnostics-trigger={b.backend_id}
                              aria-expanded={diagOpen}
                              className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] text-[11.5px] text-ink-3 hover:text-ink"
                            >
                              <span>{t('engines.diagnosticsToggle')}</span>
                              <Icon name={diagOpen ? 'chevron-up' : 'chevron-down'} size={12} />
                            </button>
                          </CollapsibleTrigger>

                          <Button
                            size="xs"
                            variant={primaryActionVariant}
                            data-open-guide-btn={b.backend_id}
                            onClick={() => void openGuide(b)}
                          >
                            {primaryActionLabel}
                          </Button>
                        </div>

                        <CollapsibleContent>
                          <div
                            data-engine-diagnostics={b.backend_id}
                            className="mt-2.5 flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11.5px]"
                          >
                            <div className="grid grid-cols-3 gap-1.5">
                              <div>
                                <div className="text-ink-3">{t('engines.axisInstall')}</div>
                                <div className="font-medium text-ink">
                                  {installStateLabel(b.orthogonal.installation, t)}
                                </div>
                              </div>
                              <div>
                                <div className="text-ink-3">{t('engines.axisAuth')}</div>
                                <div className="font-medium text-ink">
                                  {authStateLabel(b.orthogonal.auth, t)}
                                </div>
                              </div>
                              <div>
                                <div className="text-ink-3">{t('engines.axisProtocol')}</div>
                                <div className="font-medium text-ink">
                                  {protocolStateLabel(b.orthogonal.protocol, t)}
                                </div>
                              </div>
                            </div>

                            {(b.ui_status.sub_badges.length > 0 || b.orthogonal.protocol.kind === 'unknown') && (
                              <div className="flex flex-wrap gap-1" data-sub-badges>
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

                            <div className="flex items-center justify-between gap-2 text-[11px] text-ink-3">
                              <span>
                                {b.orthogonal.privilege_boundary === 'local_user_privilege'
                                  ? t('engines.privilegeLocal')
                                  : t('engines.privilegeHelper')}
                              </span>
                              <span className="font-mono tabular-nums">
                                {t('engines.lastProbed', { time: fmtTime(b.orthogonal.inspected_at_ms) })}
                              </span>
                            </div>
                          </div>
                        </CollapsibleContent>
                      </Collapsible>
                    </div>
                  </CardContent>
                </Card>
              )
            })}
          </div>
        </section>
        )}

        {/* LOWER HALF: Usage & Cost Analytics (token-monitor parity) */}
        {enginesActiveTab !== 'engines' && (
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
                                <Badge variant="line">
                                  {readableWorkspaceDisplayName(row.workspace_display_name, t('chat.workspaceBoundLabel'))}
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
        )}

        {/* SECONDARY SECTION: D18/D19 Centralized MCP Multiplexer & Global Skills Index */}
        <section
          id="mcp-skills-section"
          data-slot="mcp-skills-section"
          aria-label={t('mcp.sectionTitle')}
          className="flex flex-col gap-4 border-t border-line pt-5"
        >
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <h2 className="text-[18px] font-semibold tracking-[-.01em] text-ink">
                {t('mcp.sectionTitle')}
              </h2>
              <p className="text-[12px] text-ink-3">{t('mcp.sectionSubtitle')}</p>
            </div>
            <Button
              size="xs"
              variant="default"
              data-mcp-refresh-btn
              onClick={() => {
                void refreshMcpServers(null)
                void refreshSkills(null, null)
              }}
            >
              <Icon name="refresh" size={12} />
              {t('common.refresh')}
            </Button>
          </div>

          {mcpServers.length === 0 ? (
            <Empty icon="plug" title={t('mcp.empty')} />
          ) : (
            <div className="grid grid-cols-1 gap-3 md:grid-cols-2" data-slot="mcp-server-grid">
              {mcpServers.map((srv) => {
                const st = mcpStateMeta(srv.state, t)
                const busy = mcpControllingId === srv.server_id
                const idleSecs =
                  srv.scale_to_zero_remaining_ms != null
                    ? Math.max(0, Math.ceil(srv.scale_to_zero_remaining_ms / 1000))
                    : null
                return (
                  <Card
                    key={srv.server_id}
                    data-mcp-server-card={srv.server_id}
                    data-mcp-state={srv.state.kind}
                    className="flex flex-col gap-2.5 p-4"
                  >
                    <div className="flex items-center justify-between gap-2">
                      <div className="flex min-w-0 items-center gap-2">
                        <Icon name="plug" size={15} className="shrink-0 text-ink-2" />
                        <span className="truncate text-[13.5px] font-semibold text-ink">{srv.name}</span>
                      </div>
                      <Badge variant={st.variant} data-mcp-status-badge={srv.state.kind}>
                        <Dot tone={st.dot} pulse={srv.state.kind === 'starting' || srv.state.kind === 'draining'} />
                        {st.label}
                      </Badge>
                    </div>

                    <div className="flex flex-wrap items-center gap-2 text-[11.5px] text-ink-2">
                      <Badge variant="line" data-mcp-tool-count>
                        {srv.cached_tool_count === 1
                          ? t('mcp.cachedToolsOne', { count: srv.cached_tool_count })
                          : t('mcp.cachedTools', { count: srv.cached_tool_count })}
                      </Badge>
                      <span className="font-mono tabular-nums" data-mcp-rss>
                        {t('mcp.rssMemory', {
                          used: formatBytes(srv.observed_rss_bytes),
                          max: formatBytes(srv.max_rss_bytes),
                        })}
                      </span>
                      {idleSecs != null && (
                        <span className="font-mono text-ink-3 tabular-nums" data-mcp-idle-countdown>
                          {t('mcp.idleCountdown', { seconds: idleSecs })}
                        </span>
                      )}
                    </div>

                    <div className="flex flex-wrap items-center gap-1.5 pt-1">
                      <Button
                        size="xs"
                        variant={srv.state.kind === 'dormant' || srv.state.kind === 'tripped' ? 'primary' : 'default'}
                        loading={busy}
                        disabled={busy || srv.state.kind === 'warm' || srv.state.kind === 'starting'}
                        data-mcp-start-btn={srv.server_id}
                        onClick={() => void controlMcpServer(srv.server_id, { kind: 'wake' })}
                      >
                        {t('mcp.actionStart')}
                      </Button>
                      <Button
                        size="xs"
                        variant="default"
                        loading={busy}
                        disabled={busy || (!srv.enabled && srv.state.kind === 'dormant')}
                        data-mcp-stop-btn={srv.server_id}
                        onClick={() => void controlMcpServer(srv.server_id, { kind: 'disable' })}
                      >
                        {t('mcp.actionStop')}
                      </Button>
                      <Button
                        size="xs"
                        variant="ghost"
                        loading={busy}
                        disabled={busy || srv.state.kind === 'dormant'}
                        data-mcp-reclaim-btn={srv.server_id}
                        onClick={() => void controlMcpServer(srv.server_id, { kind: 'reclaim' })}
                      >
                        {t('mcp.actionReclaim')}
                      </Button>
                    </div>
                  </Card>
                )
              })}
            </div>
          )}

          {/* Global / Workspace Skills Catalog */}
          <Card data-slot="skills-catalog-card">
            <CardHeader className="pb-2">
              <CardTitle>{t('skills.sectionTitle')}</CardTitle>
              <p className="text-[12px] text-ink-3">{t('skills.sectionSubtitle')}</p>
            </CardHeader>
            <CardContent>
              {skillManifests.length === 0 ? (
                <div className="rounded-[var(--r-sm)] bg-inset px-3 py-3 text-center text-[12px] text-ink-3">
                  {t('skills.empty')}
                </div>
              ) : (
                <div className="grid grid-cols-1 gap-2 md:grid-cols-2" data-slot="skills-catalog-list">
                  {skillManifests.map((sk) => (
                    <div
                      key={`${sk.name}-${sk.content_digest}`}
                      data-skill-manifest={sk.name}
                      className="flex flex-col gap-1 rounded-[var(--r-sm)] bg-inset px-3 py-2.5 shadow-[inset_0_0_0_1px_var(--line-soft)]"
                    >
                      <div className="flex items-center justify-between gap-2">
                        <span className="font-mono text-[12.5px] font-medium text-ink">{sk.name}</span>
                        <div className="flex items-center gap-1">
                          {sk.slash_command && (
                            <Badge variant="info">{sk.slash_command.command}</Badge>
                          )}
                          <Badge variant="line">{skillScopeLabel(sk.scope, t)}</Badge>
                        </div>
                      </div>
                      <p className="text-[12px] text-ink-2">{sk.trigger_description}</p>
                    </div>
                  ))}
                </div>
              )}
              {(skillManifests.length === 0 || !hasWorkspaceSkills) && (
                <p
                  data-skills-workspace-rebind-hint
                  className="mt-2 text-[11.5px] text-ink-3"
                >
                  {t('skills.workspaceReselectHint')}
                </p>
              )}
            </CardContent>
          </Card>
        </section>
      </div>

      {/* Contextual Engine Setup / Install / Auth / Keychain Guide Dialog (P0-2) */}
      <Dialog open={guideTarget !== null} onOpenChange={(o) => { if (!o) setGuideTarget(null) }}>
        <DialogContent className="w-[min(520px,calc(100vw-32px))]" data-slot="engine-guide-dialog">
          {guideTarget && (() => {
            const isNotInstalled = guideTarget.ui_status.primary === 'not_installed'
            const isApiEngine = guideTarget.kind === 'direct_llm'
            const statusMeta = primaryBadgeMeta(guideTarget.ui_status.primary, t)

            return (
              <>
                <DialogHeader>
                  <ProviderIcon iconKey={iconKeyForBackend(guideTarget.backend_id)} size={28} />
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <DialogTitle>{t('engines.guideTitle', { name: guideTarget.display_name })}</DialogTitle>
                      <Badge variant={statusMeta.variant}>
                        <Dot tone={statusMeta.dot} />
                        {statusMeta.label}
                      </Badge>
                    </div>
                  </div>
                </DialogHeader>
                <DialogDescription data-guide-summary>
                  {guideSummaryCopy(guideTarget, t)}
                </DialogDescription>

                {guideError && (
                  <InlineError
                    data-slot="engine-guide-error"
                    title={guideError.message}
                    code={guideError.code}
                    details={guideError.details}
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

                {/* PRIMARY CONTEXTUAL FLOW */}
                {isNotInstalled ? (
                  <div className="flex flex-col gap-3" data-guide-primary-flow="install">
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
                          variant="primary"
                          loading={guideBusy}
                          data-guide-request-install
                          onClick={() => void handleRequestInstallPlan()}
                        >
                          <Icon name="install" size={13} />
                          {t('engines.actionInstall')}
                        </Button>
                      </div>
                    )}
                  </div>
                ) : isApiEngine ? (
                  <div className="flex flex-col gap-3" data-guide-primary-flow="api">
                    <div className="flex flex-wrap gap-2">
                      <Button
                        size="sm"
                        variant="primary"
                        loading={guideBusy}
                        data-guide-keychain-btn
                        onClick={() => void handleOpenKeychainPrompt()}
                      >
                        <Icon name="key" size={13} />
                        {t('engines.guideKeychainEnroll')}
                      </Button>
                    </div>
                    {keychainEnrollment && renderCredentialForm()}
                  </div>
                ) : (
                  <div className="flex flex-col gap-3" data-guide-primary-flow="cli_acp">
                    <div className="flex flex-wrap gap-2">
                      <Button
                        size="sm"
                        variant="primary"
                        loading={guideBusy}
                        data-guide-oauth-btn
                        onClick={() => void handleStartOAuth()}
                      >
                        <Icon name="web" size={13} />
                        {t('engines.guideOAuth')}
                      </Button>
                      <Button
                        size="sm"
                        variant="default"
                        loading={guideBusy}
                        data-guide-pty-btn
                        onClick={() => void handleStartPtyLogin()}
                      >
                        <Icon name="terminal" size={13} />
                        {t('engines.guidePtyLogin')}
                      </Button>
                    </div>
                  </div>
                )}

                {/* SECONDARY / ADVANCED OPTIONS (folded until user explicitly expands) */}
                <Collapsible
                  open={guideAdvancedOpen}
                  onOpenChange={setGuideAdvancedOpen}
                  className="border-t border-line-soft pt-2.5"
                >
                  <CollapsibleTrigger asChild>
                    <button
                      type="button"
                      data-guide-advanced-toggle
                      aria-expanded={guideAdvancedOpen}
                      className="hx-focus inline-flex cursor-pointer items-center gap-1.5 rounded-[var(--r-xs)] text-[12px] text-ink-3 hover:text-ink"
                    >
                      <span>{t('engines.guideAdvancedOptions')}</span>
                      <Icon name={guideAdvancedOpen ? 'chevron-up' : 'chevron-down'} size={12} />
                    </button>
                  </CollapsibleTrigger>
                  <CollapsibleContent className="mt-2.5 flex flex-col gap-3" data-slot="engine-guide-advanced">
                    <div className="flex flex-wrap gap-2">
                      {!isNotInstalled && (
                        <Button
                          size="xs"
                          loading={guideBusy}
                          data-guide-request-install
                          onClick={() => void handleRequestInstallPlan()}
                        >
                          <Icon name="install" size={12} />
                          {t('engines.actionInstall')}
                        </Button>
                      )}
                      {(isNotInstalled || isApiEngine) && (
                        <>
                          <Button
                            size="xs"
                            loading={guideBusy}
                            data-guide-oauth-btn
                            onClick={() => void handleStartOAuth()}
                          >
                            <Icon name="web" size={12} />
                            {t('engines.guideOAuth')}
                          </Button>
                          <Button
                            size="xs"
                            loading={guideBusy}
                            data-guide-pty-btn
                            onClick={() => void handleStartPtyLogin()}
                          >
                            <Icon name="terminal" size={12} />
                            {t('engines.guidePtyLogin')}
                          </Button>
                        </>
                      )}
                      {!isApiEngine && (
                        <Button
                          size="xs"
                          loading={guideBusy}
                          data-guide-keychain-btn
                          onClick={() => void handleOpenKeychainPrompt()}
                        >
                          <Icon name="key" size={12} />
                          {t('engines.guideKeychainEnroll')}
                        </Button>
                      )}
                    </div>
                    {(!isApiEngine || !keychainEnrollment) && renderCredentialForm()}
                  </CollapsibleContent>
                </Collapsible>

                <DialogFooter>
                  <Button size="sm" variant="ghost" onClick={() => setGuideTarget(null)}>
                    {t('common.close')}
                  </Button>
                </DialogFooter>
              </>
            )
          })()}
        </DialogContent>
      </Dialog>
    </div>
  )
}
