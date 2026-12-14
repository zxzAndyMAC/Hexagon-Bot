// Non-preemptive floating CUA status capsule (View 4 / interaction.md §3.4).
// Covers both `builtin_browser` and `macos_app` targets across all CUA lifecycle states
// and renders the four-state CuaEmergencyStopAck receipt (draining / stopped / quarantined / rejected).
// Fail-closed: only confirmed `stopped` transitions to paused/aborted; draining/quarantined/rejected
// or transport errors NEVER falsely display paused/stopped.
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useAppStore } from '@/store'
import { bindingFor } from '@/keymap'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { ShortcutKbd } from '@/components/ui/kbd'
import { InlineError } from '@/components/ui/inline-error'
import { CuaStopAckStrip } from './CuaStopAckStrip'

export function CuaStatusCapsule() {
  const { t } = useTranslation()
  const cua = useAppStore((s) => s.cuaSnapshot)
  const cuaError = useAppStore((s) => s.cuaError)
  const cuaAnnouncement = useAppStore((s) => s.cuaAnnouncement)
  const lastCuaStopAck = useAppStore((s) => s.lastCuaStopAck)
  const lastCuaStopSource = useAppStore((s) => s.lastCuaStopSource)
  const emergencyStopCua = useAppStore((s) => s.emergencyStopCua)
  const controlCuaRun = useAppStore((s) => s.controlCuaRun)
  const clearCuaError = useAppStore((s) => s.clearCuaError)
  const clearLastCuaStopAck = useAppStore((s) => s.clearLastCuaStopAck)
  const setSidecarOpen = useAppStore((s) => s.setSidecarOpen)
  const [stopping, setStopping] = useState(false)

  const hasActiveRun = Boolean(cua && cua.state !== 'idle')
  if (!hasActiveRun && !lastCuaStopAck && !cuaError) return null

  const targetLabel = cua
    ? cua.target.kind === 'builtin_browser'
      ? `${t('cua.targetBrowser')} · ${cua.target.url}`
      : `${t('cua.targetMacApp')} · ${cua.target.app_name}`
    : t('cua.targetBrowser')

  const stateBadge = (() => {
    if (!cua) return null
    switch (cua.state) {
      case 'running_background':
        return (
          <Badge variant="info" data-cua-state="running_background">
            <Dot tone="info" pulse />
            {t('cua.stateRunning')}
          </Badge>
        )
      case 'paused_for_decision':
        return (
          <Badge variant="warn" data-cua-state="paused_for_decision">
            <Dot tone="warn" />
            {t('cua.statePaused')}
          </Badge>
        )
      case 'human_takeover':
        return (
          <Badge variant="flag" data-cua-state="human_takeover">
            <Dot tone="info" pulse />
            {t('cua.stateTakeover')}
          </Badge>
        )
      case 'aborted':
        return (
          <Badge variant="err" data-cua-state="aborted">
            {t('cua.stateAborted')}
          </Badge>
        )
      case 'completed':
        return (
          <Badge variant="ok" data-cua-state="completed">
            {t('cua.stateCompleted')}
          </Badge>
        )
      default:
        return null
    }
  })()

  const handleStop = async () => {
    if (stopping) return
    setStopping(true)
    try {
      await emergencyStopCua()
    } finally {
      setStopping(false)
    }
  }

  return (
    <aside
      data-slot="cua-capsule"
      data-cua-target={cua?.target.kind ?? 'none'}
      data-cua-state={cua?.state ?? 'idle'}
      aria-label={t('cua.stateRunning')}
      className={[
        'pointer-events-auto flex flex-col gap-2 rounded-[var(--r-panel)] bg-surface px-3 py-2.5 text-[12.5px] text-ink shadow-[var(--shadow-overlay)]',
        cua?.state === 'human_takeover' ? 'ring-2 ring-primary' : '',
      ].join(' ')}
    >
      <div role="status" aria-live="assertive" className="sr-only" data-cua-live>
        {cuaAnnouncement}
      </div>

      {hasActiveRun && cua && (
        <>
          <div className="flex flex-wrap items-center gap-2">
            <Icon name={cua.target.kind === 'builtin_browser' ? 'web' : 'computer'} size={14} className="text-ink-2" />
            {stateBadge}
            <span className="max-w-[240px] truncate text-[12px] text-ink-2" title={targetLabel}>
              {targetLabel}
            </span>

            <div className="ml-auto flex items-center gap-1.5">
              {cua.state === 'running_background' && (
                <>
                  <Button size="xs" variant="ghost" onClick={() => setSidecarOpen(true)}>
                    <Icon name="vision" size={12} />
                    {t('cua.viewScreen')}
                  </Button>
                  <Button
                    size="xs"
                    variant="danger"
                    loading={stopping}
                    data-cua-emergency-stop
                    onClick={() => void handleStop()}
                  >
                    <Icon name="pause" size={12} />
                    {t('cua.emergencyStop')}
                    <ShortcutKbd binding={bindingFor('pauseCua')} />
                  </Button>
                </>
              )}

              {cua.state === 'paused_for_decision' && (
                <>
                  <Button size="xs" variant="primary" onClick={() => void controlCuaRun('resume')}>
                    {t('cua.resume')}
                  </Button>
                  <Button size="xs" onClick={() => void controlCuaRun('take_over')}>
                    {t('cua.takeOver')}
                  </Button>
                  <Button size="xs" variant="ghost" className="text-red-ink" onClick={() => void controlCuaRun('terminate')}>
                    {t('cua.terminate')}
                  </Button>
                </>
              )}

              {cua.state === 'human_takeover' && (
                <>
                  <Button size="xs" variant="primary" onClick={() => void controlCuaRun('hand_back_to_agent')}>
                    {t('cua.handBack')}
                  </Button>
                  <Button size="xs" variant="ghost" className="text-red-ink" onClick={() => void controlCuaRun('terminate')}>
                    {t('cua.terminate')}
                  </Button>
                </>
              )}
            </div>
          </div>

          {cua.status_summary && (
            <div className="text-[12px] text-ink-2">{cua.status_summary}</div>
          )}
        </>
      )}

      {lastCuaStopAck && (
        <CuaStopAckStrip
          ack={lastCuaStopAck}
          source={lastCuaStopSource}
          onDismiss={clearLastCuaStopAck}
        />
      )}

      {cuaError && (
        <InlineError
          data-cua-error
          title={cuaError.message}
          code={cuaError.code}
          actions={
            <Button size="xs" variant="ghost" onClick={clearCuaError}>
              {t('common.close')}
            </Button>
          }
        />
      )}
    </aside>
  )
}
