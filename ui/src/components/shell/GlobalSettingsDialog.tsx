// Lightweight Global Settings dialog hosting D20 Debug Logging (hot-toggle JSONL logs,
// rolling storage meter, per-workspace clear & redacted diagnostic bundle export)
// without polluting the main workspace canvas.
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { UpgradePhase } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { toastOk } from '@/toast'
import { formatBytes } from '@/lib/formatBytes'
import { collectTrustedWorkspaces, readableWorkspaceDisplayName } from '@/lib/workspaceScope'
import { LOCALE_LABELS, SUPPORTED, setLang, type Locale } from '@/i18n'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Progress } from '@/components/ui/progress'
import { Switch } from '@/components/ui/switch'
import { NativeSelect } from '@/components/ui/native-select'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogIcon,
  DialogTitle,
} from '@/components/ui/dialog'

export function GlobalSettingsDialog() {
  const { t, i18n } = useTranslation()
  const open = useAppStore((s) => s.settingsOpen)
  const setOpen = useAppStore((s) => s.setSettingsOpen)
  const themePref = useAppStore((s) => s.themePref)
  const setThemePref = useAppStore((s) => s.setThemePref)

  const status = useAppStore((s) => s.debugLogStatus)
  const loading = useAppStore((s) => s.debugLogLoading)
  const toggling = useAppStore((s) => s.debugLogToggling)
  const exporting = useAppStore((s) => s.debugLogExporting)
  const clearing = useAppStore((s) => s.debugLogClearing)
  const lastExport = useAppStore((s) => s.lastDebugBundleExport)
  const debugBundleEmptyNotice = useAppStore((s) => s.debugBundleEmptyNotice)
  const clearDebugBundleEmptyNotice = useAppStore((s) => s.clearDebugBundleEmptyNotice)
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

  const [checkingUpdates, setCheckingUpdates] = useState(false)

  const unresolvedRecoveryCount = (recoveryQueue?.entries ?? []).filter(
    (entry) => entry.status !== 'completed' && entry.status !== 'cancelled' && entry.disposition.kind !== 'terminal',
  ).length

  const upgradePhaseMeta = (
    phase: UpgradePhase | undefined,
  ): { variant: 'ok' | 'info' | 'warn' | 'neutral'; label: string } => {
    if (!phase || phase.kind === 'idle') {
      return { variant: 'ok', label: t('updates.phaseIdle') }
    }
    switch (phase.kind) {
      case 'downloading':
        return { variant: 'info', label: t('updates.phaseDownloading', { version: phase.target_version }) }
      case 'staged_verified':
        return { variant: 'info', label: t('updates.phaseStaged', { version: phase.target_version }) }
      case 'trial_boot':
        return { variant: 'warn', label: t('updates.phaseTrialBoot', { version: phase.target_version }) }
      case 'committed':
        return { variant: 'ok', label: t('updates.phaseCommitted', { version: phase.active_version }) }
      case 'rolled_back':
        return { variant: 'warn', label: t('updates.phaseRolledBack', { version: phase.restored_version }) }
    }
  }

  const [confirmClearAll, setConfirmClearAll] = useState(false)
  const [copiedPath, setCopiedPath] = useState(false)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(
    () => () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    },
    [],
  )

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
  const progressTone = usagePct >= 90 ? 'cap' : usagePct >= 75 ? 'warn' : 'accent'

  const handleOpenChange = (next: boolean) => {
    if (!next) {
      setConfirmClearAll(false)
      clearDebugBundleEmptyNotice()
    }
    setOpen(next)
  }

  return (
    <Dialog open={open} onOpenChange={handleOpenChange}>
      <DialogContent
        data-slot="global-settings-dialog"
        className="w-[min(560px,calc(100vw-32px))] max-h-[85vh] overflow-y-auto"
      >
        <DialogHeader>
          <DialogIcon tone="mute">
            <Icon name="settings" size={16} />
          </DialogIcon>
          <div className="min-w-0 flex-1">
            <DialogTitle>{t('settings.title')}</DialogTitle>
            <DialogDescription>{t('settings.subtitle')}</DialogDescription>
          </div>
          <IconButton label={t('common.close')} size="sm" onClick={() => handleOpenChange(false)}>
            <Icon name="close" size={14} />
          </IconButton>
        </DialogHeader>

        {/* Compact General Preferences (Theme + Language) */}
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-[var(--r-card)] bg-inset px-3 py-2.5 shadow-[inset_0_0_0_1px_var(--line-soft)]">
          <div className="flex items-center gap-2">
            <span className="text-[12.5px] font-medium text-ink-2">{t('theme.label')}</span>
            <Segmented
              value={themePref === 'night' ? 'dark' : themePref}
              onValueChange={(v) => {
                if (v === 'light' || v === 'dark' || v === 'system') setThemePref(v)
              }}
              aria-label={t('theme.label')}
            >
              <SegmentedItem value="light">{t('theme.light')}</SegmentedItem>
              <SegmentedItem value="dark">{t('theme.dark')}</SegmentedItem>
              <SegmentedItem value="system">{t('theme.system')}</SegmentedItem>
            </Segmented>
          </div>

          <div className="flex items-center gap-2">
            <span className="text-[12.5px] font-medium text-ink-2">{t('lang.label')}</span>
            <div className="w-[116px]">
              <NativeSelect
                aria-label={t('lang.label')}
                value={(i18n.language as Locale) || 'en'}
                onChange={(e) => void setLang(e.target.value as Locale)}
                className="h-7 px-2 text-[12px]"
              >
                {SUPPORTED.map((loc) => (
                  <option key={loc} value={loc}>
                    {LOCALE_LABELS[loc]}
                  </option>
                ))}
              </NativeSelect>
            </div>
          </div>
        </div>

        {/* D20 Debug Logging Section */}
        <section
          data-slot="debug-logs-section"
          aria-label={t('debugLogs.title')}
          className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]"
        >
          <div className="flex items-start justify-between gap-3">
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2">
                <Icon name="logs" size={15} className="text-ink-2" />
                <h3 className="text-[13.5px] font-semibold text-ink">{t('debugLogs.title')}</h3>
                <Badge variant={enabled ? 'warn' : 'neutral'} data-debug-log-state={enabled ? 'on' : 'off'}>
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

          {/* Storage Usage & Rolling Cap */}
          <div className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-3 shadow-[inset_0_0_0_1px_var(--line-soft)]">
            <div className="flex items-center justify-between gap-2 text-[12px]">
              <span className="font-medium text-ink-2">{t('debugLogs.storageLabel')}</span>
              <span className="font-mono font-medium text-ink tabular-nums" data-debug-total-usage>
                {formatBytes(totalBytes)} / {formatBytes(maxBytes)}
              </span>
            </div>

            <Progress
              value={usagePct}
              tone={progressTone}
              loading={loading && !status}
              aria-label={t('debugLogs.storageUsageAria')}
              data-debug-storage-progress
            />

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
                  className="flex flex-wrap items-center gap-1.5 rounded-[var(--r-xs)] bg-red-tint px-2 py-1 text-[11.5px] text-red-ink"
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

          {/* P1-5: Neutral notice when logs are 0 B (never display green "Exported 0 B" success bar) */}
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

          {/* Last Exported Redacted Bundle Path (P1-5: Copy path button; strictly bytes > 0) */}
          {lastExport && lastExport.bytes > 0 && (
            <div
              data-slot="debug-last-export"
              className="flex flex-wrap items-center gap-2 rounded-[var(--r-sm)] bg-green-tint px-3 py-2 text-[12px] text-green-ink"
            >
              <Badge variant="ok">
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

          {/* Per-Workspace Debug Log Breakdown */}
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

        {/* D21 Compact Version & Updates Section */}
        <section
          data-slot="updates-section"
          aria-label={t('updates.title')}
          className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]"
        >
          {(() => {
            const pMeta = upgradePhaseMeta(upgradeStatus?.phase)
            const checkedAt = upgradeStatus?.updated_at_ms
              ? new Date(upgradeStatus.updated_at_ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
              : null
            return (
              <>
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <div className="flex items-center gap-2">
                    <Icon name="refresh" size={14} className="text-ink-2" />
                    <h3 className="text-[13.5px] font-semibold text-ink">{t('updates.title')}</h3>
                    <Badge variant={pMeta.variant} data-upgrade-phase-badge>
                      {pMeta.label}
                    </Badge>
                  </div>
                  <Button
                    size="xs"
                    variant="default"
                    loading={checkingUpdates}
                    data-check-updates-btn
                    onClick={async () => {
                      setCheckingUpdates(true)
                      try {
                        await Promise.all([refreshUpgradeStatus(), refreshRecoveryCheckpoints(false)])
                      } finally {
                        setCheckingUpdates(false)
                      }
                    }}
                  >
                    <Icon name="refresh" size={12} />
                    {t('updates.checkNow')}
                  </Button>
                </div>

                <div className="flex flex-wrap items-center gap-x-4 gap-y-1 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]">
                  <span>
                    {t('updates.currentVersion')}:{' '}
                    <strong className="font-mono text-ink" data-upgrade-current-version>
                      {upgradeStatus?.current_version ?? '0.2.0'}
                    </strong>
                  </span>
                  <span>
                    {t('updates.channel')}: <strong className="text-ink">{t('updates.channelStable')}</strong>
                  </span>
                  {upgradeStatus?.snapshot_precheck?.verified && (
                    <Badge variant="ok" data-upgrade-precheck-ok>
                      {t('updates.precheckOk')}
                    </Badge>
                  )}
                  {checkedAt && (
                    <span className="ml-auto font-mono text-[11px] text-ink-3 tabular-nums">
                      {t('updates.lastChecked', { time: checkedAt })}
                    </span>
                  )}
                </div>

                {unresolvedRecoveryCount > 0 && (
                  <div
                    data-slot="settings-recovery-link"
                    className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-orange-tint px-3 py-2 text-[12px] text-orange-ink"
                  >
                    <span>
                      {unresolvedRecoveryCount === 1
                        ? t('updates.pendingRecoveryNoteOne', { count: unresolvedRecoveryCount })
                        : t('updates.pendingRecoveryNote', { count: unresolvedRecoveryCount })}
                    </span>
                    <Button
                      size="xs"
                      variant="primary"
                      data-settings-inspect-recovery-btn
                      onClick={() => handleOpenChange(false)}
                    >
                      {t('updates.inspectRecovery')}
                    </Button>
                  </div>
                )}
              </>
            )
          })()}
        </section>

        <DialogFooter>
          <Button size="sm" variant="default" onClick={() => handleOpenChange(false)}>
            {t('common.close')}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
