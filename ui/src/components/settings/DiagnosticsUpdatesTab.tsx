// Standalone Diagnostics & Updates Tab (Supplement §2.3 + D20 Debug Logs + D21 Updates).
// Card 1: App & CLI/ACP Updates (1-step apply/restart, 3px neutral progress + Cancel escape hatch, D37 neutral pills).
// Card 2: Debug Logging & Troubleshooting (hot-toggle, threshold bar, export/clear, per-workspace rows).
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { UpgradePhase } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { toastOk } from '@/toast'
import { formatBytes } from '@/lib/formatBytes'
import { collectTrustedWorkspaces, readableWorkspaceDisplayName } from '@/lib/workspaceScope'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Switch } from '@/components/ui/switch'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import { AuditLogPanel } from './AuditLogPanel'
import { DaemonRestartCard } from './DaemonRestartCard'
import { AboutLicensesPanel } from './AboutLicensesPanel'

export function DiagnosticsUpdatesTab({ onCloseDialog }: { onCloseDialog: () => void }) {
  const { t } = useTranslation()
  const status = useAppStore((s) => s.debugLogStatus)
  const loading = useAppStore((s) => s.debugLogLoading)
  const toggling = useAppStore((s) => s.debugLogToggling)
  const exporting = useAppStore((s) => s.debugLogExporting)
  const clearing = useAppStore((s) => s.debugLogClearing)
  const lastExport = useAppStore((s) => s.lastDebugBundleExport)
  const debugBundleEmptyNotice = useAppStore((s) => s.debugBundleEmptyNotice)
  const boundWorkspaces = useAppStore((s) => s.boundWorkspaces)
  const boundWorkspacesLoaded = useAppStore((s) => s.boundWorkspacesLoaded)
  const sessions = useAppStore((s) => s.sessions)
  const snapshots = useAppStore((s) => s.snapshots)

  const refreshDebugLogStatus = useAppStore((s) => s.refreshDebugLogStatus)
  const setDebugLogging = useAppStore((s) => s.setDebugLogging)
  const exportDebugBundle = useAppStore((s) => s.exportDebugBundle)
  const clearDebugLogs = useAppStore((s) => s.clearDebugLogs)
  const upgradeStatus = useAppStore((s) => s.upgradeStatus)
  const recoveryQueue = useAppStore((s) => s.recoveryQueue)
  const refreshUpgradeStatus = useAppStore((s) => s.refreshUpgradeStatus)
  const refreshRecoveryCheckpoints = useAppStore((s) => s.refreshRecoveryCheckpoints)
  const checkAppUpdate = useAppStore((s) => s.checkAppUpdate)
  const cancelAppUpdateDownload = useAppStore((s) => s.cancelAppUpdateDownload)
  const executeAppUpdateRestart = useAppStore((s) => s.executeAppUpdateRestart)
  const appUpdateProgress = useAppStore((s) => s.appUpdateProgress)
  const appUpdateChannel = useAppStore((s) => s.appUpdateChannel)
  const appUpdateStage = useAppStore((s) => s.appUpdateStage)

  const backends = useAppStore((s) => s.backends)
  const backendUpdates = useAppStore((s) => s.backendUpdates)
  const backendUpdatePlans = useAppStore((s) => s.backendUpdatePlans)
  const backendUpdatingId = useAppStore((s) => s.backendUpdatingId)
  const refreshBackendUpdates = useAppStore((s) => s.refreshBackendUpdates)
  const prepareBackendUpdate = useAppStore((s) => s.prepareBackendUpdate)
  const confirmBackendUpdate = useAppStore((s) => s.confirmBackendUpdate)

  const [subTab, setSubTab] = useState<'updates' | 'audit'>('updates')
  const [checkingUpdates, setCheckingUpdates] = useState(false)
  const [confirmClearAll, setConfirmClearAll] = useState(false)
  const [copiedPath, setCopiedPath] = useState(false)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(
    () => () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    },
    [],
  )

  const unresolvedRecoveryCount = (recoveryQueue?.entries ?? []).filter(
    (entry) =>
      entry.status !== 'completed' && entry.status !== 'cancelled' && entry.disposition.kind !== 'terminal',
  ).length

  const upgradePhaseMeta = (
    phase: UpgradePhase | undefined,
  ): { dot: 'on' | 'warn' | 'off'; label: string } => {
    if (!phase || phase.kind === 'idle') {
      return { dot: 'on', label: t('updates.phaseIdle') }
    }
    switch (phase.kind) {
      case 'downloading':
        return { dot: 'off', label: t('updates.phaseDownloading', { version: phase.target_version }) }
      case 'staged_verified':
        return { dot: 'on', label: t('updates.phaseStaged', { version: phase.target_version }) }
      case 'trial_boot':
        return { dot: 'warn', label: t('updates.phaseTrialBoot', { version: phase.target_version }) }
      case 'committed':
        return { dot: 'on', label: t('updates.phaseCommitted', { version: phase.active_version }) }
      case 'rolled_back':
        return { dot: 'warn', label: t('updates.phaseRolledBack', { version: phase.restored_version }) }
    }
  }

  const handleCopyExportPath = (archivePath: string) => {
    void navigator.clipboard?.writeText(archivePath).catch(() => {})
    setCopiedPath(true)
    toastOk(t('debugLogs.exportPathCopied'))
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    copyTimerRef.current = setTimeout(() => setCopiedPath(false), 1800)
  }

  const enabled = Boolean(status?.enabled)
  const totalBytes = status?.total_bytes ?? 0
  const maxBytes = status?.max_bytes ?? 50 * 1024 * 1024
  const globalBytes = status?.global_bytes ?? 0
  const workspaces = status?.workspaces ?? []
  const activeBoundIds = new Set(
    (boundWorkspacesLoaded
      ? boundWorkspaces
      : collectTrustedWorkspaces(sessions, snapshots, boundWorkspaces)
    ).map((w) => w.scope_id),
  )
  const usagePct = maxBytes > 0 ? Math.min(100, Math.round((totalBytes / maxBytes) * 100)) : 0
  const storageBarClass =
    usagePct >= 90 ? 'bg-red' : usagePct >= 75 ? 'bg-orange' : 'bg-ink/70'

  const phase = upgradeStatus?.phase
  const pMeta = upgradePhaseMeta(phase)
  const checkedAt = upgradeStatus?.updated_at_ms
    ? new Date(upgradeStatus.updated_at_ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
    : null
  const pendingCliUpdates = backendUpdates.filter((u) => u.status === 'update_available')

  const downloadPct =
    appUpdateProgress?.total_bytes && appUpdateProgress.total_bytes > 0
      ? Math.min(100, Math.round((appUpdateProgress.downloaded_bytes / appUpdateProgress.total_bytes) * 100))
      : 66
  const channelLabel =
    appUpdateChannel === 'beta'
      ? t('updates.channelBeta')
      : appUpdateChannel === 'nightly'
        ? t('updates.channelNightly')
        : t('updates.channelStable')

  return (
    <div className="flex min-w-0 flex-col gap-4" data-slot="diagnostics-updates-tab">
      <div className="flex items-center justify-between gap-2">
        <Segmented
          value={subTab}
          onValueChange={(v) => setSubTab(v as 'updates' | 'audit')}
          aria-label={t('settings.tabDiagnostics')}
        >
          <SegmentedItem value="updates" data-diagnostics-subtab="updates">
            {t('diagnostics.subTabUpdatesLogs')}
          </SegmentedItem>
          <SegmentedItem value="audit" data-diagnostics-subtab="audit">
            {t('diagnostics.subTabAudit')}
          </SegmentedItem>
        </Segmented>
      </div>

      {subTab === 'audit' ? (
        <AuditLogPanel />
      ) : (
        <>
          {/* Card 1: App & CLI/ACP Updates (D21 + W34A 7-state) */}
          <section
            data-slot="updates-section"
            aria-label={t('updates.title')}
            className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2">
                <Icon name="refresh" size={14} className="text-ink-2" />
                <h3 className="text-[13.5px] font-semibold text-ink">{t('updates.title')}</h3>
                <Badge variant="neutral" data-upgrade-phase-badge>
                  <Dot tone={pMeta.dot} />
                  {pMeta.label}
                </Badge>
              </div>
              <div className="flex items-center gap-2">
                <Button
                  size="xs"
                  variant="default"
                  loading={checkingUpdates}
                  data-check-updates-btn
                  onClick={async () => {
                    setCheckingUpdates(true)
                    try {
                      await Promise.all([
                        checkAppUpdate(),
                        refreshUpgradeStatus(),
                        refreshRecoveryCheckpoints(false),
                        refreshBackendUpdates(null),
                      ])
                    } finally {
                      setCheckingUpdates(false)
                    }
                  }}
                >
                  <Icon name="refresh" size={12} />
                  {t('updates.checkNow')}
                </Button>
              </div>
            </div>

            <div className="flex flex-wrap items-center gap-x-4 gap-y-1 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]">
              <span>
                {t('updates.currentVersion')}:{' '}
                <strong className="font-mono text-ink" data-upgrade-current-version>
                  {upgradeStatus?.current_version ?? '0.2.0'}
                </strong>
              </span>
              <span>
                {t('updates.channel')}: <strong className="text-ink">{channelLabel}</strong>
              </span>
              {upgradeStatus?.snapshot_precheck?.verified && (
                <Badge variant="neutral" data-upgrade-precheck-ok>
                  <Dot tone="on" />
                  {t('updates.precheckOk')}
                </Badge>
              )}
              {checkedAt && (
                <span className="ml-auto font-mono text-[11px] text-ink-3 tabular-nums">
                  {t('updates.lastChecked', { time: checkedAt })}
                </span>
              )}
            </div>

            {/* Active downloading progress bar + Cancel escape hatch (W34A) */}
            {phase?.kind === 'downloading' && (
              <div
                data-slot="upgrade-download-progress"
                className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset px-3 py-2.5 shadow-[inset_0_0_0_1px_var(--line-soft)]"
              >
                <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px]">
                  <span className="font-medium text-ink">
                    {t('updates.phaseDownloading', { version: phase.target_version })}
                  </span>
                  <Button
                    size="xs"
                    variant="ghost"
                    data-upgrade-cancel-btn
                    onClick={() => void cancelAppUpdateDownload()}
                  >
                    {t('common.cancel')}
                  </Button>
                </div>
                <div className="h-[3px] w-full overflow-hidden rounded-full bg-hover-2">
                  <div
                    className="h-full rounded-full bg-ink/80 transition-[width] duration-150"
                    style={{ width: `${downloadPct}%` }}
                  />
                </div>
              </div>
            )}

            {/* Verified staged release + Restart Now trigger (W34A) */}
            {phase?.kind === 'staged_verified' && (
              <div
                role="status"
                data-slot="upgrade-staged-notice"
                className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
              >
                <span>
                  {t('updates.stagedReadOnlyNote', { version: phase.target_version })}
                </span>
                <Button
                  size="xs"
                  variant="ink"
                  loading={appUpdateStage === 'restarting'}
                  data-upgrade-apply-btn
                  onClick={() => void executeAppUpdateRestart()}
                >
                  {t('updates.restartNow')}
                </Button>
              </div>
            )}

        {/* Compact CLI / ACP Updates List */}
        {pendingCliUpdates.length > 0 && (
          <div className="flex flex-col gap-1.5" data-slot="diagnostics-cli-updates">
            <span className="text-[11.5px] font-medium text-ink-2">{t('updates.enginesSection')}</span>
            <div className="divide-y divide-line-soft overflow-hidden rounded-[var(--r-sm)] bg-inset shadow-[inset_0_0_0_1px_var(--line-soft)]">
              {pendingCliUpdates.map((upd) => {
                const plan = backendUpdatePlans[upd.backend_id]
                const backend = backends.find((b) => b.backend_id === upd.backend_id)
                return (
                  <div
                    key={upd.backend_id}
                    className="flex flex-wrap items-center justify-between gap-2 px-3 py-2 text-[12px]"
                  >
                    <div className="flex min-w-0 items-center gap-2">
                      <ProviderIcon iconKey={iconKeyForBackendStatus(backend ?? { backend_id: upd.backend_id })} size={16} />
                      <span className="truncate font-medium text-ink">
                        {backend?.display_name ?? upd.backend_id}
                      </span>
                      <span className="font-mono text-[11px] text-ink-3 tabular-nums">
                        {upd.installed_version ?? '—'} → {upd.latest_version ?? '?'}
                      </span>
                    </div>
                    {!plan ? (
                      <Button
                        size="xs"
                        variant="default"
                        onClick={() => void prepareBackendUpdate(upd.backend_id)}
                      >
                        {t('updates.prepareUpdate')}
                      </Button>
                    ) : plan.runnable ? (
                      <Button
                        size="xs"
                        variant="primary"
                        loading={backendUpdatingId === upd.backend_id}
                        onClick={() => void confirmBackendUpdate(plan)}
                      >
                        {t('updates.confirmInstall')}
                      </Button>
                    ) : (
                      <Badge variant="neutral">{t('updates.readOnlyNoSource')}</Badge>
                    )}
                  </div>
                )
              })}
            </div>
          </div>
        )}

        {unresolvedRecoveryCount > 0 && (
          <div
            data-slot="settings-recovery-link"
            className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-3 py-2 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line-soft)]"
          >
            <span className="text-ink-2">
              {unresolvedRecoveryCount === 1
                ? t('updates.pendingRecoveryNoteOne', { count: unresolvedRecoveryCount })
                : t('updates.pendingRecoveryNote', { count: unresolvedRecoveryCount })}
            </span>
            <Button
              size="xs"
              variant="primary"
              data-settings-inspect-recovery-btn
              onClick={onCloseDialog}
            >
              {t('updates.inspectRecovery')}
            </Button>
          </div>
        )}
      </section>

      {/* Card 2: D20 Debug Logging & Troubleshooting */}
      <section
        data-slot="debug-logs-section"
        aria-label={t('debugLogs.title')}
        className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div className="flex items-start justify-between gap-3">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <Icon name="logs" size={15} className="text-ink-2" />
              <h3 className="text-[13.5px] font-semibold text-ink">{t('debugLogs.title')}</h3>
              <Badge variant="neutral" data-debug-log-state={enabled ? 'on' : 'off'}>
                <Dot tone={enabled ? 'warn' : 'off'} pulse={enabled} />
                {enabled ? t('debugLogs.stateOn') : t('debugLogs.stateOff')}
              </Badge>
            </div>
            <p className="mt-1 text-[12px] text-ink-2">{t('debugLogs.description')}</p>
          </div>

          <div className="flex shrink-0 items-center gap-2 pt-0.5">
            <Switch
              checked={enabled}
              loading={toggling}
              aria-label={t('debugLogs.toggleLabel')}
              data-debug-log-switch
              onCheckedChange={(checked) => void setDebugLogging(checked)}
            />
          </div>
        </div>

        <div className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-3 shadow-[inset_0_0_0_1px_var(--line-soft)]">
          <div className="flex items-center justify-between gap-2 text-[12px]">
            <span className="font-medium text-ink-2">{t('debugLogs.storageLabel')}</span>
            <span className="font-mono font-medium text-ink tabular-nums" data-debug-total-usage>
              {formatBytes(totalBytes)} / {formatBytes(maxBytes)}
            </span>
          </div>

          <div
            role="progressbar"
            aria-valuenow={usagePct}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-label={t('debugLogs.storageUsageAria')}
            data-debug-storage-progress
            className="h-1.5 w-full overflow-hidden rounded-full bg-hover"
          >
            <div
              className={`h-full rounded-full transition-[width] duration-200 ${storageBarClass}`}
              style={{ width: `${usagePct}%` }}
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px] text-ink-3">
            <span className="font-mono tabular-nums">
              {t('debugLogs.globalBytes', { size: formatBytes(globalBytes) })}
            </span>
            <span className="tabular-nums">
              {workspaces.length === 1
                ? t('debugLogs.workspaceCountOne', { count: workspaces.length })
                : t('debugLogs.workspaceCount', { count: workspaces.length })}
            </span>
          </div>

          <div className="flex flex-wrap items-center gap-2 pt-1">
            <Button
              size="xs"
              variant="default"
              loading={exporting === 'all'}
              disabled={exporting !== null}
              data-debug-export-all
              onClick={() => void exportDebugBundle(null)}
            >
              <Icon name="export" size={12} />
              {t('debugLogs.exportAll')}
            </Button>

            {!confirmClearAll ? (
              <Button
                size="xs"
                variant="ghost"
                className="text-red-ink"
                disabled={totalBytes === 0 || clearing !== null}
                data-debug-clear-all
                onClick={() => setConfirmClearAll(true)}
              >
                <Icon name="trash" size={12} />
                {t('debugLogs.clearAll')}
              </Button>
            ) : (
              <div
                data-slot="debug-clear-all-confirm"
                className="flex flex-wrap items-center gap-1.5 rounded-[var(--r-xs)] border-l-2 border-l-[var(--red)] bg-surface px-2.5 py-1 text-[11.5px] text-red-ink"
              >
                <span>{t('debugLogs.clearAllConfirmText')}</span>
                <Button
                  size="xs"
                  variant="ghost"
                  disabled={clearing === 'all'}
                  onClick={() => setConfirmClearAll(false)}
                >
                  {t('common.cancel')}
                </Button>
                <Button
                  size="xs"
                  variant="danger"
                  loading={clearing === 'all'}
                  data-debug-clear-all-confirm
                  onClick={async () => {
                    await clearDebugLogs(null)
                    setConfirmClearAll(false)
                  }}
                >
                  {t('debugLogs.clearAllConfirmBtn')}
                </Button>
              </div>
            )}

            <IconButton
              label={t('common.refresh')}
              size="sm"
              loading={loading}
              className="ml-auto"
              onClick={() => void refreshDebugLogStatus()}
            >
              <Icon name="refresh" size={13} />
            </IconButton>
          </div>
        </div>

        {debugBundleEmptyNotice && (!lastExport || lastExport.bytes === 0) && (
          <div
            role="status"
            data-slot="debug-empty-export-notice"
            className="flex items-center gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
          >
            <Icon name="info" size={14} className="shrink-0 text-ink-2" />
            <span>{t('debugLogs.exportEmptyNotice')}</span>
          </div>
        )}

        {lastExport && lastExport.bytes > 0 && (
          <div
            data-slot="debug-last-export"
            className="flex flex-wrap items-center gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink shadow-[inset_0_0_0_1px_var(--line-soft)]"
          >
            <Badge variant="neutral">
              <Dot tone="on" />
              {lastExport.redacted ? t('debugLogs.redactedBadge') : t('debugLogs.unredactedBadge')}
            </Badge>
            <span className="min-w-0 flex-1 truncate font-mono text-[11.5px]" title={lastExport.archive_path}>
              {lastExport.archive_path}
            </span>
            <span className="font-mono text-[11.5px] tabular-nums">{formatBytes(lastExport.bytes)}</span>
            <IconButton
              label={copiedPath ? t('common.copied') : t('debugLogs.copyExportPath')}
              size="sm"
              data-debug-copy-export-path
              onClick={() => handleCopyExportPath(lastExport.archive_path)}
            >
              <Icon name={copiedPath ? 'check' : 'copy'} size={12} />
            </IconButton>
          </div>
        )}

        <div className="flex flex-col gap-1.5" data-slot="debug-workspace-list">
          <div className="text-[12px] font-medium text-ink-2">{t('debugLogs.workspacesHeading')}</div>
          {workspaces.length === 0 ? (
            <div className="rounded-[var(--r-sm)] bg-inset px-3 py-3 text-center text-[12px] text-ink-3">
              {t('debugLogs.workspacesEmpty')}
            </div>
          ) : (
            <div className="flex flex-col gap-1.5">
              {workspaces.map((ws) => {
                const isActiveBound = activeBoundIds.has(ws.workspace_scope_id)
                return (
                  <div
                    key={ws.workspace_scope_id}
                    data-debug-workspace-row={ws.workspace_scope_id}
                    data-debug-workspace-bound={isActiveBound ? 'true' : 'false'}
                    className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
                  >
                    <div className="flex min-w-0 flex-1 items-center gap-2">
                      <Icon name="folder" size={14} className="shrink-0 text-ink-2" />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5">
                          <div
                            className="truncate text-[12.5px] font-medium text-ink"
                            data-debug-workspace-name
                            title={readableWorkspaceDisplayName(ws.display_name, t('chat.workspaceBoundLabel'))}
                          >
                            {readableWorkspaceDisplayName(ws.display_name, t('chat.workspaceBoundLabel'))}
                          </div>
                          {!isActiveBound && (
                            <Badge variant="neutral" data-debug-workspace-unbound>
                              {t('debugLogs.workspaceUnboundBadge')}
                            </Badge>
                          )}
                        </div>
                        <div className="font-mono text-[11px] text-ink-3 tabular-nums">
                          {ws.file_count === 1
                            ? t('debugLogs.workspaceMetaOne', {
                                count: ws.file_count,
                                size: formatBytes(ws.bytes),
                              })
                            : t('debugLogs.workspaceMeta', {
                                count: ws.file_count,
                                size: formatBytes(ws.bytes),
                              })}
                        </div>
                      </div>
                    </div>

                    <div className="flex shrink-0 items-center gap-1">
                      {!isActiveBound ? (
                        <>
                          <Tooltip>
                            <TooltipTrigger asChild>
                              <Button
                                size="xs"
                                variant="ghost"
                                loading={exporting === ws.workspace_scope_id}
                                disabled
                                data-debug-export-workspace={ws.workspace_scope_id}
                                onClick={() => void exportDebugBundle(ws.workspace_scope_id)}
                              >
                                <Icon name="export" size={12} />
                                {t('debugLogs.exportWorkspace')}
                              </Button>
                            </TooltipTrigger>
                            <TooltipContent data-unbound-tooltip>
                              {t('debugLogs.unboundActionTooltip')}
                            </TooltipContent>
                          </Tooltip>
                          <Tooltip>
                            <TooltipTrigger asChild>
                              <Button
                                size="xs"
                                variant="ghost"
                                className="text-red-ink"
                                loading={clearing === ws.workspace_scope_id}
                                disabled
                                data-debug-clear-workspace={ws.workspace_scope_id}
                                onClick={() => void clearDebugLogs(ws.workspace_scope_id)}
                              >
                                <Icon name="trash" size={12} />
                                {t('debugLogs.clearWorkspace')}
                              </Button>
                            </TooltipTrigger>
                            <TooltipContent data-unbound-tooltip>
                              {t('debugLogs.unboundActionTooltip')}
                            </TooltipContent>
                          </Tooltip>
                        </>
                      ) : (
                        <>
                          <Button
                            size="xs"
                            variant="ghost"
                            loading={exporting === ws.workspace_scope_id}
                            disabled={exporting !== null}
                            data-debug-export-workspace={ws.workspace_scope_id}
                            onClick={() => void exportDebugBundle(ws.workspace_scope_id)}
                          >
                            <Icon name="export" size={12} />
                            {t('debugLogs.exportWorkspace')}
                          </Button>
                          <Button
                            size="xs"
                            variant="ghost"
                            className="text-red-ink"
                            loading={clearing === ws.workspace_scope_id}
                            disabled={clearing !== null}
                            data-debug-clear-workspace={ws.workspace_scope_id}
                            onClick={() => void clearDebugLogs(ws.workspace_scope_id)}
                          >
                            <Icon name="trash" size={12} />
                            {t('debugLogs.clearWorkspace')}
                          </Button>
                        </>
                      )}
                    </div>
                  </div>
                )
              })}
            </div>
          )}
        </div>
      </section>

          <DaemonRestartCard />
          <AboutLicensesPanel />
        </>
      )}
    </div>
  )
}
