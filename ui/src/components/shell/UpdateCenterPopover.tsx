// Wave 3.4A Unified Update Center Popover (340px, 7-state Ed25519 hot upgrade + CLI/ACP updates, D37 neutral).
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { ArrowDownToLine, Check, ChevronDown, ChevronUp, Loader2, X } from 'lucide-react'
import { useAppStore } from '@/store'
import { APP_VERSION } from '@/lib/appVersion'
import { projectIdleStageFromStatus } from '@/stores/upgradeOpsHelpers'
import { formatBytes } from '@/lib/formatBytes'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { ProviderIcon } from '@/components/ProviderIcon'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { computeDownwardPopoverStyle } from './popoverPosition'

function formatChannelLabel(channel: string, t: (k: string) => string): string {
  if (channel === 'beta') return t('updates.channelBeta')
  if (channel === 'nightly') return t('updates.channelNightly')
  return t('updates.channelStable')
}

export function UpdateCenterPopover({ compact = false }: { compact?: boolean } = {}) {
  const { t } = useTranslation()
  const backends = useAppStore((s) => s.backends)
  const backendUpdates = useAppStore((s) => s.backendUpdates)
  const backendUpdatePlans = useAppStore((s) => s.backendUpdatePlans)
  const upgradeStatus = useAppStore((s) => s.upgradeStatus)
  const appUpdateInfo = useAppStore((s) => s.appUpdateInfo)
  const appUpdateChecking = useAppStore((s) => s.appUpdateChecking)
  const appUpdateProgress = useAppStore((s) => s.appUpdateProgress)
  const appUpdateSpeedBps = useAppStore((s) => s.appUpdateSpeedBps)
  const appUpdateError = useAppStore((s) => s.appUpdateError)
  const appUpdateChannel = useAppStore((s) => s.appUpdateChannel)
  const appUpdateStage = useAppStore((s) => s.appUpdateStage)
  const appUpdateCountdownSec = useAppStore((s) => s.appUpdateCountdownSec)
  const appUpdateLaterDismissedVersion = useAppStore((s) => s.appUpdateLaterDismissedVersion)

  const checkAppUpdate = useAppStore((s) => s.checkAppUpdate)
  const dismissAppUpdateForLater = useAppStore((s) => s.dismissAppUpdateForLater)
  const startAppUpdateDownload = useAppStore((s) => s.startAppUpdateDownload)
  const cancelAppUpdateDownload = useAppStore((s) => s.cancelAppUpdateDownload)
  const cancelAppUpdateCountdown = useAppStore((s) => s.cancelAppUpdateCountdown)
  const executeAppUpdateRestart = useAppStore((s) => s.executeAppUpdateRestart)
  const exportDebugBundle = useAppStore((s) => s.exportDebugBundle)
  const prepareBackendUpdate = useAppStore((s) => s.prepareBackendUpdate)
  const confirmBackendUpdate = useAppStore((s) => s.confirmBackendUpdate)
  const refreshBackendUpdates = useAppStore((s) => s.refreshBackendUpdates)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)

  const [open, setOpen] = useState(false)
  const [pos, setPos] = useState<CSSProperties | null>(null)
  const [detailsOpen, setDetailsOpen] = useState(false)
  const anchorRef = useRef<HTMLButtonElement | null>(null)
  const popRef = useRef<HTMLDivElement | null>(null)

  const projectedIdle = appUpdateStage === 'idle' ? projectIdleStageFromStatus(upgradeStatus) : null
  const effectiveStage = projectedIdle?.stage ?? appUpdateStage
  const effectiveError = effectiveStage === 'error' ? (appUpdateError ?? projectedIdle?.error ?? null) : appUpdateError

  // Announced ONCE when entering the countdown state (text remains stable across 3s -> 2s -> 1s).
  const countdownAnnouncement =
    effectiveStage === 'countdown' ? t('updates.countdownMessage', { seconds: 3 }) : ''

  const pendingBackendUpdates = useMemo(
    () => backendUpdates.filter((u) => u.status === 'update_available'),
    [backendUpdates],
  )
  const isAvailableUndismissed = Boolean(
    appUpdateInfo?.update_available &&
      appUpdateInfo.latest_version &&
      appUpdateLaterDismissedVersion !== appUpdateInfo.latest_version,
  )
  const hasAppUpdate =
    isAvailableUndismissed ||
    effectiveStage === 'downloading' ||
    effectiveStage === 'verified' ||
    effectiveStage === 'countdown' ||
    effectiveStage === 'ready_manual' ||
    effectiveStage === 'restarting' ||
    upgradeStatus?.phase.kind === 'downloading' ||
    upgradeStatus?.phase.kind === 'staged_verified' ||
    upgradeStatus?.phase.kind === 'trial_boot'
  const totalCount = (hasAppUpdate ? 1 : 0) + pendingBackendUpdates.length

  useLayoutEffect(() => {
    if (!open) return
    const update = () => setPos(computeDownwardPopoverStyle(anchorRef.current, 340, false))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [open])

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOpen(false)
        anchorRef.current?.focus()
      }
    }
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node
      if (anchorRef.current?.contains(target) || popRef.current?.contains(target)) return
      setOpen(false)
    }
    window.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [open])

  const currentVersion = upgradeStatus?.current_version ?? appUpdateInfo?.current_version ?? APP_VERSION
  const effectiveChannel = appUpdateInfo?.channel || appUpdateChannel
  const channelLabel = formatChannelLabel(effectiveChannel, t)
  const downloadedBytes = appUpdateProgress?.downloaded_bytes ?? 0
  const totalBytes = appUpdateProgress?.total_bytes ?? appUpdateInfo?.payload_bytes ?? null
  const downloadPct =
    totalBytes && totalBytes > 0 ? Math.min(100, Math.round((downloadedBytes / totalBytes) * 100)) : 0
  const releaseNotes = (appUpdateInfo?.release_notes ?? []).slice(0, 3)

  return (
    <>
      <button
        ref={anchorRef}
        type="button"
        data-updates-badge-btn
        aria-label={t('updates.centerTitle')}
        title={t('updates.centerTitle')}
        onClick={() => setOpen((v) => !v)}
        className={[
          'hx-focus relative inline-flex shrink-0 cursor-pointer items-center justify-center text-ink-2 transition-colors hover:bg-hover-2 hover:text-ink',
          compact ? 'size-6 rounded-[var(--r-xs)]' : 'size-7 rounded-[var(--r-sm)]',
        ].join(' ')}
      >
        <ArrowDownToLine className="size-3.5" />
        {totalCount > 0 && (
          <span
            aria-hidden="true"
            className={[
              'absolute size-1.5 rounded-full bg-accent-strong',
              compact ? 'top-0.5 right-0.5' : 'top-1 right-1',
            ].join(' ')}
          />
        )}
      </button>

      {open &&
        pos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={popRef}
            style={{ ...pos, width: 340 }}
            role="dialog"
            data-slot="unified-updates-popover"
            aria-label={t('updates.centerTitle')}
            className="hx-reveal z-[75] max-h-[460px] overflow-y-auto rounded-[12px] bg-surface p-3.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="mb-3 flex items-center justify-between border-b border-line-soft pb-2">
              <div className="flex min-w-0 items-center gap-2">
                <span className="truncate text-[13px] font-semibold text-ink">{t('updates.centerTitle')}</span>
                <span className="inline-flex shrink-0 items-center gap-1 rounded-full bg-inset px-1.5 py-0.5 font-mono text-[10.5px] tabular-nums text-ink-2 ring-1 ring-line">
                  {totalCount}
                </span>
              </div>
              <button
                type="button"
                aria-label={t('common.close')}
                onClick={() => {
                  setOpen(false)
                  anchorRef.current?.focus()
                }}
                className="hx-focus cursor-pointer rounded p-1 text-ink-3 hover:bg-hover hover:text-ink"
              >
                <X className="size-3.5" />
              </button>
            </div>

            <div className="sr-only" aria-live="polite" data-upgrade-countdown-live>
              {countdownAnnouncement}
            </div>

            <div className="flex flex-col gap-3">
              {/* State 7: Error / Offline / Signature Invalid / Auto Rollback */}
              {effectiveStage === 'error' && effectiveError ? (
                <div
                  data-slot="upgrade-error-card"
                  data-upgrade-error-kind={effectiveError.kind}
                  className="flex flex-col gap-2 rounded-[var(--r-sm)] border-l-2 border-l-[var(--red)] bg-inset p-2.5 text-[12px]"
                >
                  <p className="leading-snug text-ink">{effectiveError.message}</p>
                  <div className="flex flex-wrap items-center justify-between gap-2">
                    {effectiveError.kind === 'rollback' ? (
                      <Button
                        size="xs"
                        variant="default"
                        data-upgrade-export-diag-btn
                        onClick={() => void exportDebugBundle(null)}
                      >
                        {t('updates.exportDiagnostics')}
                      </Button>
                    ) : effectiveError.kind === 'signature_invalid' ? (
                      <Button
                        size="xs"
                        variant="ink"
                        data-upgrade-redownload-btn
                        onClick={() => void startAppUpdateDownload()}
                      >
                        {t('updates.downloadAgain')}
                      </Button>
                    ) : (
                      <Button
                        size="xs"
                        variant="default"
                        data-upgrade-retry-btn
                        onClick={() => void checkAppUpdate()}
                      >
                        {t('common.retry')}
                      </Button>
                    )}

                    {effectiveError.technicalDetail && (
                      <button
                        type="button"
                        data-upgrade-tech-details-toggle
                        onClick={() => setDetailsOpen((v) => !v)}
                        className="hx-focus inline-flex cursor-pointer items-center gap-0.5 text-[11px] text-ink-3 hover:text-ink"
                      >
                        <span>{t('updates.technicalDetails')}</span>
                        {detailsOpen ? <ChevronUp className="size-3" /> : <ChevronDown className="size-3" />}
                      </button>
                    )}
                  </div>
                  {detailsOpen && effectiveError.technicalDetail && (
                    <pre
                      data-upgrade-tech-details
                      className="m-0 max-h-20 overflow-auto rounded bg-surface px-2 py-1.5 font-mono text-[10.5px] whitespace-pre-wrap text-ink-3"
                    >
                      {effectiveError.technicalDetail}
                    </pre>
                  )}
                </div>
              ) : effectiveStage === 'downloading' ? (
                /* State 3: Streaming Download */
                <div
                  data-slot="upgrade-state-downloading"
                  className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5"
                >
                  <div className="flex items-center justify-between gap-2 text-[12px]">
                    <span className="truncate font-medium text-ink">
                      Hexagon v{appUpdateInfo?.latest_version ?? (upgradeStatus?.phase.kind === 'downloading' ? upgradeStatus.phase.target_version : '')}
                    </span>
                    <Button
                      size="xs"
                      variant="ghost"
                      data-upgrade-cancel-download-btn
                      onClick={() => void cancelAppUpdateDownload()}
                    >
                      {t('common.cancel')}
                    </Button>
                  </div>
                  <div className="flex items-center justify-between font-mono text-[11px] tabular-nums text-ink-2">
                    <span data-upgrade-download-metrics>
                      {downloadPct}%{appUpdateSpeedBps ? ` · ${formatBytes(appUpdateSpeedBps)}/s` : ''}
                    </span>
                    {totalBytes != null && <span>{formatBytes(totalBytes)}</span>}
                  </div>
                  <div className="h-[3px] w-full overflow-hidden rounded-full bg-hover-2">
                    <div
                      className="h-full rounded-full bg-ink/80 transition-[width] duration-150"
                      style={{ width: `${downloadPct}%` }}
                    />
                  </div>
                </div>
              ) : effectiveStage === 'verified' ? (
                /* State 4: Ed25519 Verified & Snapshot Ready */
                <div
                  data-slot="upgrade-state-verified"
                  className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset p-2.5 text-[11.5px] text-ink-2"
                >
                  <div className="flex items-center gap-1.5">
                    <Check className="size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
                    <span className="truncate">{t('updates.verifiedSignatureRow')}</span>
                  </div>
                  <div className="flex items-center gap-1.5">
                    <Check className="size-3.5 shrink-0 text-ink-2" aria-hidden="true" />
                    <span className="truncate">{t('updates.verifiedSnapshotRow')}</span>
                  </div>
                </div>
              ) : effectiveStage === 'countdown' ? (
                /* State 5: 3-Second Auto Countdown with Explicit Escape Hatch */
                <div
                  data-slot="upgrade-state-countdown"
                  className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5"
                >
                  <div
                    data-upgrade-countdown-text
                    className="font-mono text-[12px] tabular-nums text-ink"
                  >
                    {t('updates.countdownMessage', { seconds: appUpdateCountdownSec ?? 1 })}
                  </div>
                  <div className="flex items-center justify-end gap-1.5">
                    <Button
                      size="xs"
                      variant="default"
                      data-upgrade-cancel-countdown-btn
                      onClick={cancelAppUpdateCountdown}
                    >
                      {t('common.cancel')}
                    </Button>
                    <Button
                      size="xs"
                      variant="ink"
                      data-upgrade-restart-now-btn
                      onClick={() => void executeAppUpdateRestart()}
                    >
                      {t('updates.restartNow')}
                    </Button>
                  </div>
                </div>
              ) : effectiveStage === 'ready_manual' || effectiveStage === 'restarting' ? (
                /* Safe Resting State after Countdown Cancel or Cold-Start Staged Release */
                <div
                  data-slot="upgrade-state-ready-manual"
                  className="flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset p-2.5"
                >
                  <span className="min-w-0 truncate text-[12px] text-ink-2">
                    {t('updates.readyClickToRestart')}
                  </span>
                  <Button
                    size="xs"
                    variant="ink"
                    loading={effectiveStage === 'restarting'}
                    data-upgrade-restart-now-btn
                    onClick={() => void executeAppUpdateRestart()}
                  >
                    {t('updates.restartNow')}
                  </Button>
                </div>
              ) : isAvailableUndismissed && appUpdateInfo?.latest_version ? (
                /* State 2: Update Available */
                <div
                  data-slot="upgrade-state-available"
                  className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="truncate text-[12.5px] font-semibold text-ink">
                      Hexagon v{appUpdateInfo.latest_version}
                    </span>
                    <span className="shrink-0 rounded-full bg-surface px-2 py-0.5 font-mono text-[10.5px] tabular-nums text-ink-2 ring-1 ring-line-soft">
                      {channelLabel}
                      {appUpdateInfo.payload_bytes ? ` · ${formatBytes(appUpdateInfo.payload_bytes)}` : ''}
                    </span>
                  </div>
                  {releaseNotes.length > 0 && (
                    <ul className="m-0 max-h-24 list-disc space-y-1 overflow-y-auto pl-4 text-[11.5px] leading-snug text-ink-2">
                      {releaseNotes.map((note, idx) => (
                        <li key={idx}>{note}</li>
                      ))}
                    </ul>
                  )}
                  <div className="flex items-center justify-end gap-1.5 pt-0.5">
                    <Button
                      size="xs"
                      variant="ghost"
                      data-upgrade-later-btn
                      onClick={dismissAppUpdateForLater}
                    >
                      {t('updates.later')}
                    </Button>
                    <Button
                      size="xs"
                      variant="ink"
                      data-upgrade-download-btn
                      onClick={() => void startAppUpdateDownload()}
                    >
                      {t('updates.downloadAndRestart')}
                    </Button>
                  </div>
                </div>
              ) : (
                /* State 1: Idle / Checking */
                <div
                  data-slot="upgrade-state-idle"
                  className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5"
                >
                  <div className="flex items-center justify-between gap-2 text-[12px]">
                    <div className="flex min-w-0 items-center gap-1.5">
                      <span className="truncate font-mono font-medium text-ink">v{currentVersion}</span>
                      <span className="shrink-0 rounded-full bg-surface px-1.5 py-0.5 text-[10.5px] text-ink-2 ring-1 ring-line-soft">
                        {channelLabel}
                      </span>
                    </div>
                    <Button
                      size="xs"
                      variant="default"
                      loading={appUpdateChecking}
                      data-upgrade-check-btn
                      onClick={() => void checkAppUpdate()}
                    >
                      {t('updates.checkNow')}
                    </Button>
                  </div>
                  {appUpdateChecking ? (
                    <div className="flex items-center gap-1.5 text-[11px] text-ink-3">
                      <Loader2 className="size-3 shrink-0 animate-[hx-spin_0.8s_linear_infinite]" aria-hidden="true" />
                      <span className="truncate">{t('updates.checkingQuiet')}</span>
                    </div>
                  ) : (
                    <div className="flex items-center justify-between gap-2 text-[11px] text-ink-3">
                      <span className="truncate">{t('updates.appSafeRestoreHint')}</span>
                      <button
                        type="button"
                        onClick={() => {
                          setOpen(false)
                          openSettingsOnTab('diagnostics')
                        }}
                        className="shrink-0 cursor-pointer font-medium text-accent-ink hover:underline"
                      >
                        {t('updates.viewDetails')}
                      </button>
                    </div>
                  )}
                </div>
              )}

              {/* CLI / ACP Engines Section */}
              <div className="flex flex-col gap-2">
                <div className="flex items-center justify-between text-[11px] font-semibold text-ink-3">
                  <span className="truncate">{t('updates.enginesSection')}</span>
                  <button
                    type="button"
                    onClick={() => void refreshBackendUpdates(null)}
                    className="shrink-0 cursor-pointer text-accent-ink hover:underline"
                  >
                    {t('common.refresh')}
                  </button>
                </div>
                {pendingBackendUpdates.length === 0 ? (
                  <div className="rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[11.5px] text-ink-3">
                    {t('updates.allEnginesUpToDate')}
                  </div>
                ) : (
                  pendingBackendUpdates.map((upd) => {
                    const plan = backendUpdatePlans[upd.backend_id]
                    const b = backends.find((x) => x.backend_id === upd.backend_id)
                    return (
                      <div key={upd.backend_id} className="rounded-[var(--r-sm)] bg-inset p-2.5">
                        <div className="flex items-center justify-between gap-2">
                          <div className="flex min-w-0 items-center gap-2">
                            <ProviderIcon
                              iconKey={iconKeyForBackendStatus(b ?? { backend_id: upd.backend_id })}
                              size={20}
                            />
                            <div className="min-w-0">
                              <div className="truncate text-[12px] font-semibold text-ink">
                                {b?.display_name ?? upd.backend_id}
                              </div>
                              <div className="font-mono text-[10.5px] tabular-nums text-ink-3">
                                v{upd.installed_version ?? '?'} → v{upd.latest_version ?? '?'}
                              </div>
                            </div>
                          </div>
                          {!plan ? (
                            <Button size="xs" variant="default" onClick={() => void prepareBackendUpdate(upd.backend_id)}>
                              {t('updates.prepareBtn')}
                            </Button>
                          ) : plan.runnable ? (
                            <Button size="xs" variant="primary" onClick={() => void confirmBackendUpdate(plan)}>
                              {t('updates.installNow')}
                            </Button>
                          ) : (
                            <Badge variant="neutral" data-update-readonly>
                              {t('updates.readOnlyNoSource')}
                            </Badge>
                          )}
                        </div>
                      </div>
                    )
                  })
                )}
              </div>
            </div>
          </div>,
          document.body,
        )}
    </>
  )
}
