// D41-P0 / Supplement §2.1 System Permissions & Privacy Settings Tab.
// - Compact `divide-y divide-line-soft rounded-[var(--r-sm)] bg-inset` rows with 28x28 icon boxes
// - D37 strictly neutral 6px dot pills (zero green/yellow/red filled badge washes)
// - Hide Request button when granted; show loading lock during macOS native prompt
// - Shell PATH summary card (status + directory_count ONLY; zero raw $PATH leakage; abnormal left orange stripe)
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import {
  Accessibility,
  Bell,
  Camera,
  ExternalLink,
  Mic,
  Monitor,
  RefreshCw,
  Shield,
  Terminal,
  Wrench,
} from 'lucide-react'
import { useAppStore } from '@/store'
import type { SystemPermissionKind, SystemPermissionStatus } from '@/transport'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Switch } from '@/components/ui/switch'
import { Tooltip, TooltipContent, TooltipTrigger } from '@/components/ui/tooltip'

function permissionDotTone(status: SystemPermissionStatus): 'on' | 'warn' | 'err' | 'off' {
  if (status === 'granted') return 'on'
  if (status === 'needs_restart') return 'warn'
  if (status === 'denied') return 'err'
  return 'off'
}

function permissionIcon(kind: SystemPermissionKind) {
  switch (kind) {
    case 'accessibility':
      return Accessibility
    case 'screen_recording':
      return Monitor
    case 'microphone':
      return Mic
    case 'notifications':
      return Bell
    case 'camera':
      return Camera
    case 'automation':
      return Wrench
    default:
      return Shield
  }
}

export function SystemPermissionsTab() {
  const { t } = useTranslation()
  const systemPermissions = useAppStore((s) => s.systemPermissions)
  const loading = useAppStore((s) => s.systemPermissionsLoading)
  const shellPathStatus = useAppStore((s) => s.shellPathStatus)
  const notificationPrefs = useAppStore((s) => s.notificationPrefs)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const sessions = useAppStore((s) => s.sessions)

  const refreshSystemPermissions = useAppStore((s) => s.refreshSystemPermissions)
  const requestSystemPermission = useAppStore((s) => s.requestSystemPermission)
  const openSystemPermissionSettings = useAppStore((s) => s.openSystemPermissionSettings)
  const refreshShellPathStatus = useAppStore((s) => s.refreshShellPathStatus)
  const updateNotificationPrefs = useAppStore((s) => s.updateNotificationPrefs)
  const toggleSessionNotificationMute = useAppStore((s) => s.toggleSessionNotificationMute)

  const [requestingKind, setRequestingKind] = useState<SystemPermissionKind | null>(null)

  useEffect(() => {
    void refreshSystemPermissions()
    void refreshShellPathStatus()
  }, [refreshSystemPermissions, refreshShellPathStatus])

  const activeSessionTitle = activeSessionId
    ? sessions.find((s) => s.session_id === activeSessionId)?.title ?? activeSessionId
    : null
  const activeSessionMuted = Boolean(activeSessionId && notificationPrefs.mutedSessions[activeSessionId])

  const handleRequest = async (kind: SystemPermissionKind) => {
    setRequestingKind(kind)
    try {
      await requestSystemPermission(kind)
    } finally {
      setRequestingKind(null)
    }
  }

  const shellPathAbnormal =
    shellPathStatus != null && shellPathStatus.status !== 'loaded' && shellPathStatus.status !== 'pending'

  return (
    <div className="flex min-w-0 flex-col gap-4" data-slot="system-permissions-tab">
      {/* Block A: 6 macOS System Permissions (compact bg-inset rows + D37 neutral dot pills) */}
      <section
        data-slot="macos-permissions-section"
        className="flex flex-col gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Shield className="size-4 text-ink-2" />
            <div>
              <h3 className="text-[13.5px] font-semibold text-ink">{t('permissions.title')}</h3>
              <p className="text-[11.5px] text-ink-2">{t('permissions.subtitle')}</p>
            </div>
          </div>
          <Button
            size="xs"
            variant="ghost"
            loading={loading}
            data-permissions-refresh-btn
            onClick={() => {
              void refreshSystemPermissions()
              void refreshShellPathStatus()
            }}
          >
            <RefreshCw className="size-3" />
            {t('common.refresh')}
          </Button>
        </div>

        <div className="divide-y divide-line-soft overflow-hidden rounded-[var(--r-sm)] bg-inset shadow-[inset_0_0_0_1px_var(--line-soft)]">
          {systemPermissions.map((row) => {
            const RowIcon = permissionIcon(row.kind)
            const isGranted = row.status === 'granted'
            const isUnavailable = row.status === 'unavailable'
            const isRequesting = requestingKind === row.kind
            return (
              <div
                key={row.kind}
                data-permission-row={row.kind}
                data-permission-status={row.status}
                className="flex min-h-[52px] flex-wrap items-center justify-between gap-2.5 px-3 py-2.5"
              >
                <div className="flex min-w-0 flex-1 items-center gap-2.5">
                  <div className="grid size-7 shrink-0 place-items-center rounded-[var(--r-sm)] border border-line-soft bg-surface text-ink-2">
                    <RowIcon className="size-3.5" aria-hidden="true" />
                  </div>
                  <div className="min-w-0 flex-1">
                    <div className="text-[12.5px] font-medium text-ink">
                      {t(`permissions.kind.${row.kind}`)}
                    </div>
                    <p className="truncate text-[11.5px] text-ink-3">{row.purpose}</p>
                  </div>
                </div>

                <div className="flex shrink-0 items-center gap-2">
                  <Badge variant="neutral" data-permission-status-pill={row.kind}>
                    <Dot tone={permissionDotTone(row.status)} />
                    {t(`permissions.status.${row.status}`)}
                  </Badge>

                  {!isGranted && (
                    <Button
                      size="xs"
                      variant="default"
                      loading={isRequesting}
                      disabled={isUnavailable || requestingKind !== null}
                      data-permission-request-btn={row.kind}
                      onClick={() => void handleRequest(row.kind)}
                    >
                      {t('permissions.requestBtn')}
                    </Button>
                  )}

                  <Tooltip>
                    <TooltipTrigger asChild>
                      <IconButton
                        label={t('permissions.openSettingsBtn')}
                        size="sm"
                        data-permission-settings-btn={row.kind}
                        onClick={() => void openSystemPermissionSettings(row.kind)}
                      >
                        <ExternalLink className="size-3.5" />
                      </IconButton>
                    </TooltipTrigger>
                    <TooltipContent>{t('permissions.openSettingsBtn')}</TooltipContent>
                  </Tooltip>
                </div>
              </div>
            )
          })}
        </div>
      </section>

      {/* Block B: Login Shell PATH Diagnostic Summary (Zero raw $PATH dump) */}
      <section
        data-slot="shell-path-section"
        className={[
          'flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]',
          shellPathAbnormal ? 'border-l-2 border-l-[var(--orange)]' : '',
        ].join(' ')}
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Terminal className="size-4 text-ink-2" />
            <div>
              <h3 className="text-[13.5px] font-semibold text-ink">{t('permissions.shellPathTitle')}</h3>
              <p className="text-[11.5px] text-ink-2">{t('permissions.shellPathDesc')}</p>
            </div>
          </div>
          <div className="flex items-center gap-2">
            {shellPathStatus && (
              <Badge variant="neutral" data-shell-path-status={shellPathStatus.status}>
                <Dot
                  tone={
                    shellPathStatus.status === 'loaded'
                      ? 'on'
                      : shellPathStatus.status === 'pending'
                        ? 'off'
                        : 'warn'
                  }
                />
                {t(`permissions.shellStatus.${shellPathStatus.status}`)}
              </Badge>
            )}
            <Button
              size="xs"
              variant="ghost"
              onClick={() => void refreshShellPathStatus()}
            >
              <RefreshCw className="size-3" />
              {t('common.refresh')}
            </Button>
          </div>
        </div>

        <div
          data-shell-path-summary
          className="flex items-center justify-between rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
        >
          <span>{t('permissions.shellDirCountLabel')}</span>
          <span className="font-mono font-medium text-ink tabular-nums" data-shell-path-dir-count>
            {shellPathStatus?.directory_count ?? 0}
          </span>
        </div>
      </section>

      {/* Block C: Per-Event Desktop Notification Preferences & Session Mute */}
      <section
        data-slot="notification-prefs-section"
        className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div className="flex items-center gap-2">
          <Bell className="size-4 text-ink-2" />
          <div>
            <h3 className="text-[13.5px] font-semibold text-ink">{t('permissions.notifPrefsTitle')}</h3>
            <p className="text-[11.5px] text-ink-2">{t('permissions.notifPrefsSubtitle')}</p>
          </div>
        </div>

        <div className="divide-y divide-line-soft overflow-hidden rounded-[var(--r-sm)] bg-inset shadow-[inset_0_0_0_1px_var(--line-soft)]">
          <label className="flex min-h-[44px] items-center justify-between gap-3 px-3 py-2 text-[12px] text-ink">
            <span>{t('permissions.notifTurnCompleted')}</span>
            <Switch
              checked={!notificationPrefs.muteTurn}
              aria-label={t('permissions.notifTurnCompleted')}
              data-notif-turn-switch
              onCheckedChange={(enabled) => void updateNotificationPrefs({ muteTurn: !enabled })}
            />
          </label>
          <label className="flex min-h-[44px] items-center justify-between gap-3 px-3 py-2 text-[12px] text-ink">
            <span>{t('permissions.notifNeedsYou')}</span>
            <Switch
              checked={!notificationPrefs.muteNeedsYou}
              aria-label={t('permissions.notifNeedsYou')}
              data-notif-needs-you-switch
              onCheckedChange={(enabled) => void updateNotificationPrefs({ muteNeedsYou: !enabled })}
            />
          </label>
          {activeSessionId && (
            <label className="flex min-h-[44px] items-center justify-between gap-3 px-3 py-2 text-[12px] text-ink">
              <span className="truncate">
                {t('permissions.notifMuteActiveSession', { title: activeSessionTitle })}
              </span>
              <Switch
                checked={activeSessionMuted}
                aria-label={t('permissions.notifMuteActiveSession', { title: activeSessionTitle })}
                data-notif-session-mute-switch
                onCheckedChange={() => void toggleSessionNotificationMute(activeSessionId)}
              />
            </label>
          )}
        </div>
      </section>
    </div>
  )
}
