// Wave 3.4A + V414 §4 Built-in `hex` CLI Status & 1-Click PATH Installer Card.
// Single source of truth: consumes runtime-resolved `manual_command` & `drift_status` from backend;
// zero hardcoded bundle paths or frontend-constructed shell commands.
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, Copy, Terminal } from 'lucide-react'
import { useAppStore } from '@/store'
import { APP_VERSION } from '@/lib/appVersion'
import { toastOk } from '@/toast'
import { HexagonLogo } from '@/components/ui/HexagonLogo'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'

const USAGE_EXAMPLE_CMD = 'hex status && hex sessions'
const DEFAULT_CLI_PATH = '~/.local/bin/hex'

export type HexCliCardMode = 'installed' | 'update_available' | 'not_installed'

export function HexCliStatusCard({
  modeOverride,
  installedVersion,
  bundledVersion,
}: {
  modeOverride?: HexCliCardMode
  installedVersion?: string
  bundledVersion?: string
} = {}) {
  const { t } = useTranslation()
  const cliStatus = useAppStore((s) => s.cliStatus)
  const cliStatusDetail = useAppStore((s) => s.cliStatusDetail)
  const upgradeStatus = useAppStore((s) => s.upgradeStatus)
  const refreshCliStatus = useAppStore((s) => s.refreshCliStatus)
  const installCli = useAppStore((s) => s.installCli)

  const [busy, setBusy] = useState(false)
  const [showManualFallback, setShowManualFallback] = useState(false)
  const [copiedCmd, setCopiedCmd] = useState(false)
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  useEffect(() => {
    void refreshCliStatus()
  }, [refreshCliStatus])

  useEffect(
    () => () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    },
    [],
  )

  const appVer = bundledVersion ?? upgradeStatus?.current_version ?? APP_VERSION
  const driftStatus = cliStatusDetail?.drift_status
  const manualCommand = cliStatusDetail?.manual_command?.trim() || null
  const autoInstallDisabled =
    cliStatus === 'unavailable' ||
    cliStatus === 'blocked' ||
    driftStatus === 'missing_bundled_binary'

  const effectiveMode: HexCliCardMode =
    modeOverride ??
    (driftStatus === 'stale_target'
      ? 'update_available'
      : cliStatus === 'installed' || driftStatus === 'current'
        ? installedVersion && installedVersion !== appVer
          ? 'update_available'
          : 'installed'
        : 'not_installed')

  const copyText = (text: string, toastMsg: string) => {
    void navigator.clipboard?.writeText(text).catch(() => {})
    setCopiedCmd(true)
    toastOk(toastMsg)
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current)
    copyTimerRef.current = setTimeout(() => {
      copyTimerRef.current = null
      setCopiedCmd(false)
    }, 1_600)
  }

  const handleInstall = async () => {
    setBusy(true)
    try {
      const result = await installCli()
      if (result === 'blocked' || result === 'unavailable') {
        setShowManualFallback(true)
      } else if (result === 'installed') {
        setShowManualFallback(false)
      }
    } catch {
      setShowManualFallback(true)
    } finally {
      setBusy(false)
    }
  }

  return (
    <div
      data-slot="hex-cli-status-card"
      data-hex-cli-mode={effectiveMode}
      data-hex-cli-drift={driftStatus ?? ''}
      className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <HexagonLogo size={28} className="shrink-0" />
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="truncate text-[13px] font-semibold text-ink">{t('hexCli.title')}</span>
              {effectiveMode === 'installed' && (
                <Badge variant="neutral" data-hex-cli-pill="installed">
                  <span className="size-1.5 shrink-0 rounded-full bg-green" aria-hidden="true" />
                  <span className="truncate">{t('hexCli.statusInstalled')}</span>
                </Badge>
              )}
              {effectiveMode === 'update_available' && (
                <Badge variant="neutral" data-hex-cli-pill="update_available">
                  <span className="size-1.5 shrink-0 rounded-full bg-accent-strong" aria-hidden="true" />
                  <span className="truncate">{t('hexCli.statusUpdateAvailable')}</span>
                </Badge>
              )}
              {effectiveMode === 'not_installed' && (
                <Badge variant="neutral" data-hex-cli-pill="not_installed">
                  <span className="size-1.5 shrink-0 rounded-full ring-1 ring-ink-3" aria-hidden="true" />
                  <span className="truncate">{t('hexCli.statusNotInstalled')}</span>
                </Badge>
              )}
            </div>
            <p className="mt-0.5 truncate text-[11.5px] text-ink-2" title={t('hexCli.subtitle')}>
              {t('hexCli.subtitle')}
            </p>
          </div>
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-1.5">
          {effectiveMode === 'installed' && (
            <>
              <span className="hidden font-mono text-[11px] tabular-nums text-ink-3 sm:inline" data-hex-cli-path>
                {cliStatusDetail?.installed_target || DEFAULT_CLI_PATH} · v{appVer}
              </span>
              <Button
                size="xs"
                variant="default"
                data-hex-cli-copy-example-btn
                onClick={() => copyText(USAGE_EXAMPLE_CMD, t('hexCli.exampleCopied'))}
              >
                <Terminal className="size-3" />
                <span className="truncate">{t('hexCli.copyExample')}</span>
              </Button>
            </>
          )}

          {effectiveMode === 'update_available' && (
            <>
              <span className="font-mono text-[11px] tabular-nums text-ink-3" data-hex-cli-delta>
                {installedVersion && installedVersion !== appVer
                  ? `v${installedVersion} → v${appVer}`
                  : t('hexCli.staleTargetDelta', { version: appVer })}
              </span>
              {autoInstallDisabled && manualCommand ? (
                <Button
                  size="xs"
                  variant="ink"
                  data-hex-cli-copy-update-btn
                  onClick={() => {
                    setShowManualFallback(true)
                    copyText(manualCommand, t('hexCli.manualCmdCopied'))
                  }}
                >
                  <Copy className="size-3" />
                  <span className="truncate">{t('hexCli.copyUpdateCmd')}</span>
                </Button>
              ) : (
                <Button
                  size="xs"
                  variant="ink"
                  loading={busy}
                  disabled={autoInstallDisabled}
                  data-hex-cli-update-btn
                  onClick={() => void handleInstall()}
                >
                  <span className="truncate">{t('hexCli.updateBtn')}</span>
                </Button>
              )}
            </>
          )}

          {effectiveMode === 'not_installed' && (
            <Button
              size="xs"
              variant="ink"
              loading={busy}
              disabled={autoInstallDisabled}
              data-hex-cli-install-btn
              onClick={() => void handleInstall()}
            >
              <span className="truncate">{t('hexCli.installBtn')}</span>
            </Button>
          )}

          <IconButton
            size="sm"
            label={t('hexCli.copyManualCmd')}
            disabled={!manualCommand}
            data-hex-cli-copy-manual-btn
            onClick={() => {
              if (!manualCommand) return
              setShowManualFallback(true)
              copyText(manualCommand, t('hexCli.manualCmdCopied'))
            }}
          >
            {copiedCmd ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
          </IconButton>
        </div>
      </div>

      {effectiveMode === 'installed' && cliStatusDetail?.on_path === false && (
        <div
          data-hex-cli-not-on-path
          className="rounded-[var(--r-sm)] bg-inset px-3 py-1.5 text-[11.5px] text-ink-2 ring-1 ring-line-soft"
        >
          {t('hexCli.notOnPathHint')}
        </div>
      )}

      {(showManualFallback || (cliStatus === 'blocked' && effectiveMode !== 'installed')) && (
        <div
          data-slot="hex-cli-manual-bar"
          className="flex flex-col gap-1.5 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[11.5px] ring-1 ring-line-soft"
        >
          <div className="flex flex-wrap items-center justify-between gap-2">
            {manualCommand ? (
              <span
                data-hex-cli-manual-cmd
                className="min-w-0 flex-1 truncate font-mono text-ink-2"
                title={manualCommand}
              >
                {manualCommand}
              </span>
            ) : (
              <span data-hex-cli-manual-unavailable className="min-w-0 flex-1 text-ink-3">
                {t('hexCli.manualCmdUnavailable')}
              </span>
            )}
            <Button
              size="xs"
              variant="ghost"
              disabled={!manualCommand}
              data-hex-cli-manual-bar-copy-btn
              onClick={() => {
                if (manualCommand) copyText(manualCommand, t('hexCli.manualCmdCopied'))
              }}
            >
              <Copy className="size-3" />
              {t('common.copy')}
            </Button>
          </div>
          {cliStatusDetail?.ephemeral_bundle && manualCommand && (
            <p data-hex-cli-ephemeral-hint className="text-[11px] text-ink-3">
              {t('hexCli.ephemeralBundleHint')}
            </p>
          )}
        </div>
      )}
    </div>
  )
}
