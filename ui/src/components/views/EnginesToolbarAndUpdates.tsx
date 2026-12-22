// D39-1 / P0-3 Engines & Usage Toolbar:
// Clickable KPI strip + 2-Tab switcher (`usage` | `engines`) + §9.3 D37 neutral local spend card
// + 6 filter pills (`all/ready/action_needed/acp/cli/direct`) + grid/list density toggle
// + Wave 3 Backend CLI Updates Strip (`CheckBackendUpdate` -> `PrepareBackendUpdate` -> `hex_confirm_backend_update`).
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { ArrowUpCircle, Copy, LayoutGrid, List, RefreshCw, Search, Shield, ShieldAlert, Terminal } from 'lucide-react'
import type { AgentBackendStatus, BackendId } from '@hexagon/protocol-ts'
import { useAppStore, type EnginesFilterKey, type EnginesSubTab, type EnginesViewMode } from '@/store'
import { toastOk } from '@/toast'
import { ProviderIcon } from '@/components/ProviderIcon'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Input } from '@/components/ui/input'
import { isBackendDispatchReady } from '@/components/engines/enginesHelpers'
import {
  classifyLocalSpendStage,
  formatQuotaResetUtc,
  localSpendStageLabelKey,
  partitionQuotaWindows,
} from '@/lib/quotaWindows'

export function EnginesToolbarAndUpdates({
  backends,
  searchQuery,
  onSearchChange,
}: {
  backends: AgentBackendStatus[]
  searchQuery: string
  onSearchChange: (val: string) => void
}) {
  const { t } = useTranslation()
  const activeTab = useAppStore((s) => s.enginesActiveTab)
  const setActiveTab = useAppStore((s) => s.setEnginesActiveTab)
  const filter = useAppStore((s) => s.enginesFilter)
  const setFilter = useAppStore((s) => s.setEnginesFilter)
  const viewMode = useAppStore((s) => s.enginesViewMode)
  const setViewMode = useAppStore((s) => s.setEnginesViewMode)
  const quotaWindows = useAppStore((s) => s.quotaWindows)
  const backendUpdates = useAppStore((s) => s.backendUpdates)
  const backendUpdatePlans = useAppStore((s) => s.backendUpdatePlans)
  const backendUpdatingId = useAppStore((s) => s.backendUpdatingId)
  const refreshBackendUpdates = useAppStore((s) => s.refreshBackendUpdates)
  const prepareBackendUpdate = useAppStore((s) => s.prepareBackendUpdate)
  const confirmBackendUpdate = useAppStore((s) => s.confirmBackendUpdate)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const nativeExecutionMode = useAppStore(
    (s) => s.appSettings.native_execution_mode ?? 'tier1_zero_net_relay',
  )

  const [checkingUpdates, setCheckingUpdates] = useState(false)
  const [preparingId, setPreparingId] = useState<BackendId | null>(null)

  const readyCount = backends.filter(isBackendDispatchReady).length
  const actionNeededCount = backends.filter((b) => !isBackendDispatchReady(b)).length
  const acpCount = backends.filter((b) => b.kind === 'acp').length
  const cliCount = backends.filter((b) => b.kind === 'cli').length
  const directCount = backends.filter((b) => b.kind === 'direct_llm').length
  const availableUpdates = backendUpdates.filter((u) => u.status === 'update_available')
  const { vendorWindows, globalSpendWarn } = partitionQuotaWindows(quotaWindows)
  const globalSpendStage = globalSpendWarn ? classifyLocalSpendStage(globalSpendWarn.window_id) : null
  const globalSpendReset =
    globalSpendWarn?.reset_at_ms != null ? formatQuotaResetUtc(globalSpendWarn.reset_at_ms) : ''

  const handleCheckUpdates = async () => {
    setCheckingUpdates(true)
    try {
      await refreshBackendUpdates()
    } finally {
      setCheckingUpdates(false)
    }
  }

  const handlePrepare = async (backendId: BackendId) => {
    setPreparingId(backendId)
    try {
      await prepareBackendUpdate(backendId)
    } finally {
      setPreparingId(null)
    }
  }

  const filterPills: { id: EnginesFilterKey; label: string; count: number }[] = [
    { id: 'all', label: t('common.all'), count: backends.length },
    { id: 'ready', label: t('engines.stateReady'), count: readyCount },
    { id: 'action_needed', label: t('engines.filterActionNeeded'), count: actionNeededCount },
    { id: 'acp', label: t('engines.filterAcp'), count: acpCount },
    { id: 'cli', label: t('engines.filterCli'), count: cliCount },
    { id: 'direct', label: t('engines.filterApi'), count: directCount },
  ]

  return (
    <div className="flex flex-col gap-3" data-slot="engines-d39-toolbar">
      {/* D39-1 Clickable KPI Strip */}
      <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
        <button
          type="button"
          data-kpi-pill="ready-engines"
          onClick={() => {
            setActiveTab('engines')
            setFilter('ready')
          }}
          className="hx-focus flex cursor-pointer flex-col gap-0.5 rounded-[var(--r-card)] bg-surface px-3 py-2.5 text-left shadow-[var(--shadow-card)] transition-colors hover:bg-hover/60"
        >
          <span className="text-[11px] text-ink-3">{t('engines.kpiReadyEngines')}</span>
          <span className="font-mono text-[18px] font-semibold text-ink tabular-nums">
            {readyCount}/{backends.length}
          </span>
        </button>

        <button
          type="button"
          data-kpi-pill="action-needed"
          onClick={() => {
            setActiveTab('engines')
            setFilter('action_needed')
          }}
          className="hx-focus flex cursor-pointer flex-col gap-0.5 rounded-[var(--r-card)] bg-surface px-3 py-2.5 text-left shadow-[var(--shadow-card)] transition-colors hover:bg-hover/60"
        >
          <span className="text-[11px] text-ink-3">{t('engines.kpiActionNeeded')}</span>
          <span className="font-mono text-[18px] font-semibold text-ink tabular-nums">
            {actionNeededCount}
          </span>
        </button>

        <button
          type="button"
          data-kpi-pill="quota-windows"
          onClick={() => setActiveTab('usage')}
          className="hx-focus flex cursor-pointer flex-col gap-0.5 rounded-[var(--r-card)] bg-surface px-3 py-2.5 text-left shadow-[var(--shadow-card)] transition-colors hover:bg-hover/60"
        >
          <span className="text-[11px] text-ink-3">{t('engines.kpiQuotaWindows')}</span>
          <span className="font-mono text-[18px] font-semibold text-ink tabular-nums">
            {vendorWindows.length}
          </span>
        </button>

        <button
          type="button"
          data-kpi-pill="backend-updates"
          onClick={() => {
            setActiveTab('engines')
            void handleCheckUpdates()
          }}
          className="hx-focus flex cursor-pointer flex-col gap-0.5 rounded-[var(--r-card)] bg-surface px-3 py-2.5 text-left shadow-[var(--shadow-card)] transition-colors hover:bg-hover/60"
        >
          <span className="text-[11px] text-ink-3">{t('engines.kpiUpdatesAvailable')}</span>
          <span className="font-mono text-[18px] font-semibold text-ink tabular-nums">
            {availableUpdates.length}
          </span>
        </button>
      </div>

      {/* §9.3 Local Spend Soft-Warn Banner: D37 neutral surface + 2px left orange stripe */}
      {globalSpendWarn && globalSpendStage && (
        <div
          role="status"
          data-slot="engines-global-spend-soft-warn"
          data-spend-stage={globalSpendStage}
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-card)] border-l-2 border-l-[var(--orange)] bg-inset px-3.5 py-2.5 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          <div className="flex min-w-0 items-center gap-2.5">
            <ShieldAlert className="size-4 shrink-0 text-orange-ink" aria-hidden="true" />
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-1.5">
                <span className="font-semibold text-ink">{t('quota.localSpendWarnTitle')}</span>
                <Badge variant="neutral">
                  <Dot tone="warn" />
                  {t(localSpendStageLabelKey(globalSpendStage))}
                </Badge>
              </div>
              <p className="text-[11.5px] text-ink-2">{t('quota.localSpendWarnDesc')}</p>
            </div>
          </div>
          <div className="flex shrink-0 flex-wrap items-center gap-2.5 text-[11px] text-ink-2">
            <span>{t('quota.trust.local_ledger')}</span>
            {globalSpendReset && (
              <span className="font-mono tabular-nums">
                {t('quota.localSpendResetAt', { time: globalSpendReset })}
              </span>
            )}
            <button
              type="button"
              data-adjust-spend-guardrail
              onClick={() => openSettingsOnTab('general')}
              className="hx-focus cursor-pointer rounded-[var(--r-xs)] px-1.5 py-0.5 text-[11.5px] font-medium text-accent-ink hover:bg-hover"
            >
              {t('quota.adjustGuardrail')}
            </button>
          </div>
        </div>
      )}

      {/* 2-Tab Switcher (`usage` | `engines`) + Native Mode Capsule + Engines Search/Filter/Density Controls */}
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <div className="inline-flex items-center gap-0.5 rounded-[var(--r-sm)] bg-inset p-0.5 shadow-[inset_0_0_0_1px_var(--line-soft)]">
            {(
              [
                { id: 'usage', label: t('engines.tabUsage') },
                { id: 'engines', label: t('engines.tabEngines') },
              ] as { id: EnginesSubTab; label: string }[]
            ).map((tab) => (
              <button
                key={tab.id}
                type="button"
                data-engines-subtab={tab.id}
                aria-pressed={activeTab === tab.id}
                onClick={() => setActiveTab(tab.id)}
                className={[
                  'hx-focus cursor-pointer rounded-[6px] px-3 py-1 text-[12px] transition-colors',
                  activeTab === tab.id
                    ? 'bg-surface font-medium text-ink shadow-[var(--shadow-xs)]'
                    : 'text-ink-2 hover:text-ink',
                ].join(' ')}
              >
                {tab.label}
              </button>
            ))}
          </div>

          <button
            type="button"
            data-engines-native-mode-capsule
            data-native-execution-mode={nativeExecutionMode}
            onClick={() => openSettingsOnTab('permissions')}
            className="hx-focus inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-full bg-inset px-2.5 text-[11.5px] font-medium text-ink-2 ring-1 ring-line-soft transition-colors hover:bg-hover hover:text-ink"
          >
            <Shield className="size-3 shrink-0 text-ink-3" aria-hidden="true" />
            <span>
              {nativeExecutionMode === 'tier2_local_login_direct'
                ? t('engines.nativeModeCapsuleDirect')
                : t('engines.nativeModeCapsuleRelay')}
            </span>
          </button>
        </div>

        {activeTab === 'engines' && (
          <div className="flex flex-wrap items-center gap-1.5">
            <div className="relative w-44">
              <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-ink-3" />
              <Input
                value={searchQuery}
                onChange={(e) => onSearchChange(e.target.value)}
                placeholder={t('engines.searchPlaceholder')}
                aria-label={t('engines.searchPlaceholder')}
                data-engines-search-input
                className="h-7 pl-7 text-[12px]"
              />
            </div>

            <div className="flex flex-wrap items-center gap-1">
              {filterPills.map((pill) => (
                <button
                  key={pill.id}
                  type="button"
                  data-engines-filter={pill.id}
                  aria-pressed={filter === pill.id}
                  onClick={() => setFilter(pill.id)}
                  className={[
                    'hx-focus inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] px-2 py-1 text-[11px] transition-colors',
                    filter === pill.id ? 'bg-hover font-medium text-ink' : 'text-ink-3 hover:text-ink',
                  ].join(' ')}
                >
                  <span>{pill.label}</span>
                  <span className="font-mono text-[10px] text-ink-3 tabular-nums">{pill.count}</span>
                </button>
              ))}
            </div>

            <div className="inline-flex items-center rounded-[var(--r-xs)] bg-inset p-0.5 ring-1 ring-line-soft">
              {(
                [
                  { id: 'grid', IconComp: LayoutGrid },
                  { id: 'list', IconComp: List },
                ] as { id: EnginesViewMode; IconComp: typeof LayoutGrid }[]
              ).map(({ id, IconComp }) => (
                <button
                  key={id}
                  type="button"
                  aria-label={id}
                  data-engines-density={id}
                  aria-pressed={viewMode === id}
                  onClick={() => setViewMode(id)}
                  className={[
                    'hx-focus grid size-6 cursor-pointer place-items-center rounded-[5px]',
                    viewMode === id ? 'bg-surface text-ink shadow-[var(--shadow-xs)]' : 'text-ink-3 hover:text-ink',
                  ].join(' ')}
                >
                  <IconComp className="size-3.5" />
                </button>
              ))}
            </div>

            <Button
              size="xs"
              variant="ghost"
              loading={checkingUpdates}
              data-check-backend-updates-btn
              onClick={() => void handleCheckUpdates()}
            >
              <RefreshCw className="size-3" />
              {t('updates.checkNow')}
            </Button>
          </div>
        )}
      </div>

      {/* Wave 3 Backend CLI Updates Banner (honest `runnable === false` guard) */}
      {availableUpdates.length > 0 && (
        <div
          data-slot="backend-updates-panel"
          className="flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-card)]"
        >
          <div className="flex items-center gap-2 text-[12px] font-medium text-ink">
            <ArrowUpCircle className="size-3.5 text-ink-2" />
            <span>{t('updates.cliUpdatesAvailable', { count: availableUpdates.length })}</span>
          </div>
          <div className="flex flex-col gap-2">
            {availableUpdates.map((upd) => {
              const plan = backendUpdatePlans[upd.backend_id]
              const backend = backends.find((b) => b.backend_id === upd.backend_id)
              return (
                <div
                  key={upd.backend_id}
                  data-backend-update-row={upd.backend_id}
                  className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2"
                >
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    <div className="flex items-center gap-2">
                      <ProviderIcon iconKey={iconKeyForBackendStatus(backend ?? { backend_id: upd.backend_id })} size={16} />
                      <span className="text-[12.5px] font-medium text-ink">{backend?.display_name ?? upd.backend_id}</span>
                      <Badge variant="neutral">
                        {upd.installed_version ?? '—'} → {upd.latest_version ?? '?'}
                      </Badge>
                    </div>
                    {!plan && (
                      <Button
                        size="xs"
                        variant="default"
                        loading={preparingId === upd.backend_id}
                        data-prepare-backend-update={upd.backend_id}
                        onClick={() => void handlePrepare(upd.backend_id)}
                      >
                        {t('updates.prepareUpdate')}
                      </Button>
                    )}
                  </div>

                  {plan && (
                    <div
                      data-backend-update-plan={upd.backend_id}
                      data-plan-runnable={plan.runnable ? 'true' : 'false'}
                      className="flex flex-col gap-1.5 border-t border-line-soft pt-2 text-[11.5px]"
                    >
                      <div className="flex items-center justify-between gap-2 font-mono text-ink-2">
                        <span className="inline-flex min-w-0 items-center gap-1.5 truncate">
                          <Terminal className="size-3 shrink-0 text-ink-3" />
                          <span className="truncate">{plan.display_command}</span>
                        </span>
                        <button
                          type="button"
                          onClick={() => {
                            void navigator.clipboard?.writeText(plan.display_command).catch(() => {})
                            toastOk(t('common.copied'))
                          }}
                          className="hx-focus inline-flex shrink-0 cursor-pointer items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-ink-2 hover:bg-hover hover:text-ink"
                        >
                          <Copy className="size-3" />
                          {t('common.copy')}
                        </button>
                      </div>
                      {plan.runnable ? (
                        <div className="flex items-center justify-between gap-2">
                          <span className="text-ink-3">{t('updates.confirmPinHint')}</span>
                          <Button
                            size="xs"
                            variant="primary"
                            loading={backendUpdatingId === upd.backend_id}
                            data-confirm-backend-update={upd.backend_id}
                            onClick={() => void confirmBackendUpdate(plan)}
                          >
                            {t('updates.confirmInstall')}
                          </Button>
                        </div>
                      ) : (
                        <div
                          data-plan-manual-only={upd.backend_id}
                          className="rounded-[var(--r-xs)] bg-surface px-2.5 py-1.5 text-ink-2"
                        >
                          {plan.rollback_hint || t('updates.manualOnlyHint')}
                        </div>
                      )}
                    </div>
                  )}
                </div>
              )
            })}
          </div>
        </div>
      )}
    </div>
  )
}
