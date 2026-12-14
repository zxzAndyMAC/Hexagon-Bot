// View 4: Built-in Browser & Non-Preemptive CUA Sidecar (interaction.md §3.4).
// Features: navigation bar, offline interactive preview canvas, Element Annotation mode (alt+mod+E)
// emitting untrusted web ElementAnnotation into View 1 composer (NEVER auto-sends),
// and DevTools drawer (alt+mod+I) with Console / Network / Elements + "Send to Agent to Diagnose".
import { useState } from 'react'
import { useTranslation } from 'react-i18next'
import type { ElementAnnotation } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { bindingFor, isComposingEvent } from '@/keymap'
import { toastOk } from '@/toast'
import { Icon } from '@/components/Icon'
import { Button } from '@/components/ui/button'
import { IconButton } from '@/components/ui/icon-button'
import { Input } from '@/components/ui/input'
import { Badge } from '@/components/ui/badge'
import { Card } from '@/components/ui/card'
import { Segmented, SegmentedItem } from '@/components/ui/toggle-group'
import { Dot } from '@/components/ui/dot'
import { ShortcutKbd } from '@/components/ui/kbd'
import { InlineError } from '@/components/ui/inline-error'
import { CuaStopAckStrip } from './CuaStopAckStrip'

interface PreviewElement {
  id: string
  label: string
  cssSelector: string
  domSnippet: string
  bbox: { x: number; y: number; width: number; height: number }
}

const PREVIEW_ELEMENTS: PreviewElement[] = [
  {
    id: 'checkout-btn',
    label: 'Primary Checkout CTA',
    cssSelector: 'button[data-testid="checkout-submit"]',
    domSnippet: '<button data-testid="checkout-submit" class="btn-primary">Pay $42.00</button>',
    bbox: { x: 48, y: 120, width: 180, height: 38 },
  },
  {
    id: 'email-input',
    label: 'Receipt Email Field',
    cssSelector: 'input#billing-email',
    domSnippet: '<input id="billing-email" type="email" aria-invalid="true" />',
    bbox: { x: 48, y: 64, width: 260, height: 34 },
  },
  {
    id: 'error-banner',
    label: 'Payment Validation Alert',
    cssSelector: 'div[role="alert"].checkout-err',
    domSnippet: '<div role="alert" class="checkout-err">HTTP 422: coupon code expired</div>',
    bbox: { x: 48, y: 184, width: 320, height: 42 },
  },
]

const DEMO_CONSOLE_LOGS = [
  { id: 'c1', level: 'error', text: 'TypeError: Cannot read properties of undefined (reading "discountCents") at checkout.ts:84' },
  { id: 'c2', level: 'warn', text: 'Form submission blocked: invalid coupon payload' },
]

const DEMO_NETWORK_ROWS = [
  { id: 'n1', method: 'POST', url: '/api/v2/checkout/validate', status: 422, durationMs: 148 },
  { id: 'n2', method: 'GET', url: '/api/v2/cart', status: 200, durationMs: 42 },
]

export function BrowserCuaSidecar() {
  const { t } = useTranslation()
  const browserUrl = useAppStore((s) => s.browserUrl)
  const setBrowserUrl = useAppStore((s) => s.setBrowserUrl)
  const annotateMode = useAppStore((s) => s.browserAnnotateMode)
  const toggleAnnotate = useAppStore((s) => s.toggleBrowserAnnotateMode)
  const setAnnotate = useAppStore((s) => s.setBrowserAnnotateMode)
  const devToolsOpen = useAppStore((s) => s.browserDevToolsOpen)
  const toggleDevTools = useAppStore((s) => s.toggleBrowserDevTools)
  const fullWidth = useAppStore((s) => s.sidecarFullWidth)
  const toggleFullWidth = useAppStore((s) => s.toggleSidecarFullWidth)
  const setSidecarOpen = useAppStore((s) => s.setSidecarOpen)
  const attachElementAnnotation = useAppStore((s) => s.attachElementAnnotation)
  const insertComposerText = useAppStore((s) => s.insertComposerText)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const cuaSnapshot = useAppStore((s) => s.cuaSnapshot)
  const cuaError = useAppStore((s) => s.cuaError)
  const lastCuaStopAck = useAppStore((s) => s.lastCuaStopAck)
  const lastCuaStopSource = useAppStore((s) => s.lastCuaStopSource)
  const emergencyStopCua = useAppStore((s) => s.emergencyStopCua)
  const controlCuaRun = useAppStore((s) => s.controlCuaRun)
  const clearCuaError = useAppStore((s) => s.clearCuaError)
  const clearLastCuaStopAck = useAppStore((s) => s.clearLastCuaStopAck)

  const [history, setHistory] = useState<string[]>([browserUrl])
  const [historyIdx, setHistoryIdx] = useState(0)
  const [urlDraft, setUrlDraft] = useState(browserUrl)
  const [loading, setLoading] = useState(false)
  const [stoppingCua, setStoppingCua] = useState(false)
  const [hoveredId, setHoveredId] = useState<string | null>(null)
  const [selectedEl, setSelectedEl] = useState<PreviewElement | null>(null)
  const [note, setNote] = useState('')
  const [devTab, setDevTab] = useState<'console' | 'network' | 'elements'>('console')

  const navigate = (raw: string) => {
    const nextUrl = raw.trim() || 'http://localhost:1420/demo-app'
    const nextHist = [...history.slice(0, historyIdx + 1), nextUrl]
    setHistory(nextHist)
    setHistoryIdx(nextHist.length - 1)
    setBrowserUrl(nextUrl)
    setUrlDraft(nextUrl)
    setLoading(true)
    setTimeout(() => setLoading(false), 120)
  }

  const goBack = () => {
    if (historyIdx <= 0) return
    const next = historyIdx - 1
    setHistoryIdx(next)
    setBrowserUrl(history[next])
    setUrlDraft(history[next])
  }

  const goForward = () => {
    if (historyIdx >= history.length - 1) return
    const next = historyIdx + 1
    setHistoryIdx(next)
    setBrowserUrl(history[next])
    setUrlDraft(history[next])
  }

  const reload = () => {
    setLoading(true)
    setTimeout(() => setLoading(false), 120)
  }

  const insertAnnotation = () => {
    if (!selectedEl) return
    const annotation: ElementAnnotation = {
      trust: 'untrusted_web_content',
      url: browserUrl,
      css_selector: selectedEl.cssSelector,
      fallback_locator: selectedEl.label,
      dom_snippet: selectedEl.domSnippet,
      bbox: selectedEl.bbox,
      viewport_dpr: typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1,
      cropped_png_ref: null,
      user_note: note.trim() || selectedEl.label,
      document_epoch: 1,
      frame_seq: 1,
    }
    // Strictly inserts untrusted web reference into View 1 composer; NEVER auto-sends.
    attachElementAnnotation(annotation)
    setActiveView('chat')
    setSelectedEl(null)
    setNote('')
    setAnnotate(false)
    toastOk(t('browser.annotateInserted'))
  }

  const sendDevToolsToAgent = (summary: string, selector: string, snippet: string) => {
    const annotation: ElementAnnotation = {
      trust: 'untrusted_web_content',
      url: browserUrl,
      css_selector: selector,
      fallback_locator: 'devtools-entry',
      dom_snippet: snippet,
      bbox: { x: 0, y: 0, width: 0, height: 0 },
      viewport_dpr: 1,
      cropped_png_ref: null,
      user_note: summary,
      document_epoch: 1,
      frame_seq: 1,
    }
    attachElementAnnotation(annotation)
    insertComposerText(t('browser.diagnosePrefix', { summary }))
    setActiveView('chat')
    toastOk(t('browser.devtoolsSent'))
  }

  return (
    <section
      data-slot="browser-sidecar"
      aria-label={t('browser.title')}
      className="flex h-full min-w-0 flex-col bg-page text-ink"
    >
      {/* Navigation & Toolbar */}
      <header className="flex h-12 shrink-0 items-center gap-1.5 border-b border-line bg-surface px-2.5">
        <IconButton label={t('browser.back')} size="sm" disabled={historyIdx <= 0} onClick={goBack}>
          <Icon name="arrow-left" size={14} />
        </IconButton>
        <IconButton label={t('browser.forward')} size="sm" disabled={historyIdx >= history.length - 1} onClick={goForward}>
          <Icon name="arrow-right" size={14} />
        </IconButton>
        <IconButton label={t('browser.reload')} size="sm" loading={loading} onClick={reload}>
          <Icon name="refresh" size={14} />
        </IconButton>

        <form
          className="min-w-0 flex-1"
          onSubmit={(e) => {
            e.preventDefault()
            navigate(urlDraft)
          }}
        >
          <Input
            aria-label={t('browser.urlPlaceholder')}
            value={urlDraft}
            onChange={(e) => setUrlDraft(e.target.value)}
            placeholder={t('browser.urlPlaceholder')}
            className="h-7 font-mono text-[12px]"
          />
        </form>

        <IconButton
          label={t('browser.annotate')}
          action="toggleElementAnnotate"
          size="sm"
          on={annotateMode}
          data-browser-annotate-toggle
          onClick={toggleAnnotate}
        >
          <Icon name="crosshair" size={14} />
        </IconButton>
        <IconButton
          label={t('browser.devtools')}
          action="toggleDevTools"
          size="sm"
          on={devToolsOpen}
          data-browser-devtools-toggle
          onClick={toggleDevTools}
        >
          <Icon name="terminal" size={14} />
        </IconButton>
        <IconButton
          label={fullWidth ? t('browser.exitFullWidth') : t('browser.fullWidth')}
          action="toggleSidecarFullWidth"
          size="sm"
          on={fullWidth}
          onClick={toggleFullWidth}
        >
          <Icon name={fullWidth ? 'columns' : 'expand'} size={14} />
        </IconButton>
        <IconButton
          label={t('common.close')}
          action="toggleBrowserSidecar"
          size="sm"
          onClick={() => setSidecarOpen(false)}
        >
          <Icon name="close" size={14} />
        </IconButton>
      </header>

      {/* Sidecar Non-Preemptive CUA Status & Four-State Emergency Stop Receipt (P1-4 exclusive CUA host when open) */}
      {((cuaSnapshot && cuaSnapshot.state !== 'idle') || lastCuaStopAck || cuaError) && (
        <div
          data-slot="sidecar-cua-bar"
          className={[
            'flex shrink-0 flex-col gap-2 border-b border-line bg-surface px-3 py-2',
            cuaSnapshot?.state === 'human_takeover' ? 'ring-1 ring-primary ring-inset' : '',
          ].join(' ')}
        >
          {cuaSnapshot && cuaSnapshot.state !== 'idle' && (
            <div className="flex flex-wrap items-center gap-2 text-[12px]">
              <Icon
                name={cuaSnapshot.target.kind === 'builtin_browser' ? 'web' : 'computer'}
                size={13}
                className="text-ink-2"
              />
              <Badge
                variant={
                  cuaSnapshot.state === 'running_background'
                    ? 'info'
                    : cuaSnapshot.state === 'paused_for_decision'
                      ? 'warn'
                      : cuaSnapshot.state === 'human_takeover'
                        ? 'flag'
                        : cuaSnapshot.state === 'aborted'
                          ? 'err'
                          : 'ok'
                }
                data-sidecar-cua-state={cuaSnapshot.state}
              >
                {cuaSnapshot.state === 'running_background' && <Dot tone="info" pulse />}
                {cuaSnapshot.state === 'running_background'
                  ? t('cua.stateRunning')
                  : cuaSnapshot.state === 'paused_for_decision'
                    ? t('cua.statePaused')
                    : cuaSnapshot.state === 'human_takeover'
                      ? t('cua.stateTakeover')
                      : cuaSnapshot.state === 'aborted'
                        ? t('cua.stateAborted')
                        : t('cua.stateCompleted')}
              </Badge>
              <span className="min-w-0 flex-1 truncate text-ink-2">{cuaSnapshot.status_summary}</span>
              <div className="flex shrink-0 items-center gap-1.5">
                {cuaSnapshot.state === 'running_background' && (
                  <Button
                    size="xs"
                    variant="danger"
                    loading={stoppingCua}
                    data-sidecar-cua-stop
                    onClick={async () => {
                      if (stoppingCua) return
                      setStoppingCua(true)
                      try {
                        await emergencyStopCua()
                      } finally {
                        setStoppingCua(false)
                      }
                    }}
                  >
                    <Icon name="pause" size={12} />
                    {t('cua.emergencyStop')}
                    <ShortcutKbd binding={bindingFor('pauseCua')} />
                  </Button>
                )}
                {cuaSnapshot.state === 'paused_for_decision' && (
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
                {cuaSnapshot.state === 'human_takeover' && (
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
              data-sidecar-cua-error
              title={cuaError.message}
              code={cuaError.code}
              details={cuaError.details}
              actions={
                <Button size="xs" variant="ghost" onClick={clearCuaError}>
                  {t('common.close')}
                </Button>
              }
            />
          )}
        </div>
      )}

      {/* Canvas area */}
      <div className="relative flex min-h-0 flex-1 flex-col overflow-auto p-4">
        <div className="mb-3 flex flex-wrap items-center justify-between gap-2 rounded-[var(--r-sm)] bg-inset px-3 py-2 text-[12px] text-ink-2">
          <span className="flex items-center gap-1.5">
            <Icon name="web" size={14} className="text-ink-3" />
            {t('browser.demoBanner')}
          </span>
          {annotateMode && <Badge variant="info">{t('browser.annotateActive')}</Badge>}
        </div>

        {annotateMode && (
          <p className="mb-3 text-[12px] text-accent-ink">{t('browser.annotateHint')}</p>
        )}

        <Card className="relative flex flex-col gap-3 p-4" data-browser-canvas>
          <div className="flex items-center justify-between border-b border-line-soft pb-2">
            <span className="font-mono text-[11.5px] text-ink-3">{browserUrl}</span>
            <Badge variant="line" data-browser-preview-badge>
              {t('browser.previewBadge')}
            </Badge>
          </div>

          {PREVIEW_ELEMENTS.map((el) => {
            const isHovered = annotateMode && hoveredId === el.id
            const isSelected = selectedEl?.id === el.id
            return (
              <button
                key={el.id}
                type="button"
                data-preview-element={el.id}
                onMouseEnter={() => setHoveredId(el.id)}
                onMouseLeave={() => setHoveredId((prev) => (prev === el.id ? null : prev))}
                onClick={() => {
                  if (annotateMode) {
                    setSelectedEl(el)
                    setNote('')
                  }
                }}
                className={[
                  'hx-focus flex flex-col items-start gap-1 rounded-[var(--r-sm)] bg-canvas px-3 py-2.5 text-left transition-colors',
                  annotateMode ? 'cursor-crosshair' : 'cursor-default',
                  isHovered || isSelected ? 'ring-2 ring-primary' : 'ring-1 ring-line',
                ].join(' ')}
              >
                <span className="text-[13px] font-medium text-ink">{el.label}</span>
                <code className="font-mono text-[11.5px] text-ink-3">{el.cssSelector}</code>
              </button>
            )
          })}

          {annotateMode && selectedEl && (
            <div
              data-slot="annotate-popover"
              className="mt-2 flex flex-col gap-2.5 rounded-[var(--r-card)] bg-surface p-3 shadow-[var(--shadow-overlay)]"
            >
              <div className="flex items-center justify-between gap-2">
                <Badge variant="warn">{t('chat.untrustedBadge')}</Badge>
                <span className="truncate font-mono text-[11.5px] text-ink-2">{selectedEl.cssSelector}</span>
              </div>
              <pre className="overflow-x-auto rounded-[var(--r-xs)] bg-inset p-2 font-mono text-[11px] text-ink-2">
                {selectedEl.domSnippet}
              </pre>
              <Input
                autoFocus
                data-annotate-note-input
                value={note}
                onChange={(e) => setNote(e.target.value)}
                onKeyDown={(e) => {
                  if (isComposingEvent(e)) return
                  if (e.key === 'Enter' && !e.shiftKey) {
                    e.preventDefault()
                    insertAnnotation()
                  } else if (e.key === 'Escape') {
                    e.preventDefault()
                    e.stopPropagation()
                    setSelectedEl(null)
                    setNote('')
                  }
                }}
                placeholder={t('browser.annotateNotePlaceholder')}
                aria-label={t('browser.annotateNotePlaceholder')}
              />
              <div className="flex justify-end gap-2">
                <Button size="xs" variant="ghost" onClick={() => setSelectedEl(null)}>
                  {t('common.cancel')}
                </Button>
                <Button size="xs" variant="primary" data-annotate-insert onClick={insertAnnotation}>
                  {t('browser.annotateInsert')}
                </Button>
              </div>
            </div>
          )}
        </Card>
      </div>

      {/* DevTools Drawer */}
      {devToolsOpen && (
        <div
          data-slot="browser-devtools"
          className="flex min-h-[180px] max-h-[42%] shrink-0 flex-col border-t border-line bg-surface"
        >
          <div className="flex items-center justify-between border-b border-line-soft px-3 py-1.5">
            <Segmented
              value={devTab}
              onValueChange={(v) => setDevTab(v as 'console' | 'network' | 'elements')}
              aria-label={t('browser.devtools')}
            >
              <SegmentedItem value="console">{t('browser.devtoolsConsole')}</SegmentedItem>
              <SegmentedItem value="network">{t('browser.devtoolsNetwork')}</SegmentedItem>
              <SegmentedItem value="elements">{t('browser.devtoolsElements')}</SegmentedItem>
            </Segmented>
            <IconButton label={t('common.close')} size="sm" onClick={toggleDevTools}>
              <Icon name="close" size={14} />
            </IconButton>
          </div>

          <div className="flex-1 overflow-auto p-2.5 font-mono text-[12px]">
            {devTab === 'console' && (
              <div className="flex flex-col gap-2">
                {DEMO_CONSOLE_LOGS.map((entry) => (
                  <div
                    key={entry.id}
                    className="flex items-start justify-between gap-2 rounded-[var(--r-xs)] bg-inset px-2.5 py-2"
                  >
                    <span className={entry.level === 'error' ? 'text-red-ink' : 'text-orange-ink'}>
                      [{entry.level}] {entry.text}
                    </span>
                    <Button
                      size="xs"
                      data-devtools-send={entry.id}
                      onClick={() =>
                        sendDevToolsToAgent(entry.text, 'console', entry.text)
                      }
                    >
                      {t('browser.sendToAgent')}
                    </Button>
                  </div>
                ))}
              </div>
            )}

            {devTab === 'network' && (
              <div className="flex flex-col gap-2">
                {DEMO_NETWORK_ROWS.map((req) => (
                  <div
                    key={req.id}
                    className="flex items-center justify-between gap-2 rounded-[var(--r-xs)] bg-inset px-2.5 py-2"
                  >
                    <div className="flex items-center gap-2">
                      <Badge variant={req.status >= 400 ? 'err' : 'ok'}>{req.status}</Badge>
                      <span className="text-ink">{req.method}</span>
                      <span className="text-ink-2">{req.url}</span>
                      <span className="text-ink-3 tabular-nums">{req.durationMs}ms</span>
                    </div>
                    <Button
                      size="xs"
                      onClick={() =>
                        sendDevToolsToAgent(
                          `${req.method} ${req.url} returned HTTP ${req.status}`,
                          `network:${req.url}`,
                          `${req.method} ${req.url} -> ${req.status} (${req.durationMs}ms)`,
                        )
                      }
                    >
                      {t('browser.sendToAgent')}
                    </Button>
                  </div>
                ))}
              </div>
            )}

            {devTab === 'elements' && (
              <div className="flex flex-col gap-2">
                {PREVIEW_ELEMENTS.map((el) => (
                  <div
                    key={el.id}
                    className="flex items-center justify-between gap-2 rounded-[var(--r-xs)] bg-inset px-2.5 py-2"
                  >
                    <span className="truncate text-ink-2">{el.domSnippet}</span>
                    <Button
                      size="xs"
                      onClick={() => sendDevToolsToAgent(el.label, el.cssSelector, el.domSnippet)}
                    >
                      {t('browser.sendToAgent')}
                    </Button>
                  </div>
                ))}
              </div>
            )}
          </div>
        </div>
      )}
    </section>
  )
}
