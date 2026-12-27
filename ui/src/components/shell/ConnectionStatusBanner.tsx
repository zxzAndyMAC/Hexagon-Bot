// §3.2 + P1-6A (`INV-P1BC-12`) Daemon Disconnect / Wake-Racing Reconnect / Recovery Summary Top Banner.
// Preserves D37 neutral 34px top bar, A07 cold-start suppression, B1 retry-in-flight semantics,
// and surfaces an explicit dismissible cross-disconnect recovery summary card (NEVER silently replaying writes).
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { AlertTriangle, CheckCircle2, RefreshCw, X } from 'lucide-react'
import { useAppStore } from '@/store'
import { Button } from '@/components/ui/button'

function formatDowntime(ms: number): string {
  if (ms < 1000) return `${Math.max(1, Math.round(ms))}ms`
  const secs = ms / 1000
  if (secs < 60) return `${secs.toFixed(1)}s`
  const mins = Math.floor(secs / 60)
  const rem = Math.round(secs % 60)
  return `${mins}m ${rem}s`
}

export function ConnectionStatusBanner() {
  const { t } = useTranslation()
  const connectionError = useAppStore((s) => s.connectionError)
  const bootstrapping = useAppStore((s) => s.bootstrapping)
  const bootstrap = useAppStore((s) => s.bootstrap)
  const sessionsCount = useAppStore((s) => s.sessions.length)
  const supervisorState = useAppStore((s) => s.connectionSupervisorState)
  const recoverySummary = useAppStore((s) => s.connectionRecoverySummary)
  const dismissRecoverySummary = useAppStore((s) => s.dismissConnectionRecoverySummary)
  const setActiveView = useAppStore((s) => s.setActiveView)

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

  const supervisorReconnecting =
    supervisorState.kind === 'wake_racing' || supervisorState.kind === 'backoff_wait'

  if (connectionError || (sawDisconnect && bootstrapping) || supervisorReconnecting) {
    const statusText =
      supervisorState.kind === 'wake_racing'
        ? t('shell.wakeRacingReconnect')
        : supervisorState.kind === 'backoff_wait'
          ? t('shell.backoffReconnect', {
              attempt: supervisorState.attempt + 1,
              delayMs: supervisorState.next_delay_ms,
            })
          : t('shell.reconnectingDaemon')

    const dataState =
      supervisorState.kind === 'wake_racing' || supervisorState.kind === 'backoff_wait'
        ? supervisorState.kind
        : 'reconnecting'

    return (
      <div
        role="status"
        data-slot="connection-status-banner"
        data-connection-state={dataState}
        className="flex h-[34px] shrink-0 items-center justify-between gap-2 border-b border-line-soft bg-inset px-4 text-[12px] text-ink-2"
      >
        <div className="flex min-w-0 items-center gap-2">
          <span
            aria-hidden="true"
            className="size-3 shrink-0 animate-[hx-spin_0.8s_linear_infinite] rounded-full border-[1.5px] border-line-strong border-t-ink"
          />
          <span className="truncate">{statusText}</span>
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

  if (recoverySummary) {
    const hasUnconfirmed = recoverySummary.hadUnconfirmedWriteInFlight
    const summaryLine = recoverySummary.resumedFromLastSeq
      ? t('shell.recoveryIncrementalSummary')
      : t('shell.recoveryResyncSummary')
    return (
      <div
        role="status"
        data-slot="connection-recovery-card"
        data-recovery-resumed={recoverySummary.resumedFromLastSeq ? 'true' : 'false'}
        data-recovery-unconfirmed-write={hasUnconfirmed ? 'true' : 'false'}
        className={[
          'hx-enter-subtle flex shrink-0 flex-col gap-1.5 border-b border-line-soft bg-inset px-4 py-2 text-[12px] text-ink-2',
          hasUnconfirmed ? 'border-l-2 border-l-[var(--orange)]' : '',
        ].join(' ')}
      >
        <div className="flex items-center justify-between gap-2">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            {hasUnconfirmed ? (
              <AlertTriangle className="size-3.5 shrink-0 text-orange-ink" aria-hidden="true" />
            ) : (
              <CheckCircle2 className="size-3.5 shrink-0 text-ink-3" aria-hidden="true" />
            )}
            <span className="font-medium text-ink">{t('shell.recoveryCardTitle')}</span>
            <span className="truncate text-ink-2">{summaryLine}</span>
            {recoverySummary.downtimeMs > 0 && (
              <span
                data-recovery-downtime
                className="rounded-full bg-surface px-2 py-0.5 font-mono text-[11px] text-ink-3 ring-1 ring-line-soft tabular-nums"
              >
                {t('shell.recoveryDowntime', { duration: formatDowntime(recoverySummary.downtimeMs) })}
              </span>
            )}
          </div>
          <button
            type="button"
            aria-label={t('common.close')}
            data-connection-recovery-dismiss
            onClick={dismissRecoverySummary}
            className="hx-focus inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover hover:text-ink"
          >
            <X className="size-3" />
          </button>
        </div>

        {hasUnconfirmed && (
          <div
            data-slot="connection-recovery-write-warning"
            className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-xs)] bg-surface px-2.5 py-1.5 text-[11.5px] text-orange-ink ring-1 ring-line"
          >
            <span>
              {t('shell.recoveryUnconfirmedWriteWarning', {
                count: Math.max(1, recoverySummary.unconfirmedWriteCount),
              })}
            </span>
            <Button
              size="xs"
              variant="default"
              data-recovery-review-btn
              onClick={() => {
                setActiveView('needs-you')
                dismissRecoverySummary()
              }}
            >
              {t('shell.recoveryReviewPending')}
            </Button>
          </div>
        )}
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
