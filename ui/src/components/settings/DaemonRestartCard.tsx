// Wave 3.4A Safe Restart Background Engine Card with active-turn confirmation dialog (initial focus on Cancel).
import { useEffect, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { RotateCw, Server } from 'lucide-react'
import { useAppStore } from '@/store'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@/components/ui/dialog'

export function DaemonRestartCard() {
  const { t } = useTranslation()
  const connected = useAppStore((s) => s.connected)
  const daemonPid = useAppStore((s) => s.daemonPid)
  const daemonRestartStage = useAppStore((s) => s.daemonRestartStage)
  const liveTurns = useAppStore((s) => s.liveTurns)
  const restartDaemonSafely = useAppStore((s) => s.restartDaemonSafely)

  const [confirmOpen, setConfirmOpen] = useState(false)
  const cancelBtnRef = useRef<HTMLButtonElement | null>(null)

  const activeTurnCount = Object.keys(liveTurns).length
  const busy = daemonRestartStage === 'draining' || daemonRestartStage === 'restarting'

  useEffect(() => {
    if (!confirmOpen) return
    const timer = setTimeout(() => {
      cancelBtnRef.current?.focus()
    }, 0)
    return () => clearTimeout(timer)
  }, [confirmOpen])

  const handleRestartClick = () => {
    if (activeTurnCount > 0) {
      setConfirmOpen(true)
      return
    }
    void restartDaemonSafely()
  }

  const stageLabel =
    daemonRestartStage === 'draining'
      ? t('diagnostics.restartStageDraining')
      : daemonRestartStage === 'restarting'
        ? t('diagnostics.restartStageRestarting')
        : daemonRestartStage === 'reconnected'
          ? t('diagnostics.restartStageReconnected')
          : connected
            ? t('diagnostics.engineRunning')
            : t('diagnostics.engineDisconnected')

  return (
    <>
      <section
        data-slot="daemon-restart-card"
        aria-label={t('diagnostics.restartEngineTitle')}
        className="flex flex-wrap items-center justify-between gap-3 rounded-[var(--r-card)] bg-surface p-4 shadow-[var(--shadow-card)]"
      >
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <Server className="size-4 shrink-0 text-ink-2" aria-hidden="true" />
            <h3 className="truncate text-[13.5px] font-semibold text-ink">
              {t('diagnostics.restartEngineTitle')}
            </h3>
            <Badge variant="neutral" data-daemon-restart-stage={daemonRestartStage}>
              <Dot
                tone={busy ? 'warn' : connected ? 'on' : 'err'}
                pulse={busy}
              />
              <span className="truncate">{stageLabel}</span>
            </Badge>
            {daemonPid != null && (
              <span className="font-mono text-[11px] tabular-nums text-ink-3" data-daemon-pid>
                PID {daemonPid}
              </span>
            )}
          </div>
          <p className="mt-0.5 truncate text-[11.5px] text-ink-2" title={t('diagnostics.restartEngineDesc')}>
            {t('diagnostics.restartEngineDesc')}
          </p>
        </div>

        <Button
          size="xs"
          variant="default"
          loading={busy}
          data-restart-daemon-btn
          onClick={handleRestartClick}
        >
          <RotateCw className="size-3" />
          <span className="truncate">{t('diagnostics.restartEngineBtn')}</span>
        </Button>
      </section>

      <Dialog open={confirmOpen} onOpenChange={setConfirmOpen}>
        <DialogContent
          data-slot="restart-daemon-confirm-dialog"
          className="w-[min(420px,calc(100vw-32px))]"
        >
          <DialogHeader>
            <div className="min-w-0 flex-1">
              <DialogTitle>{t('diagnostics.restartConfirmTitle')}</DialogTitle>
              <DialogDescription>
                {t('diagnostics.restartConfirmDesc', { count: activeTurnCount })}
              </DialogDescription>
            </div>
          </DialogHeader>
          <DialogFooter>
            <Button
              ref={cancelBtnRef}
              size="sm"
              variant="default"
              data-restart-confirm-cancel
              onClick={() => setConfirmOpen(false)}
            >
              {t('common.cancel')}
            </Button>
            <Button
              size="sm"
              variant="ink"
              data-restart-confirm-proceed
              onClick={() => {
                setConfirmOpen(false)
                void restartDaemonSafely()
              }}
            >
              {t('diagnostics.restartEngineBtn')}
            </Button>
          </DialogFooter>
        </DialogContent>
      </Dialog>
    </>
  )
}
