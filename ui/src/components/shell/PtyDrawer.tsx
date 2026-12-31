// D18 + P0-4 Lazy-Loaded Multi-Tab Interactive Terminal Drawer (0 .wasm, INV-ADE-13).
// Dynamically imports `@xterm/xterm` and `@xterm/addon-fit` ONLY when opened for the first time.
// Enforces stateful chunk-boundary-safe ANSI/OSC sanitization (blocks OSC 52, OSC 1337, unknown OSC),
// authoritative process exit codes over untrusted OSC 7501 hints, and explicit-click link providers.
import { useEffect, useMemo, useRef, useState } from 'react'
import { useTranslation } from 'react-i18next'
import { Plus, X } from 'lucide-react'
import { useAppStore } from '@/store'
import { resolveBackendDisplayName } from '@/stores/enginesD61Slice'
import { formatBytes } from '@/lib/formatBytes'
import { formatProtocolErrorMessage } from '@/lib/formatProtocolError'
import {
  findPtyLinksInLine,
  sanitizePtyChunks,
  StreamingPtySanitizer,
  stripAnsiSequences,
  type PtyLocalhostLink,
  type PtyWorkspaceLink,
} from '@/transport/client'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Badge } from '@/components/ui/badge'
import { Dot } from '@/components/ui/dot'
import { Input } from '@/components/ui/input'
import {
  getPtySizePolicy,
  prunePtySizePolicies,
  resetAllPtySizePolicies,
  setPtyAutoMode,
  setPtyManualDimensions,
  setPtySizePolicy,
  usePtySizePolicy,
} from './ptySizePolicy'

const FALLBACK_TERMINAL_MONO_FONT =
  '"JetBrains Mono", ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace'

function readCssTokenRaw(el: HTMLElement | null, tokenName: string): string {
  if (typeof window === 'undefined') return ''
  if (el) {
    const localVal = window.getComputedStyle(el).getPropertyValue(tokenName).trim()
    if (localVal) return localVal
  }
  if (typeof document !== 'undefined' && document.documentElement) {
    return window.getComputedStyle(document.documentElement).getPropertyValue(tokenName).trim()
  }
  return ''
}

function resolveCssColorToConcrete(el: HTMLElement | null, tokenName: string): string | undefined {
  const raw = readCssTokenRaw(el, tokenName)
  if (!raw || raw.includes('var(')) return undefined
  if (/^(#[0-9a-f]{3,8}|rgba?\()/i.test(raw)) return raw
  if (typeof window === 'undefined' || typeof document === 'undefined') return raw
  const parent = el ?? document.body
  if (parent) {
    const probe = document.createElement('span')
    probe.style.position = 'fixed'
    probe.style.visibility = 'hidden'
    probe.style.pointerEvents = 'none'
    probe.style.color = raw
    parent.appendChild(probe)
    const computed = window.getComputedStyle(probe).color.trim()
    probe.remove()
    if (computed && !computed.includes('var(')) {
      if (/^(#[0-9a-f]{3,8}|rgba?\()/i.test(computed)) return computed
      try {
        const canvas = document.createElement('canvas')
        canvas.width = 1
        canvas.height = 1
        const ctx = canvas.getContext('2d')
        if (ctx) {
          ctx.fillStyle = computed
          ctx.fillRect(0, 0, 1, 1)
          const px = ctx.getImageData(0, 0, 1, 1).data
          if (px && px.length >= 3) return `rgb(${px[0]}, ${px[1]}, ${px[2]})`
        }
      } catch {
        // Fallback below if canvas readback is unavailable.
      }
      return computed
    }
  }
  return raw
}

function resolveTerminalFontFamily(el: HTMLElement | null): string {
  const raw = readCssTokenRaw(el, '--mono')
  if (raw && !raw.includes('var(')) return raw
  return FALLBACK_TERMINAL_MONO_FONT
}

function resolveTerminalTheme(el: HTMLElement | null): {
  background?: string
  foreground?: string
  cursor?: string
} {
  const background = resolveCssColorToConcrete(el, '--page')
  const foreground = resolveCssColorToConcrete(el, '--ink')
  const cursor = resolveCssColorToConcrete(el, '--ink-2')
  return {
    ...(background ? { background } : {}),
    ...(foreground ? { foreground } : {}),
    ...(cursor ? { cursor } : {}),
  }
}

function isXtermCanvasSupported(): boolean {
  if (typeof window === 'undefined' || typeof document === 'undefined') return false
  if (typeof navigator !== 'undefined' && /HappyDOM|jsdom/i.test(navigator.userAgent)) return false
  try {
    const canvas = document.createElement('canvas')
    return Boolean(canvas && typeof canvas.getContext === 'function' && canvas.getContext('2d'))
  } catch {
    return false
  }
}

function activateWorkspacePathLink(relPath: string, line: number): void {
  const st = useAppStore.getState()
  const sid = st.activeSessionId
  if (!sid) return
  const ws = st.snapshots[sid]?.summary.workspace ?? st.sessions.find((s) => s.session_id === sid)?.workspace
  if (ws && ws.kind !== 'unbound') {
    void st.openWorkspaceFile(sid, ws.scope_id, relPath, line)
  }
}

function activateLocalhostLink(url: string): void {
  void useAppStore.getState().openUrlInBrowserSidecar(url)
}

export function PtyDrawer() {
  const { t } = useTranslation()
  const client = useAppStore((s) => s.client)
  const open = useAppStore((s) => s.ptyDrawerOpen)
  const setOpen = useAppStore((s) => s.setPtyDrawerOpen)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const backends = useAppStore((s) => s.backends)
  const activeCliLease = useAppStore((s) =>
    s.activeSessionId ? (s.cliLeaseBySession[s.activeSessionId] ?? null) : null,
  )
  const activeCliLeasePhase = useAppStore((s) =>
    s.activeSessionId
      ? (s.cliLeasePhaseBySession[s.activeSessionId] ??
        s.cliLeaseBySession[s.activeSessionId]?.state ??
        'structured_active')
      : 'structured_active',
  )
  const activeCliLeaseBusy = useAppStore((s) =>
    s.activeSessionId ? Boolean(s.cliLeaseBusyBySession[s.activeSessionId]) : false,
  )
  const activeCliLeaseError = useAppStore((s) =>
    s.activeSessionId ? (s.cliLeaseErrorBySession[s.activeSessionId] ?? null) : null,
  )
  const reconcileSessionCliPtyExit = useAppStore((s) => s.reconcileSessionCliPtyExit)
  const ptyTabs = useAppStore((s) => s.ptyTabs)
  const activePtyTabId = useAppStore((s) => s.activePtyTabId)
  const ptySession = useAppStore((s) => s.ptySession)
  const ptyChunks = useAppStore((s) => s.ptyChunks)
  const ptyTotalChunksReceived = useAppStore((s) => s.ptyTotalChunksReceived)
  const ptyOscEvents = useAppStore((s) => s.ptyOscEvents)
  const ptyBackpressure = useAppStore((s) => s.ptyBackpressure)
  const ptyExited = useAppStore((s) => s.ptyExited)

  const startPtySession = useAppStore((s) => s.startPtySession)
  const switchPtyTab = useAppStore((s) => s.switchPtyTab)
  const closePtyTab = useAppStore((s) => s.closePtyTab)
  const writePtyInput = useAppStore((s) => s.writePtyInput)
  const resizePtySession = useAppStore((s) => s.resizePtySession)
  const terminatePtySession = useAppStore((s) => s.terminatePtySession)

  const [cmdInput, setCmdInput] = useState('')
  const [xtermMounted, setXtermMounted] = useState(false)
  const prevClientRef = useRef(client)
  const xtermHostRef = useRef<HTMLDivElement | null>(null)
  const xtermTermRef = useRef<{
    write: (s: string) => void
    reset: () => void
    dispose: () => void
    refresh: (start: number, end: number) => void
    resize: (cols: number, rows: number) => void
    cols: number
    rows: number
  } | null>(null)
  const xtermFitRef = useRef<(() => void) | null>(null)
  const writtenTotalChunksRef = useRef(0)
  const writtenTabIdRef = useRef<string | null>(null)
  const sanitizerRef = useRef(new StreamingPtySanitizer())
  const sizePolicy = usePtySizePolicy(ptySession?.pty_session_id)

  useEffect(() => {
    if (prevClientRef.current !== client) {
      prevClientRef.current = client
      resetAllPtySizePolicies()
    }
  }, [client])

  useEffect(() => {
    const liveIds: string[] = ptyTabs.map((tab) => tab.id)
    if (ptySession?.pty_session_id) liveIds.push(ptySession.pty_session_id)
    prunePtySizePolicies(liveIds)
  }, [ptyTabs, ptySession?.pty_session_id])

  const sanitizedOutput = useMemo(() => sanitizePtyChunks(ptyChunks), [ptyChunks])
  const plainOutputText = useMemo(() => stripAnsiSequences(sanitizedOutput.text), [sanitizedOutput.text])
  const detectedLinks = useMemo(() => {
    const paths: PtyWorkspaceLink[] = []
    const urls: PtyLocalhostLink[] = []
    for (const line of plainOutputText.split('\n')) {
      const found = findPtyLinksInLine(line)
      paths.push(...found.paths)
      urls.push(...found.urls)
    }
    return { paths, urls }
  }, [plainOutputText])

  // Lazy-load `@xterm/xterm` and `@xterm/addon-fit` strictly when drawer opens in a real browser environment.
  useEffect(() => {
    if (!open || !isXtermCanvasSupported()) return
    const host = xtermHostRef.current
    if (!host) return

    let disposed = false
    let mountRafId: number | null = null
    let term: {
      open: (el: HTMLElement) => void
      write: (s: string) => void
      reset: () => void
      dispose: () => void
      refresh: (start: number, end: number) => void
      resize: (cols: number, rows: number) => void
      loadAddon: (addon: unknown) => void
      onData: (cb: (data: string) => void) => { dispose: () => void }
      registerLinkProvider: (provider: {
        provideLinks: (
          bufferLineNumber: number,
          callback: (links: Array<{ range: { start: { x: number; y: number }; end: { x: number; y: number } }; text: string; activate: () => void }> | undefined) => void,
        ) => void
      }) => { dispose: () => void }
      buffer: { active: { getLine: (n: number) => { translateToString: (trimRight?: boolean) => string } | undefined } }
      cols: number
      rows: number
    } | null = null
    let resizeObs: ResizeObserver | null = null
    let themeObs: MutationObserver | null = null
    let dataDisp: { dispose: () => void } | null = null
    let linkDisp: { dispose: () => void } | null = null
    let removeFocusListeners: (() => void) | null = null

    void (async () => {
      try {
        const [{ Terminal }, { FitAddon }] = await Promise.all([
          import('@xterm/xterm'),
          import('@xterm/addon-fit'),
          import('@xterm/xterm/css/xterm.css'),
        ])
        if (disposed || !xtermHostRef.current) return

        const hostEl = xtermHostRef.current
        const instance = new Terminal({
          convertEol: true,
          cursorBlink: false,
          fontFamily: resolveTerminalFontFamily(hostEl),
          fontSize: 12,
          lineHeight: 1.45,
          scrollback: 5000,
          theme: resolveTerminalTheme(hostEl),
        })
        const fitAddon = new FitAddon()
        instance.loadAddon(fitAddon)
        instance.open(hostEl)
        const initialPolicy = getPtySizePolicy(useAppStore.getState().ptySession?.pty_session_id)
        if (initialPolicy.mode === 'manual') {
          instance.resize(initialPolicy.dimensions.cols, initialPolicy.dimensions.rows)
        } else {
          fitAddon.fit()
        }

        const syncCursorBlink = () => {
          if (disposed) return
          const focused =
            typeof document !== 'undefined' &&
            !document.hidden &&
            Boolean(hostEl && document.activeElement && hostEl.contains(document.activeElement))
          instance.options.cursorBlink = focused
        }
        const onHostFocusIn = () => syncCursorBlink()
        const onHostFocusOut = () => {
          if (disposed) return
          instance.options.cursorBlink = false
        }
        const onWindowBlur = () => {
          if (disposed) return
          instance.options.cursorBlink = false
        }
        const onVisibilityChange = () => syncCursorBlink()
        hostEl.addEventListener('focusin', onHostFocusIn)
        hostEl.addEventListener('focusout', onHostFocusOut)
        if (typeof window !== 'undefined') window.addEventListener('blur', onWindowBlur)
        if (typeof document !== 'undefined') document.addEventListener('visibilitychange', onVisibilityChange)
        syncCursorBlink()
        removeFocusListeners = () => {
          hostEl.removeEventListener('focusin', onHostFocusIn)
          hostEl.removeEventListener('focusout', onHostFocusOut)
          if (typeof window !== 'undefined') window.removeEventListener('blur', onWindowBlur)
          if (typeof document !== 'undefined') document.removeEventListener('visibilitychange', onVisibilityChange)
        }

        if (typeof MutationObserver !== 'undefined' && typeof document !== 'undefined') {
          themeObs = new MutationObserver(() => {
            if (disposed || !xtermHostRef.current) return
            instance.options.theme = resolveTerminalTheme(xtermHostRef.current)
            instance.options.fontFamily = resolveTerminalFontFamily(xtermHostRef.current)
          })
          themeObs.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'class'] })
        }

        let lastCols = instance.cols
        let lastRows = instance.rows
        const fitAndSyncPty = (forceResizeSync = false) => {
          if (disposed || !xtermHostRef.current) return
          try {
            const runningPty = useAppStore.getState().ptySession
            const policy = getPtySizePolicy(runningPty?.pty_session_id)
            if (policy.mode === 'manual') {
              const { cols, rows } = policy.dimensions
              if (instance.cols !== cols || instance.rows !== rows) {
                instance.resize(cols, rows)
              }
              instance.refresh(0, Math.max(0, instance.rows - 1))
              lastCols = cols
              lastRows = rows
              if (
                runningPty?.state === 'running' &&
                (runningPty.dimensions.cols !== cols || runningPty.dimensions.rows !== rows)
              ) {
                void useAppStore
                  .getState()
                  .resizePtySession({ cols, rows }, runningPty.pty_session_id)
              }
              return
            }
            fitAddon.fit()
            instance.refresh(0, Math.max(0, instance.rows - 1))
            if (
              instance.cols > 0 &&
              instance.rows > 0 &&
              (forceResizeSync || instance.cols !== lastCols || instance.rows !== lastRows)
            ) {
              lastCols = instance.cols
              lastRows = instance.rows
              if (
                runningPty?.state === 'running' &&
                (runningPty.dimensions.cols !== instance.cols || runningPty.dimensions.rows !== instance.rows)
              ) {
                void useAppStore.getState().resizePtySession({ cols: instance.cols, rows: instance.rows })
              }
            }
          } catch {
            // Ignore resize race during unmount
          }
        }

        term = instance as unknown as typeof term
        xtermTermRef.current = instance
        xtermFitRef.current = () => fitAndSyncPty(true)
        writtenTabIdRef.current = null
        writtenTotalChunksRef.current = 0
        sanitizerRef.current.reset()
        setXtermMounted(true)

        if (typeof requestAnimationFrame === 'function') {
          mountRafId = requestAnimationFrame(() => {
            mountRafId = null
            fitAndSyncPty(true)
          })
        } else {
          fitAndSyncPty(true)
        }

        dataDisp = instance.onData((data: string) => {
          void useAppStore.getState().writePtyInput(data, 'standard')
        })

        linkDisp = instance.registerLinkProvider({
          provideLinks: (bufferLineNumber, callback) => {
            const line = instance.buffer.active.getLine(bufferLineNumber - 1)
            if (!line) { callback(undefined); return }
            const text = line.translateToString(true)
            const { paths, urls } = findPtyLinksInLine(text)
            const links = [
              ...paths.map((p) => ({
                range: { start: { x: p.startIndex + 1, y: bufferLineNumber }, end: { x: p.endIndex, y: bufferLineNumber } },
                text: p.raw,
                activate: () => activateWorkspacePathLink(p.path, p.line),
              })),
              ...urls.map((u) => ({
                range: { start: { x: u.startIndex + 1, y: bufferLineNumber }, end: { x: u.endIndex, y: bufferLineNumber } },
                text: u.url,
                activate: () => activateLocalhostLink(u.url),
              })),
            ]
            callback(links.length > 0 ? links : undefined)
          },
        })

        if (typeof ResizeObserver !== 'undefined') {
          resizeObs = new ResizeObserver(() => {
            fitAndSyncPty(false)
          })
          resizeObs.observe(hostEl)
        }
      } catch {
        if (!disposed) setXtermMounted(false)
      }
    })()

    return () => {
      disposed = true
      if (mountRafId !== null && typeof cancelAnimationFrame === 'function') {
        cancelAnimationFrame(mountRafId)
      }
      removeFocusListeners?.()
      removeFocusListeners = null
      resizeObs?.disconnect()
      themeObs?.disconnect()
      dataDisp?.dispose()
      linkDisp?.dispose()
      term?.dispose()
      xtermTermRef.current = null
      xtermFitRef.current = null
      setXtermMounted(false)
    }
  }, [open])

  const xtermReady = open && xtermMounted

  useEffect(() => {
    if (!xtermReady) return
    const sync = xtermFitRef.current
    if (!sync) return
    if (typeof requestAnimationFrame === 'function') {
      const id = requestAnimationFrame(() => sync())
      return () => cancelAnimationFrame(id)
    }
    sync()
    return undefined
  }, [xtermReady, activePtyTabId, ptySession?.pty_session_id])

  useEffect(() => {
    const term = xtermTermRef.current
    if (!xtermReady || !term) return
    const tabKey = activePtyTabId ?? ptySession?.pty_session_id ?? '__default__'
    const replayAll = () => {
      term.reset()
      sanitizerRef.current.reset()
      for (const chunk of ptyChunks) {
        const safe = sanitizerRef.current.feed(chunk)
        if (safe) term.write(safe)
      }
    }
    if (writtenTabIdRef.current !== tabKey || ptyTotalChunksReceived < writtenTotalChunksRef.current) {
      writtenTabIdRef.current = tabKey
      replayAll()
      writtenTotalChunksRef.current = ptyTotalChunksReceived
      return
    }
    const delta = ptyTotalChunksReceived - writtenTotalChunksRef.current
    if (delta <= 0) return
    if (delta > ptyChunks.length) {
      replayAll()
    } else {
      const startIdx = ptyChunks.length - delta
      for (let i = startIdx; i < ptyChunks.length; i += 1) {
        const safe = sanitizerRef.current.feed(ptyChunks[i])
        if (safe) term.write(safe)
      }
    }
    writtenTotalChunksRef.current = ptyTotalChunksReceived
  }, [xtermReady, activePtyTabId, ptySession?.pty_session_id, ptyChunks, ptyTotalChunksReceived])

  if (!open) return null

  const isRunning = ptySession?.state === 'running'
  const isTerminated = ptySession?.state === 'terminated'
  const hasAuthoritativeExitCode = !isTerminated && ptyExited != null && ptyExited.exit_code != null
  const latestOsc = !isTerminated && !hasAuthoritativeExitCode ? (ptyOscEvents[ptyOscEvents.length - 1] ?? null) : null
  const leasePtyExitCode =
    activeCliLease?.pty_session_id
      ? (ptyTabs.find((tab) => tab.id === activeCliLease.pty_session_id)?.exited?.exit_code ?? null)
      : null
  const hasActiveCliLease = Boolean(
    activeSessionId &&
      activeCliLease &&
      (activeCliLeasePhase === 'cli_pty_owner' ||
        activeCliLeasePhase === 'quiescing_for_cli' ||
        activeCliLeasePhase === 'reconciling_on_exit' ||
        activeCliLeasePhase === 'error'),
  )

  const handleManualResize = async (dimensions: { cols: number; rows: number }) => {
    const targetPty = useAppStore.getState().ptySession
    if (!targetPty || targetPty.state !== 'running') return
    const targetId = targetPty.pty_session_id
    const prevPolicy = setPtyManualDimensions(targetId, dimensions)
    const term = xtermTermRef.current
    const prevTermDims = term ? { cols: term.cols, rows: term.rows } : null
    if (term) {
      try {
        term.resize(dimensions.cols, dimensions.rows)
        term.refresh(0, Math.max(0, dimensions.rows - 1))
      } catch {
        // Ignore xterm resize race
      }
    }
    const ok = await resizePtySession(dimensions, targetId)
    if (!ok) {
      setPtySizePolicy(targetId, prevPolicy)
      const curTerm = xtermTermRef.current
      if (useAppStore.getState().ptySession?.pty_session_id === targetId) {
        if (curTerm && prevTermDims) {
          try {
            curTerm.resize(prevTermDims.cols, prevTermDims.rows)
            curTerm.refresh(0, Math.max(0, prevTermDims.rows - 1))
          } catch {
            // Ignore xterm rollback race
          }
        }
        if (prevPolicy.mode === 'auto') {
          xtermFitRef.current?.()
        }
      }
    }
  }

  const handleAutoResize = () => {
    const targetPty = useAppStore.getState().ptySession
    if (!targetPty) return
    setPtyAutoMode(targetPty.pty_session_id)
    xtermFitRef.current?.()
  }

  const isManualMode = sizePolicy.mode === 'manual'
  const isCompactActive =
    isManualMode && sizePolicy.dimensions.cols === 80 && sizePolicy.dimensions.rows === 24
  const isWideActive =
    isManualMode && sizePolicy.dimensions.cols === 120 && sizePolicy.dimensions.rows === 36

  const handleRun = async () => {
    const line = cmdInput.trim()
    if (!line) return
    let targetPtyId = ptySession?.state === 'running' ? ptySession.pty_session_id : undefined
    if (!targetPtyId) {
      const started = await startPtySession({ cols: 100, rows: 24 }, 'interactive')
      if (!started || started.state !== 'running') return
      targetPtyId = started.pty_session_id
    }
    const ok = await writePtyInput(`${line}\r`, 'standard', targetPtyId)
    if (ok === true) {
      setCmdInput('')
    }
  }

  return (
    <section
      data-slot="pty-drawer"
      aria-label={t('pty.title')}
      className="flex h-[260px] shrink-0 flex-col border-t border-line bg-surface text-ink"
    >
      <header className="flex h-10 shrink-0 items-center justify-between gap-2 border-b border-line-soft px-3">
        <div className="flex min-w-0 flex-1 items-center gap-2 overflow-x-auto">
          <Icon name="terminal" size={14} className="shrink-0 text-ink-2" />
          <span className="shrink-0 text-[12.5px] font-semibold text-ink">{t('pty.title')}</span>

          {ptyTabs.length > 0 && (
            <div className="flex items-center gap-1" role="tablist" aria-label={t('pty.tabsLabel')}>
              {ptyTabs.map((tab) => {
                const active = tab.id === activePtyTabId
                const tabRunning = tab.session.state === 'running'
                const tabDisplayTitle = resolveBackendDisplayName(
                  tab.title,
                  backends,
                  t('p2b.unknownEngine'),
                )
                return (
                  <div
                    key={tab.id}
                    data-pty-tab={tab.id}
                    data-pty-tab-active={active ? 'true' : 'false'}
                    className={[
                      'inline-flex h-6 max-w-[140px] shrink-0 items-center gap-1 rounded-[5px] px-1.5 text-[11px]',
                      active ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover',
                    ].join(' ')}
                  >
                    <button
                      type="button"
                      role="tab"
                      aria-selected={active}
                      onClick={() => switchPtyTab(tab.id)}
                      className="flex min-w-0 cursor-pointer items-center gap-1 truncate"
                    >
                      <Dot tone={tabRunning ? 'on' : 'off'} pulse={tabRunning} />
                      <span className="truncate">{tabDisplayTitle}</span>
                    </button>
                    <button
                      type="button"
                      aria-label={t('pty.closeTab')}
                      data-pty-close-tab={tab.id}
                      onClick={() => void closePtyTab(tab.id, false)}
                      className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
                    >
                      <X className="size-2.5" />
                    </button>
                  </div>
                )
              })}
              <IconButton label={t('pty.newTab')} size="sm" data-pty-new-tab-btn onClick={() => void startPtySession({ cols: 100, rows: 24 }, 'interactive')}>
                <Plus className="size-3.5" />
              </IconButton>
            </div>
          )}

          {ptySession && (
            <Badge variant="neutral" data-pty-state={ptySession.state}>
              <Dot tone={isRunning ? 'on' : 'off'} pulse={isRunning} />
              {isRunning ? t('pty.running') : ptySession.state === 'terminated' ? t('pty.terminated') : t('pty.exited')}
            </Badge>
          )}
          {ptySession && (
            <span className="shrink-0 font-mono text-[11px] text-ink-3 tabular-nums" data-pty-dimensions>
              {ptySession.dimensions.cols}×{ptySession.dimensions.rows}
            </span>
          )}

          {hasAuthoritativeExitCode && (
            <Badge
              variant={ptyExited.exit_code === 0 ? 'neutral' : 'err'}
              data-pty-exit-badge={ptyExited.exit_code}
              data-pty-process-exit-badge={ptyExited.exit_code}
            >
              {ptyExited.exit_code === 0 && <Dot tone="on" />}
              {ptyExited.exit_code === 0
                ? t('pty.oscExitOk', { code: ptyExited.exit_code })
                : t('pty.oscExitErr', { code: ptyExited.exit_code })}
            </Badge>
          )}

          {!isTerminated && !hasAuthoritativeExitCode && latestOsc && latestOsc.phase === 'command_completed' && (
            latestOsc.exit_code != null ? (
              <Badge variant={latestOsc.exit_code === 0 ? 'neutral' : 'err'} data-pty-exit-badge={latestOsc.exit_code}>
                {latestOsc.exit_code === 0 && <Dot tone="on" />}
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

          {!isTerminated && !hasAuthoritativeExitCode && latestOsc && latestOsc.phase === 'status_update' && (
            <Badge variant="neutral" data-pty-status-badge>
              {t('pty.oscRunning', { status: latestOsc.status_text })}
            </Badge>
          )}

          {ptyBackpressure && (ptyBackpressure.truncated || ptyBackpressure.dropped_bytes > 0) && (
            <Badge variant="neutral" data-pty-backpressure-badge>
              <Icon name="warn" size={11} className="text-orange-ink" />
              {t('pty.backpressureWarn', { bytes: formatBytes(ptyBackpressure.dropped_bytes) })}
            </Badge>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1">
          {!isRunning ? (
            <Button size="xs" variant="primary" data-pty-start-btn onClick={() => void startPtySession({ cols: 100, rows: 24 }, 'interactive')}>
              {t('pty.startSession')}
            </Button>
          ) : (
            <>
              <Button
                size="xs"
                variant="ghost"
                aria-pressed={!isManualMode}
                className={!isManualMode ? 'bg-hover-2 text-ink' : undefined}
                data-pty-resize-auto
                onClick={handleAutoResize}
              >
                {t('pty.resizeAuto')}
              </Button>
              <Button
                size="xs"
                variant="ghost"
                aria-pressed={isCompactActive}
                className={isCompactActive ? 'bg-hover-2 text-ink' : undefined}
                data-pty-resize-compact
                onClick={() => void handleManualResize({ cols: 80, rows: 24 })}
              >
                {t('pty.resizeCompact')}
              </Button>
              <Button
                size="xs"
                variant="ghost"
                aria-pressed={isWideActive}
                className={isWideActive ? 'bg-hover-2 text-ink' : undefined}
                data-pty-resize-wide
                onClick={() => void handleManualResize({ cols: 120, rows: 36 })}
              >
                {t('pty.resizeWide')}
              </Button>
              <Button size="xs" variant="ghost" className="text-red-ink" data-pty-terminate-btn onClick={() => void terminatePtySession(false)}>
                {t('pty.terminate')}
              </Button>
            </>
          )}
          <IconButton label={t('common.close')} size="sm" data-pty-close-btn onClick={() => setOpen(false)}>
            <Icon name="close" size={14} />
          </IconButton>
        </div>
      </header>

      <div className="relative flex min-h-0 flex-1 flex-col overflow-hidden bg-page">
        {hasActiveCliLease && activeSessionId && activeCliLease && (
          <div
            role="status"
            data-slot="pty-d61-lease-bar"
            data-d61-lease-state={activeCliLeasePhase}
            className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-line-soft bg-inset px-3 py-1.5 text-[11.5px] text-ink-2"
          >
            <div className="flex min-w-0 flex-wrap items-center gap-2">
              <Badge variant="neutral">
                <Dot tone="on" pulse={activeCliLeasePhase === 'cli_pty_owner'} />
                {t('cliInterop.ptyOwnerBadge')}
              </Badge>
              <span
                className="font-mono text-ink"
                data-pty-d61-backend-id={activeCliLease.backend_id}
              >
                {resolveBackendDisplayName(
                  activeCliLease.backend_id,
                  backends,
                  t('p2b.unknownEngine'),
                )}
              </span>
              <Badge variant="line">
                {activeCliLease.handoff_mode === 'shared_service_attach'
                  ? t('cliInterop.modeShared')
                  : t('cliInterop.modeExclusive')}
              </Badge>
              {activeCliLeaseError && (
                <span data-pty-d61-lease-error className="truncate text-red-ink">
                  {formatProtocolErrorMessage(activeCliLeaseError)}
                </span>
              )}
            </div>
            <Button
              size="xs"
              variant="primary"
              loading={activeCliLeaseBusy || activeCliLeasePhase === 'reconciling_on_exit'}
              disabled={
                activeCliLeaseBusy ||
                activeCliLeasePhase === 'quiescing_for_cli' ||
                activeCliLeasePhase === 'reconciling_on_exit'
              }
              data-pty-return-to-chat-btn
              onClick={() =>
                void reconcileSessionCliPtyExit(
                  activeSessionId,
                  activeCliLease.lease_id,
                  leasePtyExitCode,
                )
              }
            >
              {activeCliLeasePhase === 'reconciling_on_exit'
                ? t('cliInterop.reconcilingExit')
                : activeCliLeasePhase === 'error'
                  ? t('common.retry')
                  : t('cliInterop.returnToChat')}
            </Button>
          </div>
        )}
        <div
          ref={xtermHostRef}
          data-slot="pty-xterm-host"
          data-pty-size-mode={sizePolicy.mode}
          className={
            xtermReady
              ? isManualMode
                ? 'min-h-0 flex-1 overflow-auto px-2 py-1'
                : 'min-h-0 flex-1 overflow-hidden px-2 py-1'
              : 'invisible absolute inset-0 overflow-hidden px-2 py-1'
          }
        />

        {!xtermReady && (
          <div
            data-slot="pty-output-buffer"
            className="min-h-0 flex-1 overflow-auto bg-page px-3 py-2 font-mono text-[12px] leading-[1.55] text-ink"
          >
            {ptyChunks.length === 0 ? (
              <div className="font-sans text-[12px] text-ink-3">{t('pty.emptyOutput')}</div>
            ) : (
              <pre className="m-0 whitespace-pre-wrap break-words">{plainOutputText}</pre>
            )}

            {(detectedLinks.paths.length > 0 || detectedLinks.urls.length > 0) && (
              <div data-slot="pty-detected-links" className="mt-2 flex flex-wrap items-center gap-1.5">
                {detectedLinks.paths.map((lnk, idx) => (
                  <button
                    key={`${lnk.path}:${lnk.line}:${idx}`}
                    type="button"
                    data-pty-link-path={`${lnk.path}:${lnk.line}`}
                    onClick={() => activateWorkspacePathLink(lnk.path, lnk.line)}
                    className="cursor-pointer rounded bg-inset px-1.5 py-0.5 font-mono text-[11px] text-accent-ink underline hover:bg-hover"
                  >
                    {lnk.path}:{lnk.line}
                  </button>
                ))}
                {detectedLinks.urls.map((lnk, idx) => (
                  <button
                    key={`${lnk.url}:${idx}`}
                    type="button"
                    data-pty-link-url={lnk.url}
                    onClick={() => activateLocalhostLink(lnk.url)}
                    className="cursor-pointer rounded bg-inset px-1.5 py-0.5 font-mono text-[11px] text-accent-ink underline hover:bg-hover"
                  >
                    {lnk.url}
                  </button>
                ))}
              </div>
            )}

            {hasAuthoritativeExitCode && (
              <div className="mt-1 text-[11px] text-ink-3" data-pty-exited-line>
                {ptyExited.exit_code === 0
                  ? t('pty.oscExitOk', { code: ptyExited.exit_code })
                  : t('pty.oscExitErr', { code: ptyExited.exit_code })}
              </div>
            )}
          </div>
        )}
      </div>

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
