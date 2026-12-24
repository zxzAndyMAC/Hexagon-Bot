// §3.2 Daemon Disconnect / Reconnect / D21 Lossless Recovery Top Banner (34px, D37 neutral, NO full-screen overlay).
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { CheckCircle2, RefreshCw, X } from 'lucide-react'
import { useAppStore } from '@/store'
import { Button } from '@/components/ui/button'

export function ConnectionStatusBanner() {
  const { t } = useTranslation()
  const connectionError = useAppStore((s) => s.connectionError)
  const bootstrapping = useAppStore((s) => s.bootstrapping)
  const bootstrap = useAppStore((s) => s.bootstrap)
  const sessionsCount = useAppStore((s) => s.sessions.length)
  const [sawDisconnect, setSawDisconnect] = useState(Boolean(connectionError))
  const [showReconnected, setShowReconnected] = useState(false)

  const hasError = Boolean(connectionError)
  if (hasError) {
    if (!sawDisconnect) setSawDisconnect(true)
    if (showReconnected) setShowReconnected(false)
  } else if (!bootstrapping && sawDisconnect) {
    setSawDisconnect(false)
    setShowReconnected(true)
  }

  useEffect(() => {
    if (!showReconnected) return
    const timer = setTimeout(() => {
      setShowReconnected(false)
    }, 5000)
    return () => clearTimeout(timer)
  }, [showReconnected])

  if (connectionError || (sawDisconnect && bootstrapping)) {
    return (
      <div
        role="status"
        data-slot="connection-status-banner"
        data-connection-state="reconnecting"
        className="flex h-[34px] shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-inset px-4 text-[12px] text-ink-2"
      >
        <div className="flex min-w-0 items-center gap-2">
          <span
            aria-hidden="true"
            className="size-3 shrink-0 animate-[hx-spin_0.8s_linear_infinite] rounded-full border-[1.5px] border-line-strong border-t-ink"
          />
          <span className="truncate">{t('shell.reconnectingDaemon')}</span>
        </div>
        <Button
          size="xs"
          variant="default"
          loading={bootstrapping}
          data-connection-retry-btn
          onClick={() => void bootstrap()}
        >
          <RefreshCw className="size-3" />
          {t('shell.retryNow')}
        </Button>
      </div>
    )
  }

  if (showReconnected) {
    return (
      <div
        role="status"
        data-slot="d21-restored-banner"
        className="hx-enter-subtle flex h-[34px] shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-inset px-4 text-[12px] text-ink-2"
      >
        <div className="flex min-w-0 items-center gap-2">
          <CheckCircle2 className="size-3.5 shrink-0 text-ink-3" />
          <span className="truncate">
            {t('shell.restoredSessionsNotice', { count: sessionsCount })}
          </span>
        </div>
        <button
          type="button"
          aria-label={t('common.close')}
          data-d21-restored-dismiss
          onClick={() => setShowReconnected(false)}
          className="hx-focus inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-ink"
        >
          <X className="size-3" />
        </button>
      </div>
    )
  }

  return null
}
