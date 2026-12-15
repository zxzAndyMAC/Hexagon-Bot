// D18 Managed Terminal PTY Drawer + OSC 7501 status badges (collapsed by default).
// Opened on-demand via bottom utility bar toggle or Cmd+K ("Open Managed Terminal PTY").
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import { useAppStore } from '@/store'
import { formatBytes } from '@/lib/formatBytes'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Input } from '@/components/ui/input'

export function PtyDrawer() {
  const { t } = useTranslation()
  const open = useAppStore((s) => s.ptyDrawerOpen)
  const setOpen = useAppStore((s) => s.setPtyDrawerOpen)
  const ptySession = useAppStore((s) => s.ptySession)
  const ptyChunks = useAppStore((s) => s.ptyChunks)
  const ptyOscEvents = useAppStore((s) => s.ptyOscEvents)
  const ptyBackpressure = useAppStore((s) => s.ptyBackpressure)
  const ptyExited = useAppStore((s) => s.ptyExited)
  const startPtySession = useAppStore((s) => s.startPtySession)
  const writePtyInput = useAppStore((s) => s.writePtyInput)
  const resizePtySession = useAppStore((s) => s.resizePtySession)
  const terminatePtySession = useAppStore((s) => s.terminatePtySession)

  const [cmdInput, setCmdInput] = useState('')

  // Progressive disclosure iron law: 0 visual noise when collapsed (default on cold start).
  if (!open) return null

  const isRunning = ptySession?.state === 'running'
  const isTerminated = ptySession?.state === 'terminated'
  const latestOsc = !isTerminated ? (ptyOscEvents[ptyOscEvents.length - 1] ?? null) : null

  const handleRun = async () => {
    const line = cmdInput.trim()
    if (!line) return
    if (!ptySession || ptySession.state !== 'running') {
      await startPtySession({ cols: 100, rows: 24 })
    }
    await writePtyInput(`${line}\n`, 'standard')
    setCmdInput('')
  }

  return (
    <section
      data-slot="pty-drawer"
      aria-label={t('pty.title')}
      className="flex h-[240px] shrink-0 flex-col border-t border-line bg-surface text-ink"
    >
      {/* Compact Header */}
      <header className="flex h-10 shrink-0 items-center justify-between gap-2 border-b border-line-soft px-3">
        <div className="flex min-w-0 items-center gap-2">
          <Icon name="terminal" size={14} className="shrink-0 text-ink-2" />
          <span className="text-[12.5px] font-semibold text-ink">{t('pty.title')}</span>
          {ptySession && (
            <Badge
              variant={isRunning ? 'ok' : ptySession.state === 'terminated' ? 'neutral' : 'warn'}
              data-pty-state={ptySession.state}
            >
              <Dot tone={isRunning ? 'on' : 'off'} pulse={isRunning} />
              {isRunning
                ? t('pty.running')
                : ptySession.state === 'terminated'
                  ? t('pty.terminated')
                  : t('pty.exited')}
            </Badge>
          )}
          {ptySession && (
            <span className="font-mono text-[11px] text-ink-3 tabular-nums" data-pty-dimensions>
              {ptySession.dimensions.cols}×{ptySession.dimensions.rows}
            </span>
          )}

          {/* Human-readable command completion & exit code badge from OSC 7501.
              W2-QA-FIX-UI (B4b/B4c): strictly hidden when session is terminated (never coexist with "Terminated");
              bare OSC 7501 "done" without numeric exit_code renders a neutral completion badge without fabricating exit 0. */}
          {!isTerminated && latestOsc && latestOsc.phase === 'command_completed' && (
            latestOsc.exit_code != null ? (
              <Badge
                variant={latestOsc.exit_code === 0 ? 'ok' : 'err'}
                data-pty-exit-badge={latestOsc.exit_code}
              >
                {latestOsc.exit_code === 0
                  ? t('pty.oscExitOk', { code: latestOsc.exit_code })
                  : t('pty.oscExitErr', { code: latestOsc.exit_code })}
              </Badge>
            ) : (
              <Badge variant="neutral" data-pty-exit-badge="done">
                {t('pty.oscCompleted')}
              </Badge>
            )
          )}

          {!isTerminated && latestOsc && latestOsc.phase === 'status_update' && (
            <Badge variant="neutral" data-pty-status-badge>
              {t('pty.oscRunning', { status: latestOsc.status_text })}
            </Badge>
          )}

          {/* Visible localized warning badge when backpressure / output truncation is reported */}
          {ptyBackpressure && (ptyBackpressure.truncated || ptyBackpressure.dropped_bytes > 0) && (
            <Badge variant="neutral" data-pty-backpressure-badge>
              <Icon name="warn" size={11} className="text-orange-ink" />
              {t('pty.backpressureWarn', { bytes: formatBytes(ptyBackpressure.dropped_bytes) })}
            </Badge>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {!isRunning ? (
            <Button
              size="xs"
              variant="primary"
              data-pty-start-btn
              onClick={() => void startPtySession({ cols: 100, rows: 24 })}
            >
              {t('pty.startSession')}
            </Button>
          ) : (
            <>
              <Button
                size="xs"
                variant="ghost"
                data-pty-resize-compact
                onClick={() => void resizePtySession({ cols: 80, rows: 24 })}
              >
                {t('pty.resizeCompact')}
              </Button>
              <Button
                size="xs"
                variant="ghost"
                data-pty-resize-wide
                onClick={() => void resizePtySession({ cols: 120, rows: 36 })}
              >
                {t('pty.resizeWide')}
              </Button>
              <Button
                size="xs"
                variant="ghost"
                className="text-red-ink"
                data-pty-terminate-btn
                onClick={() => void terminatePtySession(false)}
              >
                {t('pty.terminate')}
              </Button>
            </>
          )}
          <IconButton label={t('common.close')} size="sm" data-pty-close-btn onClick={() => setOpen(false)}>
            <Icon name="close" size={14} />
          </IconButton>
        </div>
      </header>

      {/* Monospace Output Buffer */}
      <div
        data-slot="pty-output-buffer"
        className="min-h-0 flex-1 overflow-auto bg-page px-3 py-2 font-mono text-[12px] leading-[1.55] text-ink"
      >
        {ptyChunks.length === 0 ? (
          <div className="font-sans text-[12px] text-ink-3">{t('pty.emptyOutput')}</div>
        ) : (
          <pre className="m-0 whitespace-pre-wrap break-words">{ptyChunks.join('')}</pre>
        )}
        {!isTerminated && ptyExited && ptyExited.exit_code != null && (
          <div className="mt-1 text-[11px] text-ink-3" data-pty-exited-line>
            {ptyExited.exit_code === 0
              ? t('pty.oscExitOk', { code: ptyExited.exit_code })
              : t('pty.oscExitErr', { code: ptyExited.exit_code })}
          </div>
        )}
      </div>

      {/* Command Input Line */}
      <form
        className="flex shrink-0 items-center gap-1.5 border-t border-line-soft bg-surface px-3 py-2"
        onSubmit={(e) => {
          e.preventDefault()
          void handleRun()
        }}
      >
        <Input
          data-pty-input
          value={cmdInput}
          onChange={(e) => setCmdInput(e.target.value)}
          placeholder={t('pty.inputPlaceholder')}
          aria-label={t('pty.inputPlaceholder')}
          className="h-7 flex-1 font-mono text-[12px]"
        />
        <Button size="xs" variant="primary" type="submit" disabled={!cmdInput.trim()} data-pty-send-btn>
          {t('pty.sendCommand')}
        </Button>
      </form>
    </section>
  )
}
