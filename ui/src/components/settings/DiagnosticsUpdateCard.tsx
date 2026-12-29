// Extracted App & CLI/ACP Updates Card for Settings -> Diagnostics & Updates (D21 + W34A 7-state, D40).
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { UpgradePhase } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { APP_VERSION } from '@/lib/appVersion'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'

export function DiagnosticsUpdateCard({ onCloseDialog }: { onCloseDialog: () => void }) {
  const { t } = useTranslation()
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

  const [checkingUpdates, setCheckingUpdates] = useState(false)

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

  const phase = upgradeStatus?.phase
  const pMeta = upgradePhaseMeta(phase)
  const checkedAt = upgradeStatus?.updated_at_ms
    ? new Date(upgradeStatus.updated_at_ms).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' })
    : null
  const pendingCliUpdates = backendUpdates.filter((u) => u.status === 'update_available')

  const downloadPct =
    appUpdateProgress?.total_bytes && appUpdateProgress.total_bytes > 0
      ? Math.min(100, Math.round((appUpdateProgress.downloaded_bytes / appUpdateProgress.total_bytes) * 100))
      : 0

  const channelLabel =
    appUpdateChannel === 'beta'
      ? t('updates.channelBeta')
      : appUpdateChannel === 'nightly'
        ? t('updates.channelNightly')
        : t('updates.channelStable')

  return (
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
            {upgradeStatus?.current_version ?? APP_VERSION}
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

      {phase?.kind === 'downloading' && (
        <div
          data-slot="upgrade-download-progress"
          className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset px-3 py-2.5 shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px]">
            <span className="flex items-center gap-2 font-medium text-ink">
              <span>{t('updates.phaseDownloading', { version: phase.target_version })}</span>
              <span className="font-mono text-[11px] tabular-nums text-ink-2" data-upgrade-download-pct>
                {downloadPct}%
              </span>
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
          <div
            role="progressbar"
            aria-valuenow={downloadPct}
            aria-valuemin={0}
            aria-valuemax={100}
            className="h-[3px] w-full overflow-hidden rounded-full bg-hover-2"
          >
            <div
              className="h-full rounded-full bg-ink/80 transition-[width] duration-150"
              style={{ width: `${downloadPct}%` }}
            />
          </div>
        </div>
      )}

      {phase?.kind === 'staged_verified' && (
        <div
          role="status"
          data-slot="upgrade-staged-notice"
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          <span>{t('updates.stagedReadOnlyNote', { version: phase.target_version })}</span>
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
                    <ProviderIcon
                      iconKey={iconKeyForBackendStatus(backend ?? { backend_id: upd.backend_id })}
                      size={16}
                    />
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
  )
}
