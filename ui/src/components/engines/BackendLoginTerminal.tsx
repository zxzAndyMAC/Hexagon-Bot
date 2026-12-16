// Interactive CLI/ACP Login Terminal (W351, <= 300L, volatile in-memory 200-line ring buffer).
import { useEffect, useRef, useState, type FormEvent } from 'react'
import { useTranslation } from 'react-i18next'
import type { ErrorCode, ProtocolError } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import {
  normalizeProtocolError,
  type BackendLoginExitEvent, type BackendLoginExitReason, type BackendLoginOutputEvent, type HexClient,
} from '@/transport/client'
import { createDemoBackendLoginDriver, type DemoBackendLoginDriver } from '@/lib/demoBackendLogin'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { Dot } from '@/components/ui/dot'
import { Input } from '@/components/ui/input'
import { InlineError } from '@/components/ui/inline-error'

const MAX_LINES = 200
const MAX_URLS = 8
const MAX_URL_LEN = 2048
const MAX_WRITE_BYTES = 1024
const MAX_EARLY_QUEUE = 64
const utf8Encoder = new TextEncoder()
const EXIT_KEYS: Record<BackendLoginExitReason, string> = {
  eof: 'engines.loginTerminalExitedEof', closed: 'engines.loginTerminalExitedClosed',
  timeout: 'engines.loginTerminalExitedTimeout', error: 'engines.loginTerminalExitedError',
}

interface TerminalState {
  phase: 'starting' | 'running' | 'exited' | 'error'
  lines: string[]; urls: string[]; error: ProtocolError | null
  exitReason: BackendLoginExitReason | null; probing: boolean; authVerified: boolean
}
const INIT: TerminalState = { phase: 'starting', lines: [], urls: [], error: null, exitReason: null, probing: false, authVerified: false }
const makeErr = (code: ErrorCode, message: string): ProtocolError => ({ code, message, retryable: false, recovery_action: { kind: 'none' } })

function sanitizeExternalHttpsUrl(raw: string): string | null {
  if (!raw || raw.length > MAX_URL_LEN || /\s/.test(raw)) return null
  for (let i = 0; i < raw.length; i += 1) {
    const c = raw.charCodeAt(i)
    if (c <= 0x1f || (c >= 0x7f && c <= 0x9f)) return null
  }
  try {
    const u = new URL(raw)
    if (u.protocol !== 'https:' || u.username || u.password) return null
    return u.hostname && !u.hostname.endsWith('.') ? u.toString() : null
  } catch {
    return null
  }
}

function appendBoundedLines(prev: string[], chunk: string): string[] {
  if (!chunk) return prev
  const parts = chunk.replace(/\r\n?/g, '\n').split('\n')
  if (parts.length > 1 && parts[parts.length - 1] === '') parts.pop()
  if (parts.length === 0) return prev
  const next = [...prev, ...parts]
  return next.length > MAX_LINES ? next.slice(next.length - MAX_LINES) : next
}

function mergeSafeUrls(prev: string[], incoming: string[]): string[] {
  if (incoming.length === 0 || prev.length >= MAX_URLS) return prev
  const seen = new Set(prev)
  const next = [...prev]
  for (const raw of incoming) {
    if (next.length >= MAX_URLS) break
    const safe = sanitizeExternalHttpsUrl(raw)
    if (safe && !seen.has(safe)) { seen.add(safe); next.push(safe) }
  }
  return next.length === prev.length ? prev : next
}

function resolveLoginDriver(client: HexClient): DemoBackendLoginDriver | null {
  if (client.mode === 'demo') return createDemoBackendLoginDriver()
  if (!client.startBackendLogin || !client.writeBackendLogin || !client.closeBackendLogin || !client.subscribeBackendLoginEvents) return null
  return {
    start: client.startBackendLogin.bind(client), write: client.writeBackendLogin.bind(client),
    close: client.closeBackendLogin.bind(client), subscribe: client.subscribeBackendLoginEvents.bind(client),
  }
}

export function BackendLoginTerminal({ backendId, displayName, onClose }: { backendId: string; displayName: string; onClose: () => void }) {
  const { t } = useTranslation()
  const client = useAppStore((s) => s.client)
  const hasDriver =
    client.mode === 'demo' ||
    Boolean(client.startBackendLogin && client.writeBackendLogin && client.closeBackendLogin && client.subscribeBackendLoginEvents)
  const [prevScope, setPrevScope] = useState<{ backendId: string; client: HexClient }>({ backendId, client })
  const [term, setTerm] = useState<TerminalState>(() =>
    hasDriver ? INIT : { ...INIT, phase: 'error', error: makeErr('unsupported', i18n.t('engines.loginTerminalBridgeMissing')) },
  )
  const [inputValue, setInputValue] = useState('')
  const [sending, setSending] = useState(false)
  const [pendingUrl, setPendingUrl] = useState<string | null>(null)
  const [openingUrl, setOpeningUrl] = useState(false)
  const [urlNotice, setUrlNotice] = useState<string | null>(null)

  if (prevScope.backendId !== backendId || prevScope.client !== client) {
    setPrevScope({ backendId, client })
    setTerm(hasDriver ? INIT : { ...INIT, phase: 'error', error: makeErr('unsupported', i18n.t('engines.loginTerminalBridgeMissing')) })
    setInputValue(''); setSending(false); setOpeningUrl(false); setPendingUrl(null); setUrlNotice(null)
  }

  const rtRef = useRef<{ driver: DemoBackendLoginDriver | null; sid: string | null; unlisten: (() => void) | null; exited: boolean; userClosed: boolean; gen: number }>({
    driver: null, sid: null, unlisten: null, exited: false, userClosed: false, gen: 0,
  })
  const outputRef = useRef<HTMLPreElement | null>(null)
  const cancelUrlBtnRef = useRef<HTMLButtonElement | null>(null)

  useEffect(() => {
    if (outputRef.current) outputRef.current.scrollTop = outputRef.current.scrollHeight
  }, [term.lines])

  useEffect(() => {
    if (!pendingUrl) return
    cancelUrlBtnRef.current?.focus()
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key !== 'Escape') return
      e.preventDefault(); e.stopPropagation(); e.stopImmediatePropagation()
      setPendingUrl(null)
    }
    window.addEventListener('keydown', onKeyDown, true)
    return () => window.removeEventListener('keydown', onKeyDown, true)
  }, [pendingUrl])

  useEffect(() => {
    let cancelled = false
    let activeSid: string | null = null
    const rt = rtRef.current
    rt.gen += 1
    const effectGen = rt.gen
    const isStale = () => cancelled || rt.userClosed || rt.gen !== effectGen
    rt.exited = false; rt.userClosed = false; rt.sid = null

    const driver = resolveLoginDriver(client)
    rt.driver = driver
    if (!driver) return

    type EarlyEv = { kind: 'output'; ev: BackendLoginOutputEvent } | { kind: 'exit'; ev: BackendLoginExitEvent }
    const earlyQueue: EarlyEv[] = []
    const applyOutput = (ev: BackendLoginOutputEvent) =>
      setTerm((s) => ({ ...s, lines: appendBoundedLines(s.lines, ev.chunk), urls: ev.urls.length > 0 ? mergeSafeUrls(s.urls, ev.urls) : s.urls }))
    const applyExit = (ev: BackendLoginExitEvent) => {
      if (rt.exited) return
      rt.exited = true; rt.sid = null
      const shouldProbe = !rt.userClosed
      setTerm((s) => ({ ...s, phase: 'exited', exitReason: ev.reason, probing: shouldProbe }))
      if (!shouldProbe) return
      void useAppStore.getState().probeAllBackends()
        .then((list) => {
          if (isStale()) return
          const verified = (list ?? useAppStore.getState().backends).find((b) => b.backend_id === backendId)?.orthogonal.auth === 'authenticated'
          setTerm((s) => ({ ...s, probing: false, authVerified: verified }))
        })
        .catch(() => { if (!isStale()) setTerm((s) => ({ ...s, probing: false })) })
    }
    const route = (item: EarlyEv) => {
      if (isStale() || item.ev.backend_id !== backendId) return
      if (activeSid === null) { if (earlyQueue.length < MAX_EARLY_QUEUE) earlyQueue.push(item); return }
      if (item.ev.session_id !== activeSid) return
      if (item.kind === 'output') applyOutput(item.ev)
      else applyExit(item.ev)
    }

    void (async () => {
      try {
        const subUnlisten = await driver.subscribe({ onOutput: (ev) => route({ kind: 'output', ev }), onExit: (ev) => route({ kind: 'exit', ev }) })
        if (isStale()) return subUnlisten()
        rt.unlisten = subUnlisten
        const session = await driver.start(backendId)
        if (isStale()) { void driver.close(session.session_id).catch(() => {}); rt.unlisten?.(); rt.unlisten = null; return }
        activeSid = session.session_id; rt.sid = session.session_id
        setTerm((s) => ({ ...s, phase: 'running' }))
        for (const item of earlyQueue.splice(0)) {
          if (item.ev.session_id !== session.session_id) continue
          if (item.kind === 'output') applyOutput(item.ev)
          else applyExit(item.ev)
        }
      } catch (err) {
        if (isStale()) return
        rt.unlisten?.(); rt.unlisten = null
        setTerm((s) => ({ ...s, phase: 'error', error: normalizeProtocolError(err) }))
      }
    })()

    return () => {
      cancelled = true; rt.gen += 1
      const sid = activeSid ?? rt.sid
      activeSid = null; rt.sid = null
      if (sid && !rt.exited) void driver.close(sid).catch(() => {})
      rt.unlisten?.(); rt.unlisten = null; rt.driver = null
    }
  }, [backendId, client])

  const handleSend = async (e: FormEvent) => {
    e.preventDefault()
    const { sid, driver, gen } = rtRef.current
    if (!sid || !driver || term.phase !== 'running' || sending) return
    const payload = inputValue.length === 0 ? '\n' : `${inputValue}\n`
    const byteLen = utf8Encoder.encode(payload).length
    if (byteLen < 1 || byteLen > MAX_WRITE_BYTES) {
      return setTerm((s) => ({ ...s, error: makeErr('validation_failed', t('engines.loginTerminalInputTooLong')) }))
    }
    setSending(true)
    setTerm((s) => (s.error ? { ...s, error: null } : s))
    try {
      await driver.write(sid, payload)
      if (rtRef.current.gen !== gen) return
      setInputValue('')
    } catch (err) {
      if (rtRef.current.gen !== gen) return
      setTerm((s) => ({ ...s, error: normalizeProtocolError(err) }))
    } finally {
      if (rtRef.current.gen === gen) setSending(false)
    }
  }

  const handleConfirmOpenUrl = async () => {
    if (!pendingUrl || openingUrl) return
    const safe = sanitizeExternalHttpsUrl(pendingUrl)
    if (!safe) return setPendingUrl(null)
    if (client.mode === 'demo') {
      setUrlNotice(t('engines.loginTerminalDemoExternalLink', { url: safe }))
      return setPendingUrl(null)
    }
    if (!client.openExternalHttps) {
      setTerm((s) => ({ ...s, error: makeErr('unsupported', t('engines.loginTerminalBridgeMissing')) }))
      return setPendingUrl(null)
    }
    const gen = rtRef.current.gen
    setOpeningUrl(true)
    setTerm((s) => (s.error ? { ...s, error: null } : s))
    try { await client.openExternalHttps(safe) }
    catch (err) { if (rtRef.current.gen === gen) setTerm((s) => ({ ...s, error: normalizeProtocolError(err) })) }
    finally { if (rtRef.current.gen === gen) { setOpeningUrl(false); setPendingUrl(null) } }
  }

  const handleCancelAndClose = () => {
    const rt = rtRef.current
    rt.userClosed = true; rt.gen += 1
    const sid = rt.sid; rt.sid = null
    if (sid && rt.driver && !rt.exited) { rt.exited = true; void rt.driver.close(sid).catch(() => {}) }
    rt.unlisten?.(); rt.unlisten = null
    setTerm(INIT); setInputValue(''); setSending(false); setOpeningUrl(false); setPendingUrl(null); setUrlNotice(null)
    onClose()
  }

  const isBusyError = Boolean(term.error && (term.error.code === 'rate_limited' || (term.error.code as string) === 'busy'))
  return (
    <div data-slot="backend-login-terminal" className="flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3 shadow-[inset_0_0_0_1px_var(--line)]">
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-1.5 text-[12px] font-medium text-ink">
          <Dot tone={term.phase === 'running' || term.authVerified ? 'on' : term.phase === 'error' ? 'err' : 'off'} />
          <span>{t('engines.loginTerminalHeader', { name: displayName })}</span>
        </div>
        <Button size="xs" variant="ghost" data-login-cancel-close onClick={handleCancelAndClose}>
          <Icon name="close" size={12} />{t('engines.loginTerminalCancelClose')}
        </Button>
      </div>
      {term.error && <InlineError data-slot="backend-login-error" title={isBusyError ? t('engines.loginTerminalBusy') : term.error.message} code={term.error.code} details={isBusyError ? term.error.message : term.error.details} />}
      <pre ref={outputRef} data-slot="backend-login-output" aria-live="polite" className="max-h-[180px] min-h-[84px] overflow-auto rounded-[var(--r-sm)] bg-inset p-2.5 font-mono text-[11.5px] leading-[1.45] whitespace-pre-wrap break-words text-ink shadow-[inset_0_0_0_1px_var(--line-soft)]">
        {term.lines.length > 0 ? term.lines.join('\n') : t(term.phase === 'starting' ? 'engines.loginTerminalStarting' : 'engines.loginTerminalWaiting')}
      </pre>
      {term.urls.length > 0 && (
        <div data-slot="backend-login-urls" className="flex flex-wrap gap-1.5">
          {term.urls.map((url) => (
            <Button key={url} size="xs" variant="default" data-login-auth-url={url} onClick={() => setPendingUrl(url)}>
              <Icon name="external" size={12} />{t('engines.loginTerminalOpenUrl')}
            </Button>
          ))}
        </div>
      )}
      {pendingUrl && (
        <div role="alertdialog" aria-label={t('engines.loginTerminalConfirmUrlTitle')} data-slot="backend-login-url-confirm" className="flex flex-col gap-2 rounded-[var(--r-sm)] bg-inset p-2.5 shadow-[inset_0_0_0_1px_var(--line-strong)]">
          <div className="text-[12px] font-medium text-ink">{t('engines.loginTerminalConfirmUrlTitle')}</div>
          <code data-login-confirm-url className="break-all font-mono text-[11.5px] text-ink-2">{pendingUrl}</code>
          <div className="flex justify-end gap-1.5">
            <Button ref={cancelUrlBtnRef} size="xs" variant="default" data-login-confirm-cancel onClick={() => setPendingUrl(null)}>{t('common.cancel')}</Button>
            <Button size="xs" variant="primary" loading={openingUrl} data-login-confirm-open onClick={() => void handleConfirmOpenUrl()}>{t('engines.loginTerminalConfirmOpen')}</Button>
          </div>
        </div>
      )}
      {urlNotice && <div role="status" data-slot="backend-login-url-notice" className="rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[12px] text-ink-2">{urlNotice}</div>}
      {term.phase === 'exited' && (
        <div role="status" data-slot={term.authVerified ? 'backend-login-success' : 'backend-login-exit'} className="flex items-center gap-1.5 rounded-[var(--r-xs)] bg-inset px-2.5 py-1.5 text-[12px] text-ink-2">
          <Dot tone={term.authVerified ? 'on' : term.exitReason === 'error' ? 'err' : 'off'} />
          <span>{term.probing ? t('engines.loginTerminalCheckingAuth') : term.authVerified ? t('engines.loginTerminalAuthSuccess', { name: displayName }) : term.exitReason ? t(EXIT_KEYS[term.exitReason]) : null}</span>
        </div>
      )}
      <form onSubmit={(e) => void handleSend(e)} className="flex items-center gap-2">
        <Input type="text" autoComplete="off" spellCheck={false} data-login-input value={inputValue} disabled={term.phase !== 'running' || sending} onChange={(e) => setInputValue(e.target.value)} placeholder={t('engines.loginTerminalInputPlaceholder')} className="flex-1 font-mono text-[12px]" />
        <Button type="submit" size="sm" variant="primary" loading={sending} disabled={term.phase !== 'running'} data-login-send>{t('engines.loginTerminalSend')}</Button>
      </form>
    </div>
  )
}
