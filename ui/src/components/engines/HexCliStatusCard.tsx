// Wave 3.4A Built-in `hex` CLI Status & 1-Click PATH Installer Card (W34A-UX §2.2).
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Check, Copy, Terminal } from 'lucide-react'
import { useAppStore } from '@/store'
import { toastOk } from '@/toast'
import { HexagonLogo } from '@/components/ui/HexagonLogo'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'

const MANUAL_INSTALL_CMD = 'ln -sf "/Applications/Hexagon.app/Contents/MacOS/hex" "$HOME/.local/bin/hex"'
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

  const appVer = bundledVersion ?? upgradeStatus?.current_version ?? '0.3.5'
  const effectiveMode: HexCliCardMode =
    modeOverride ??
    (cliStatus === 'installed'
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
      className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3.5 shadow-[var(--shadow-card)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-3">
        <div className="flex min-w-0 flex-1 items-center gap-3">
          <div className="grid size-7 shrink-0 place-items-center rounded-[7px] bg-ink text-page">
            <HexagonLogo size={18} />
          </div>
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
                {DEFAULT_CLI_PATH} · v{appVer}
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
                v{installedVersion ?? '0.2.0'} → v{appVer}
              </span>
              <Button
                size="xs"
                variant="ink"
                loading={busy}
                data-hex-cli-update-btn
                onClick={() => void handleInstall()}
              >
                <span className="truncate">{t('hexCli.updateBtn')}</span>
              </Button>
            </>
          )}

          {effectiveMode === 'not_installed' && (
            <Button
              size="xs"
              variant="ink"
              loading={busy}
              data-hex-cli-install-btn
              onClick={() => void handleInstall()}
            >
              <span className="truncate">{t('hexCli.installBtn')}</span>
            </Button>
          )}

          <IconButton
            size="sm"
            label={t('hexCli.copyManualCmd')}
            data-hex-cli-copy-manual-btn
            onClick={() => {
              setShowManualFallback(true)
              copyText(MANUAL_INSTALL_CMD, t('hexCli.manualCmdCopied'))
            }}
          >
            {copiedCmd ? <Check className="size-3.5" /> : <Copy className="size-3.5" />}
          </IconButton>
        </div>
      </div>

      {(showManualFallback || cliStatus === 'blocked') && (
        <div
          data-slot="hex-cli-manual-bar"
          className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[11.5px] ring-1 ring-line-soft"
        >
          <span className="min-w-0 flex-1 truncate font-mono text-ink-2" title={MANUAL_INSTALL_CMD}>
            {MANUAL_INSTALL_CMD}
          </span>
          <Button
            size="xs"
            variant="ghost"
            onClick={() => copyText(MANUAL_INSTALL_CMD, t('hexCli.manualCmdCopied'))}
          >
            <Copy className="size-3" />
            {t('common.copy')}
          </Button>
        </div>
      )}
    </div>
  )
}
