// D32 + D35 + D37 Compact SVG Context Ring Gauge + Interactive 5-Segment Breakdown Popover,
// Auto-Compact Threshold Slider (50-90% via SetContextPolicy), Focus-Hint Compact, and 1-Click HandoffSession.
// Reads authoritative 5-segment ContextBreakdown strictly from LoadSession.context_usage.
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { ArrowRightCircle, Minimize2, X } from 'lucide-react'
import type { ContextUsage, SessionId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { computeUpwardPopoverStyle } from '@/components/shell/popoverPosition'
import { Button } from '@/components/ui/button'
import { Input } from '@/components/ui/input'
import { WorkspacePolicySection } from './WorkspacePolicySection'
import { PromptCacheSection } from './PromptCacheSection'

const SEGMENTS = [
  { key: 'system_rules', labelKey: 'contextWindow.segSystemRules', color: 'var(--ink-2)' },
  { key: 'mcp_schemas', labelKey: 'contextWindow.segMcpSchemas', color: 'var(--accent-strong)' },
  { key: 'memory', labelKey: 'contextWindow.segMemory', color: 'var(--ink-3)' },
  { key: 'conversation', labelKey: 'contextWindow.segConversation', color: 'var(--orange)' },
  { key: 'output_reserve', labelKey: 'contextWindow.segOutputReserve', color: 'var(--line-strong)' },
] as const

export function ContextRingTrigger({
  sessionId,
  workspaceKey,
  usage,
  onCompact,
  onSetPolicy,
  onHandoff,
}: {
  sessionId?: SessionId | null
  workspaceKey?: string | null
  usage?: ContextUsage | null
  onCompact: (focusHint?: string | null) => Promise<boolean>
  onSetPolicy?: (thresholdPct: number) => Promise<boolean>
  onHandoff?: (focusHint?: string | null) => Promise<unknown>
}) {
  const { t } = useTranslation()
  const fetchWorkspaceContextPolicy = useAppStore((s) => s.fetchWorkspaceContextPolicy)
  const workspacePolicy = useAppStore((s) => (sessionId ? s.workspacePolicyBySession[sessionId] ?? null : null))
  const workspacePolicyLoading = useAppStore((s) =>
    sessionId ? Boolean(s.workspacePolicyLoadingBySession[sessionId]) : false,
  )
  const workspacePolicyError = useAppStore((s) =>
    sessionId ? s.workspacePolicyErrorBySession[sessionId] ?? null : null,
  )
  const [open, setOpen] = useState(false)
  const [pinned, setPinned] = useState(false)
  const [pos, setPos] = useState<CSSProperties | null>(null)
  const [compacting, setCompacting] = useState(false)
  const [handingOff, setHandingOff] = useState(false)
  const [focusHint, setFocusHint] = useState('')
  const serverThreshold = usage?.auto_compact_threshold_pct ?? 80
  const currentSessionKey = sessionId ?? null
  const [thresholdOverride, setThresholdOverride] = useState<{ sessionId: SessionId | null; base: number; value: number } | null>(null)
  const thresholdDraft =
    thresholdOverride && thresholdOverride.sessionId === currentSessionKey && thresholdOverride.base === serverThreshold
      ? thresholdOverride.value : serverThreshold
  const lastCommittedThresholdRef = useRef<number>(serverThreshold)
  const activeSessionRef = useRef<SessionId | null>(currentSessionKey)
  const commitSeqRef = useRef(0)
  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const popRef = useRef<HTMLDivElement | null>(null)
  const hoverTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)

  const clearHoverTimer = () => {
    if (hoverTimerRef.current) {
      clearTimeout(hoverTimerRef.current)
      hoverTimerRef.current = null
    }
  }

  useEffect(() => () => clearHoverTimer(), [])

  const openOnHover = () => {
    clearHoverTimer()
    if (open) return
    hoverTimerRef.current = setTimeout(() => {
      hoverTimerRef.current = null
      setOpen(true)
    }, 180)
  }

  const closeOnLeave = () => {
    clearHoverTimer()
    if (pinned) return
    hoverTimerRef.current = setTimeout(() => {
      hoverTimerRef.current = null
      setOpen(false)
    }, 160)
  }

  useLayoutEffect(() => {
    if (!open) return
    const update = () => {
      const base = computeUpwardPopoverStyle(triggerRef.current, 330)
      if (!base || !triggerRef.current || typeof window === 'undefined') {
        setPos(base)
        return
      }
      const rect = triggerRef.current.getBoundingClientRect()
      const w = Number(base.width ?? 330)
      const left = Math.max(10, Math.min(rect.right - w, window.innerWidth - w - 10))
      setPos({ ...base, left })
    }
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [open])

  useEffect(() => {
    if (!open || !sessionId) return
    void fetchWorkspaceContextPolicy(sessionId)
  }, [open, sessionId, workspaceKey, fetchWorkspaceContextPolicy])

  useEffect(() => {
    activeSessionRef.current = sessionId ?? null
    lastCommittedThresholdRef.current = serverThreshold
    commitSeqRef.current += 1
  }, [sessionId, serverThreshold])

  const commitThreshold = (val: number) => {
    if (!onSetPolicy) return
    const clamped = Math.min(90, Math.max(50, val))
    if (clamped === lastCommittedThresholdRef.current) return
    const prevCommitted = lastCommittedThresholdRef.current
    const reqSessionId = sessionId ?? null
    const seq = ++commitSeqRef.current
    lastCommittedThresholdRef.current = clamped
    void Promise.resolve(onSetPolicy(clamped)).catch(() => false).then((ok) => {
      setThresholdOverride((cur) => (cur && cur.sessionId === reqSessionId && cur.value === clamped ? null : cur))
      if (!ok && activeSessionRef.current === reqSessionId && commitSeqRef.current === seq) lastCommittedThresholdRef.current = prevCommitted
    })
  }

  useEffect(() => {
    if (!open) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOpen(false)
        setPinned(false)
      }
    }
    const onDown = (e: MouseEvent) => {
      const node = e.target as Node
      if (triggerRef.current?.contains(node) || popRef.current?.contains(node)) return
      setOpen(false)
      setPinned(false)
    }
    window.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [open])

  const hasSample = Boolean(usage && usage.window_tokens > 0)
  const pct = hasSample
    ? Math.min(100, Math.max(0, Math.round((usage!.used_tokens / usage!.window_tokens) * 100)))
    : 0
  const strokeColor = pct >= 95 ? 'var(--red)' : pct >= 80 ? 'var(--orange)' : 'var(--ink-2)'

  const radius = 8
  const circumference = 2 * Math.PI * radius
  const dashOffset = circumference * (1 - pct / 100)

  const handleCompact = async () => {
    setCompacting(true)
    try {
      const ok = await onCompact(focusHint.trim() || null)
      if (ok) {
        setFocusHint('')
        setOpen(false)
      }
    } finally {
      setCompacting(false)
    }
  }

  const handleHandoff = async () => {
    if (!onHandoff) return
    setHandingOff(true)
    try {
      const result = await onHandoff(focusHint.trim() || null)
      if (result) {
        setFocusHint('')
        setOpen(false)
      }
    } finally {
      setHandingOff(false)
    }
  }

  const breakdown = usage?.breakdown ?? null

  return (
    <div className="relative inline-flex items-center gap-0.5">
      <button
        ref={triggerRef}
        type="button"
        data-context-ring-trigger
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label={t('contextWindow.title')}
        title={hasSample ? `${t('contextWindow.title')} (${pct}%)` : t('contextWindow.awaitingSample')}
        onMouseEnter={openOnHover}
        onMouseLeave={closeOnLeave}
        onClick={() => {
          clearHoverTimer()
          if (open && pinned) {
            setOpen(false)
            setPinned(false)
          } else {
            setOpen(true)
            setPinned(true)
          }
        }}
        className={[
          'hx-focus inline-flex size-[26px] cursor-pointer items-center justify-center rounded-full text-ink-2 transition-colors',
          open ? 'bg-hover-2 text-ink ring-1 ring-line-strong' : 'hover:bg-hover hover:text-ink',
        ].join(' ')}
      >
        <svg width="18" height="18" viewBox="0 0 22 22" aria-hidden="true">
          <circle cx="11" cy="11" r={radius} fill="none" stroke="var(--line-strong)" strokeWidth="2.2" />
          {hasSample && (
            <circle
              cx="11"
              cy="11"
              r={radius}
              fill="none"
              stroke={strokeColor}
              strokeWidth="2.2"
              strokeLinecap="round"
              strokeDasharray={circumference}
              strokeDashoffset={dashOffset}
              transform="rotate(-90 11 11)"
            />
          )}
        </svg>
      </button>

      <button
        type="button"
        data-compact-context-btn
        aria-label={t('contextWindow.compactAction')}
        title={t('contextWindow.compactTooltip')}
        disabled={compacting}
        onClick={() => void handleCompact()}
        className="hx-focus inline-flex size-[26px] cursor-pointer items-center justify-center rounded-[7px] text-ink-2 transition-colors hover:bg-hover hover:text-ink disabled:opacity-45"
      >
        <Minimize2 className="size-3.5" />
      </button>

      {open &&
        pos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            ref={popRef}
            style={pos}
            role="dialog"
            aria-label={t('contextWindow.title')}
            data-slot="context-window-popover"
            onMouseEnter={openOnHover}
            onMouseLeave={closeOnLeave}
            className="hx-reveal z-[80] max-h-[calc(100vh-24px)] overflow-y-auto rounded-[var(--r-panel)] bg-surface p-3.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="mb-2 flex items-center justify-between">
              <span className="text-[12.5px] font-semibold text-ink">{t('contextWindow.title')}</span>
              <button
                type="button"
                aria-label={t('common.close')}
                onClick={() => {
                  setOpen(false)
                  setPinned(false)
                }}
                className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"
              >
                <X className="size-3.5" />
              </button>
            </div>

          {hasSample ? (
            <>
              <div className="mb-1.5 flex items-center justify-between font-mono text-[11px] text-ink-2 tabular-nums">
                <span>
                  {usage!.used_tokens.toLocaleString()} / {usage!.window_tokens.toLocaleString()} tok
                </span>
                <span className="font-semibold text-ink">{pct}%</span>
              </div>

              {breakdown ? (
                <>
                  <div
                    data-slot="context-breakdown-bar"
                    className="flex h-2 w-full overflow-hidden rounded-full bg-canvas"
                  >
                    {SEGMENTS.map((seg) => {
                      const val = breakdown[seg.key] ?? 0
                      const wPct = usage!.window_tokens > 0 ? Math.min(100, (val / usage!.window_tokens) * 100) : 0
                      if (wPct <= 0) return null
                      return (
                        <div
                          key={seg.key}
                          data-context-segment={seg.key}
                          style={{ width: `${wPct}%`, background: seg.color }}
                          className="h-full"
                        />
                      )
                    })}
                  </div>
                  <div className="mt-2 grid grid-cols-2 gap-x-3 gap-y-1 text-[11px]" data-slot="context-breakdown-legend">
                    {SEGMENTS.map((seg) => (
                      <div key={seg.key} className="flex items-center justify-between gap-1 text-ink-2">
                        <span className="flex min-w-0 items-center gap-1.5">
                          <span className="size-2 shrink-0 rounded-full" style={{ background: seg.color }} />
                          <span className="truncate">{t(seg.labelKey)}</span>
                        </span>
                        <span className="font-mono text-[10.5px] text-ink-3 tabular-nums">
                          {(breakdown[seg.key] ?? 0).toLocaleString()}
                        </span>
                      </div>
                    ))}
                  </div>
                </>
              ) : (
                <div className="h-2 w-full overflow-hidden rounded-full bg-canvas">
                  <div
                    className="h-full rounded-full transition-all"
                    style={{ width: `${pct}%`, background: strokeColor }}
                  />
                </div>
              )}
            </>
          ) : (
            <p className="rounded-[var(--r-sm)] bg-inset px-2.5 py-2 text-[11.5px] text-ink-3">
              {t('contextWindow.awaitingSample')}
            </p>
          )}

          <PromptCacheSection usage={usage} />

          {/* Auto-compact threshold slider (50..=90%) */}
          {onSetPolicy && (
            <div className="mt-3 flex flex-col gap-1 border-t border-line-soft pt-2.5">
              <div className="flex items-center justify-between text-[11.5px]">
                <span className="text-ink-2">{t('contextWindow.autoCompactThreshold')}</span>
                <span className="font-mono font-medium text-ink tabular-nums" data-context-threshold-value>
                  {thresholdDraft}%
                </span>
              </div>
              <input
                type="range"
                min={50}
                max={90}
                step={5}
                value={thresholdDraft}
                aria-label={t('contextWindow.autoCompactThreshold')}
                data-context-threshold-slider
                onChange={(e) => {
                  const val = Math.min(90, Math.max(50, Number(e.target.value)))
                  setThresholdOverride({ sessionId: sessionId ?? null, base: serverThreshold, value: val })
                }}
                onPointerUp={() => commitThreshold(thresholdDraft)}
                onTouchEnd={() => commitThreshold(thresholdDraft)}
                onKeyUp={() => commitThreshold(thresholdDraft)}
                onBlur={() => commitThreshold(thresholdDraft)}
                className="w-full accent-[var(--accent-strong)]"
              />
            </div>
          )}

          {/* Optional focus_hint for Compact / Handoff */}
          <div className="mt-2.5 flex flex-col gap-1.5 border-t border-line-soft pt-2.5">
            <Input
              value={focusHint}
              onChange={(e) => setFocusHint(e.target.value)}
              placeholder={t('contextWindow.focusHintPlaceholder')}
              aria-label={t('contextWindow.focusHintPlaceholder')}
              data-context-focus-hint
              className="h-7 text-[11.5px]"
            />
            <div className="flex items-center justify-between gap-1.5">
              {onHandoff && (
                <Button
                  size="xs"
                  variant="ghost"
                  loading={handingOff}
                  data-context-handoff-btn
                  onClick={() => void handleHandoff()}
                >
                  <ArrowRightCircle className="size-3" />
                  {t('contextWindow.handoffAction')}
                </Button>
              )}
              <Button
                size="xs"
                variant="default"
                loading={compacting}
                className="ml-auto"
                data-context-compact-confirm
                onClick={() => void handleCompact()}
              >
                <Minimize2 className="size-3" />
                {t('contextWindow.compactAction')}
              </Button>
            </div>
            </div>
            {sessionId && (
              <WorkspacePolicySection
                policy={workspacePolicy}
                loading={workspacePolicyLoading}
                error={workspacePolicyError}
              />
            )}
          </div>,
          document.body,
        )}
    </div>
  )
}
