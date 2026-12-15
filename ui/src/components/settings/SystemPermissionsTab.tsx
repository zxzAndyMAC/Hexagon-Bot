// D41-P0 System Permissions & Privacy Settings Tab (frozen R5 contract).
// - Fetches 6 macOS permissions via `hex_system_permissions_status({})` (Row[])
// - Explicit user-triggered `hex_request_system_permission({ kind })` & `hex_open_system_permission_settings({ kind })`
// - Login Shell PATH summary via `hex_shell_path_status({})` (status + directory_count ONLY; zero raw env leakage)
// - Per-event desktop notification toggles & active session mute synced via `hex_notification_context`
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Bell, ExternalLink, RefreshCw, Shield, Terminal } from 'lucide-react'
import { useAppStore } from '@/store'
import type { SystemPermissionKind, SystemPermissionStatus } from '@/transport'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Switch } from '@/components/ui/switch'

function permissionBadgeVariant(status: SystemPermissionStatus): 'ok' | 'warn' | 'err' | 'neutral' {
  if (status === 'granted') return 'ok'
  if (status === 'needs_restart') return 'warn'
  if (status === 'denied') return 'err'
  return 'neutral'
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

  return (
    <div className="flex min-w-0 flex-col gap-4" data-slot="system-permissions-tab">
      {/* 6 macOS System Permissions */}
      <section
        data-slot="macos-permissions-section"
        className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Shield className="size-4 text-ink-2" />
            <div>
              <h3 className="text-[13px] font-semibold text-ink">{t('permissions.title')}</h3>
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

        <div className="flex flex-col gap-2">
          {systemPermissions.map((row) => (
            <div
              key={row.kind}
              data-permission-row={row.kind}
              data-permission-status={row.status}
              className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 shadow-[inset_0_0_0_1px_var(--line-soft)]"
            >
              <div className="min-w-0 flex-1">
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-[12.5px] font-medium text-ink">
                    {t(`permissions.kind.${row.kind}`)}
                  </span>
                  <Badge variant={permissionBadgeVariant(row.status)} data-permission-status-pill={row.kind}>
                    {t(`permissions.status.${row.status}`)}
                  </Badge>
                </div>
                <p className="mt-0.5 text-[11.5px] text-ink-3">{row.purpose}</p>
              </div>
              <div className="flex shrink-0 items-center gap-1.5">
                <Button
                  size="xs"
                  variant="default"
                  loading={requestingKind === row.kind}
                  disabled={row.status === 'granted' || row.status === 'unavailable'}
                  data-permission-request-btn={row.kind}
                  onClick={() => void handleRequest(row.kind)}
                >
                  {t('permissions.requestBtn')}
                </Button>
                <Button
                  size="xs"
                  variant="ghost"
                  data-permission-settings-btn={row.kind}
                  onClick={() => void openSystemPermissionSettings(row.kind)}
                >
                  <ExternalLink className="size-3" />
                  {t('permissions.openSettingsBtn')}
                </Button>
              </div>
            </div>
          ))}
        </div>
      </section>

      {/* Login Shell PATH Diagnostic Summary (Zero raw env var leakage) */}
      <section
        data-slot="shell-path-section"
        className="flex flex-col gap-2 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]"
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <Terminal className="size-4 text-ink-2" />
            <h3 className="text-[13px] font-semibold text-ink">{t('permissions.shellPathTitle')}</h3>
          </div>
          {shellPathStatus && (
            <Badge
              variant={shellPathStatus.status === 'loaded' ? 'ok' : shellPathStatus.status === 'pending' ? 'neutral' : 'warn'}
              data-shell-path-status={shellPathStatus.status}
            >
              {t(`permissions.shellStatus.${shellPathStatus.status}`)}
            </Badge>
          )}
        </div>
        <p className="text-[11.5px] text-ink-2">{t('permissions.shellPathDesc')}</p>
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

      {/* Per-Event Desktop Notification Preferences & Session Mute */}
      <section
        data-slot="notification-prefs-section"
        className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]"
      >
        <div className="flex items-center gap-2">
          <Bell className="size-4 text-ink-2" />
          <div>
            <h3 className="text-[13px] font-semibold text-ink">{t('permissions.notifPrefsTitle')}</h3>
            <p className="text-[11.5px] text-ink-2">{t('permissions.notifPrefsSubtitle')}</p>
          </div>
        </div>

        <div className="flex flex-col gap-2">
          <label className="flex items-center justify-between gap-3 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink">
            <span>{t('permissions.notifTurnCompleted')}</span>
            <Switch
              checked={!notificationPrefs.muteTurn}
              aria-label={t('permissions.notifTurnCompleted')}
              data-notif-turn-switch
              onCheckedChange={(enabled) => void updateNotificationPrefs({ muteTurn: !enabled })}
            />
          </label>
          <label className="flex items-center justify-between gap-3 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink">
            <span>{t('permissions.notifNeedsYou')}</span>
            <Switch
              checked={!notificationPrefs.muteNeedsYou}
              aria-label={t('permissions.notifNeedsYou')}
              data-notif-needs-you-switch
              onCheckedChange={(enabled) => void updateNotificationPrefs({ muteNeedsYou: !enabled })}
            />
          </label>
          {activeSessionId && (
            <label className="flex items-center justify-between gap-3 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink">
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
