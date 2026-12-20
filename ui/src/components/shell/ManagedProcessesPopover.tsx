// P0-3 Session-Scoped Managed Dev Servers & Loopback Ports Popover (<= 450L; INV-ADE-09, INV-ADE-10).
// - Strict active-session scoping: switching sessions clears rows and discards stale async responses.
// - Validated loopback preview URLs ONLY (`http(s)://localhost:<port>`, `127.0.0.1`, `[::1]`).
// - Incremental sanitized ring log (`read_managed_process_log`, monotonic cursor, <= 16 KiB chunks,
//   explicit dropped-bytes / cursor-expired banner).
// - Safe `stop_managed_process` bound to exact `proc_id` + `run_ref_id` (never bare PID).
import { useEffect, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Server } from 'lucide-react'
import type { ManagedProcessStatus, ManagedProcessSummary, SessionId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { buildLoopbackPreviewUrl, validateLoopbackPreviewUrl } from '@/stores/adeP0Slice'
import { formatBytes } from '@/lib/formatBytes'
import { Icon } from '@/components/Icon'
import { Badge } from '@/components/ui/badge'
import { Button } from '@/components/ui/button'
import { Dot } from '@/components/ui/dot'
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover'

function isProcessActive(status: ManagedProcessStatus): boolean {
  return status === 'starting' || status === 'running' || status === 'ready' || status === 'stopping'
}

function statusMeta(
  status: ManagedProcessStatus,
  t: (k: string) => string,
): { variant: 'ok' | 'info' | 'warn' | 'err' | 'neutral'; dot: 'on' | 'info' | 'warn' | 'err' | 'off'; label: string } {
  switch (status) {
    case 'ready':
      return { variant: 'ok', dot: 'on', label: t('procs.statusReady') }
    case 'running':
      return { variant: 'info', dot: 'info', label: t('procs.statusRunning') }
    case 'starting':
      return { variant: 'info', dot: 'info', label: t('procs.statusStarting') }
    case 'stopping':
      return { variant: 'warn', dot: 'warn', label: t('procs.statusStopping') }
    case 'failed':
      return { variant: 'err', dot: 'err', label: t('procs.statusFailed') }
    case 'exited':
      return { variant: 'neutral', dot: 'off', label: t('procs.statusExited') }
    case 'terminated':
      return { variant: 'neutral', dot: 'off', label: t('procs.statusTerminated') }
  }
}

function deriveValidatedLoopbackUrls(
  proc: ManagedProcessSummary,
  sessionPorts: { proc_id?: string | null; host: string; port: number; protocol: string }[],
): string[] {
  const seen = new Set<string>()
  const urls: string[] = []
  const pushValid = (candidate: string | null) => {
    if (!candidate) return
    const valid = validateLoopbackPreviewUrl(candidate)
    if (valid && !seen.has(valid)) {
      seen.add(valid)
      urls.push(valid)
    }
  }
  for (const p of sessionPorts) {
    if (p.proc_id === proc.proc_id) {
      pushValid(buildLoopbackPreviewUrl(p.host, p.port, p.protocol))
    }
  }
  for (const port of proc.listening_ports ?? []) {
    pushValid(buildLoopbackPreviewUrl('127.0.0.1', port, 'http'))
  }
  return urls
}

export function ManagedProcessesPopover({ sessionId }: { sessionId: SessionId | null }) {
  const { t } = useTranslation()
  const managedProcSessionId = useAppStore((s) => s.managedProcSessionId)
  const managedProcesses = useAppStore((s) => s.managedProcesses)
  const managedPorts = useAppStore((s) => s.managedPorts)
  const managedProcMaxPerSession = useAppStore((s) => s.managedProcMaxPerSession)
  const managedProcLoading = useAppStore((s) => s.managedProcLoading)
  const managedProcError = useAppStore((s) => s.managedProcError)
  const managedProcStoppingById = useAppStore((s) => s.managedProcStoppingById)
  const managedProcLogsById = useAppStore((s) => s.managedProcLogsById)
  const refreshManagedProcesses = useAppStore((s) => s.refreshManagedProcesses)
  const readManagedProcessLog = useAppStore((s) => s.readManagedProcessLog)
  const stopManagedProcess = useAppStore((s) => s.stopManagedProcess)
  const openUrlInBrowserSidecar = useAppStore((s) => s.openUrlInBrowserSidecar)

  const [open, setOpen] = useState(false)
  const [expandedLogs, setExpandedLogs] = useState<Record<string, boolean>>({})

  // Strict active-session scoping: clear expanded logs immediately on session switch.
  const [syncedSessionId, setSyncedSessionId] = useState<SessionId | null>(sessionId)
  if (sessionId !== syncedSessionId) {
    setSyncedSessionId(sessionId)
    setExpandedLogs({})
  }

  // One-shot silent background hydration on session mount/switch (processes only; 0 list_managed_ports calls while closed).
  useEffect(() => {
    if (!sessionId) return
    void refreshManagedProcesses(sessionId, { silent: true, includePorts: false })
  }, [sessionId, refreshManagedProcesses])

  useEffect(() => {
    if (!open || !sessionId) return
    void refreshManagedProcesses(sessionId, { silent: false, includePorts: true })
  }, [open, sessionId, refreshManagedProcesses])

  if (!sessionId) return null

  const scopedProcesses =
    managedProcSessionId === sessionId
      ? managedProcesses.filter((p) => p.session_id === sessionId)
      : []
  const scopedPorts =
    managedProcSessionId === sessionId
      ? managedPorts.filter((p) => p.session_id === sessionId)
      : []
  const runningCount = scopedProcesses.filter((p) => isProcessActive(p.status)).length

  const validatedPorts = scopedPorts
    .map((p) => ({
      ...p,
      previewUrl: buildLoopbackPreviewUrl(p.host, p.port, p.protocol),
    }))
    .filter((p): p is typeof p & { previewUrl: string } => p.previewUrl !== null)

  const handleOpenPreview = (rawUrl: string) => {
    const safeUrl = validateLoopbackPreviewUrl(rawUrl)
    if (!safeUrl) return
    setOpen(false)
    void openUrlInBrowserSidecar(safeUrl)
  }

  const handleToggleLogs = (procId: string) => {
    const nextOpen = !expandedLogs[procId]
    setExpandedLogs((prev) => ({ ...prev, [procId]: nextOpen }))
    if (nextOpen) {
      void readManagedProcessLog(sessionId, procId)
    }
  }

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger asChild>
        <button
          type="button"
          data-managed-procs-trigger
          aria-label={t('procs.triggerAria', { count: runningCount })}
          title={t('procs.title')}
          className={[
            'hx-focus relative inline-flex h-7 shrink-0 cursor-pointer items-center gap-1 rounded-[7px] px-1.5 text-[11.5px] transition-colors',
            open || runningCount > 0
              ? 'bg-inset text-ink ring-1 ring-line-soft hover:bg-hover'
              : 'text-ink-2 hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          <Server className="size-3.5 shrink-0" />
          {runningCount > 0 && (
            <span
              data-managed-procs-count
              className="inline-flex h-4 min-w-4 items-center justify-center rounded-full bg-green-tint px-1 font-mono text-[10px] font-semibold text-green-ink tabular-nums"
            >
              {runningCount}
            </span>
          )}
        </button>
      </PopoverTrigger>

      <PopoverContent
        align="end"
        data-slot="managed-processes-popover"
        data-managed-procs-session={sessionId}
        onEscapeKeyDown={(e) => e.stopPropagation()}
        className="w-[min(440px,calc(100vw-24px))] max-h-[75vh] overflow-y-auto p-3 text-ink"
      >
        <div className="mb-2.5 flex items-center justify-between gap-2 border-b border-line-soft pb-2">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-1.5 text-[12.5px] font-semibold text-ink">
              <Server className="size-3.5 text-ink-2" />
              <span>{t('procs.title')}</span>
              <Badge variant="neutral" className="font-mono text-[10.5px] tabular-nums">
                {runningCount}/{managedProcMaxPerSession}
              </Badge>
            </div>
            <p className="mt-0.5 text-[11px] text-ink-3">{t('procs.sessionScopedHint')}</p>
          </div>
          <Button
            size="xs"
            variant="ghost"
            loading={managedProcLoading}
            disabled={managedProcLoading}
            data-managed-procs-refresh-btn
            onClick={() => void refreshManagedProcesses(sessionId, { silent: false, includePorts: true })}
          >
            <Icon name="refresh" size={11} />
            {t('common.refresh')}
          </Button>
        </div>

        {managedProcError && (
          <div
            role="alert"
            data-managed-procs-error
            className="mb-2.5 flex items-center justify-between gap-2 rounded-[var(--r-sm)] bg-red-tint px-2.5 py-1.5 text-[11.5px] text-red-ink"
          >
            <span className="min-w-0 flex-1">{managedProcError}</span>
            <Button size="xs" variant="default" onClick={() => void refreshManagedProcesses(sessionId, { silent: false, includePorts: true })}>
              {t('common.retry')}
            </Button>
          </div>
        )}

        {/* Active Session Managed Dev Servers */}
        <div className="flex flex-col gap-2" data-slot="managed-procs-list">
          {scopedProcesses.length === 0 ? (
            <div
              data-managed-procs-empty
              className="rounded-[var(--r-sm)] bg-inset px-3 py-4 text-center text-[11.5px] text-ink-3"
            >
              {t('procs.empty')}
            </div>
          ) : (
            scopedProcesses.map((proc) => {
              const meta = statusMeta(proc.status, t)
              const active = isProcessActive(proc.status)
              const stopping = Boolean(managedProcStoppingById[proc.proc_id])
              const loopbackUrls = deriveValidatedLoopbackUrls(proc, scopedPorts)
              const primaryUrl = loopbackUrls[0] ?? null
              const logOpen = Boolean(expandedLogs[proc.proc_id])
              const logState = managedProcLogsById[proc.proc_id]

              return (
                <div
                  key={proc.proc_id}
                  data-managed-proc-row={proc.proc_id}
                  data-managed-proc-status={proc.status}
                  className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5 text-[11.5px] shadow-[inset_0_0_0_1px_var(--line-soft)]"
                >
                  <div className="flex items-start justify-between gap-2">
                    <div className="min-w-0 flex-1">
                      <div className="truncate font-mono text-[12px] font-medium text-ink" title={proc.command_preview}>
                        {proc.command_preview}
                      </div>
                      <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[10.5px] text-ink-3">
                        <code data-managed-proc-ref={proc.proc_id} className="font-mono">
                          {proc.run_ref_id}
                        </code>
                        {proc.cwd_rel && <span className="truncate font-mono">· {proc.cwd_rel}</span>}
                        {proc.exit_code != null && (
                          <span className="font-mono tabular-nums">
                            · {t('procs.exitCode', { code: proc.exit_code })}
                          </span>
                        )}
                      </div>
                    </div>
                    <Badge variant={meta.variant} data-managed-proc-status-badge={proc.proc_id}>
                      <Dot tone={meta.dot} pulse={proc.status === 'starting'} />
                      {meta.label}
                    </Badge>
                  </div>

                  {/* Validated Loopback URLs ONLY */}
                  {loopbackUrls.length > 0 && (
                    <div className="flex flex-wrap items-center gap-1.5" data-managed-proc-urls={proc.proc_id}>
                      {loopbackUrls.map((url) => (
                        <button
                          key={url}
                          type="button"
                          data-managed-proc-url={url}
                          onClick={() => handleOpenPreview(url)}
                          className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded-[var(--r-xs)] bg-surface px-2 py-0.5 font-mono text-[11px] text-accent-ink shadow-[inset_0_0_0_1px_var(--line)] hover:bg-hover"
                        >
                          <Icon name="web" size={11} />
                          <span>{url}</span>
                        </button>
                      ))}
                    </div>
                  )}

                  {/* Per-process Actions */}
                  <div className="flex flex-wrap items-center gap-1.5">
                    {primaryUrl && (
                      <Button
                        size="xs"
                        variant="default"
                        data-managed-proc-preview={proc.proc_id}
                        onClick={() => handleOpenPreview(primaryUrl)}
                      >
                        <Icon name="web" size={11} />
                        {t('procs.previewInBrowser')}
                      </Button>
                    )}
                    <Button
                      size="xs"
                      variant="ghost"
                      loading={Boolean(logState?.loading)}
                      data-managed-proc-logs-btn={proc.proc_id}
                      onClick={() => handleToggleLogs(proc.proc_id)}
                    >
                      <Icon name="logs" size={11} />
                      {logOpen ? t('procs.hideLogs') : t('procs.viewLogs')}
                    </Button>
                    {active && (
                      <Button
                        size="xs"
                        variant="ghost"
                        className="ml-auto text-red-ink"
                        loading={stopping}
                        disabled={stopping || !proc.run_ref_id}
                        data-managed-proc-stop={proc.proc_id}
                        onClick={() => void stopManagedProcess(sessionId, proc.proc_id)}
                      >
                        <Icon name="pause" size={11} />
                        {t('procs.stopAction')}
                      </Button>
                    )}
                  </div>

                  {/* Incremental Sanitized Ring Log (INV-ADE-10) */}
                  {logOpen && (
                    <div
                      data-managed-proc-log-panel={proc.proc_id}
                      className="flex flex-col gap-1.5 rounded-[var(--r-xs)] bg-surface p-2 shadow-[inset_0_0_0_1px_var(--line)]"
                    >
                      <div className="flex items-center justify-between gap-2 text-[10.5px] text-ink-3">
                        <span className="font-mono tabular-nums">
                          {t('procs.logCursorLabel', { cursor: logState?.cursor ?? 0 })}
                        </span>
                        <Button
                          size="xs"
                          variant="ghost"
                          disabled={Boolean(logState?.loading)}
                          data-managed-proc-log-poll={proc.proc_id}
                          onClick={() => void readManagedProcessLog(sessionId, proc.proc_id)}
                        >
                          <Icon name="refresh" size={10} />
                          {t('procs.loadMoreLogs')}
                        </Button>
                      </div>

                      {logState?.cursorExpired && (
                        <div
                          role="status"
                          data-managed-proc-log-expired={proc.proc_id}
                          className="rounded-[var(--r-xs)] bg-orange-tint px-2 py-1 text-[11px] text-orange-ink"
                        >
                          {t('procs.logCursorExpired', { dropped: formatBytes(logState.droppedBytes) })}
                        </div>
                      )}

                      {logState?.error ? (
                        <div role="alert" className="text-[11px] text-red-ink">
                          {logState.error}
                        </div>
                      ) : (
                        <pre
                          data-managed-proc-log-pre={proc.proc_id}
                          className="max-h-40 overflow-auto whitespace-pre-wrap break-words rounded-[var(--r-xs)] bg-canvas p-2 font-mono text-[11px] text-ink"
                        >
                          {logState?.text || t('procs.logEmpty')}
                        </pre>
                      )}
                    </div>
                  )}
                </div>
              )
            })
          )}
        </div>

        {/* Active Session Loopback Listening Ports (`list_managed_ports`) */}
        <div className="mt-3 border-t border-line-soft pt-2.5" data-slot="managed-ports-list">
          <div className="mb-1.5 flex items-center justify-between text-[11px] font-medium text-ink-2">
            <span>{t('procs.portsHeading')}</span>
            <span className="font-mono text-[10.5px] text-ink-3 tabular-nums">{validatedPorts.length}</span>
          </div>
          {validatedPorts.length === 0 ? (
            <div className="text-[11px] text-ink-3">{t('procs.portsEmpty')}</div>
          ) : (
            <div className="flex flex-wrap gap-1.5">
              {validatedPorts.map((port) => (
                <button
                  key={`${port.host}:${port.port}:${port.proc_id ?? ''}`}
                  type="button"
                  data-managed-port-pill={`${port.host}:${port.port}`}
                  onClick={() => handleOpenPreview(port.previewUrl)}
                  className="hx-focus inline-flex cursor-pointer items-center gap-1.5 rounded-full bg-inset px-2.5 py-0.5 font-mono text-[11px] text-ink ring-1 ring-line transition-colors hover:bg-hover"
                >
                  <Dot tone="on" />
                  <span>
                    {port.host}:{port.port}
                  </span>
                </button>
              ))}
            </div>
          )}
        </div>
      </PopoverContent>
    </Popover>
  )
}
