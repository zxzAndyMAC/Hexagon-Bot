// V38-DELTA-UI-EPOCH + D32/D35/D37 ContextRingTrigger & 328px Height-Stable ContextWindowPopover.
// Primary CTA: in-place lossless New Session (`RotateContextEpoch`), 3 inherit modes, group high-watermark >=70% select,
// in-popover 3-lever policy sub-view (`EpochPolicyCard`), and shift+mod+K shortcut. Preserves 5-segment breakdown & cache/policy cards.
import { useEffect, useLayoutEffect, useMemo, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { ArrowLeft, ChevronRight, Minimize2, Sparkles, X } from 'lucide-react'
import type { AgentBackendStatus, Bot, BotId, ContextUsage, EpochInheritMode, EpochRotationScope, Group, SessionId } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import {
  DEFAULT_EPOCH_POLICY, normalizeEpochPolicyCompat, selectSessionContextEpochBucket,
  type EpochRotationPolicyCompat,
} from '@/stores/sessionEpochSlice'
import { bindingFor, formatBinding, isComposingEvent, matches } from '@/keymap'
import { useAvatarResolver } from '@/lib/useResolvedAvatar'
import { computeUpwardPopoverStyle } from '@/components/shell/popoverPosition'
import { BotAvatarWithPresence } from '@/components/ui/BotAvatarWithPresence'
import { Input } from '@/components/ui/input'
import { WorkspacePolicySection } from './WorkspacePolicySection'
import { PromptCacheSection } from './PromptCacheSection'
import { EpochPolicyCard } from './EpochPolicyCard'

const SEGMENTS = [
  { key: 'system_rules', labelKey: 'contextWindow.segSystemRules', color: 'var(--ink-2)' },
  { key: 'mcp_schemas', labelKey: 'contextWindow.segMcpSchemas', color: 'var(--accent-strong)' },
  { key: 'memory', labelKey: 'contextWindow.segMemory', color: 'var(--ink-3)' },
  { key: 'conversation', labelKey: 'contextWindow.segConversation', color: 'var(--orange)' },
  { key: 'output_reserve', labelKey: 'contextWindow.segOutputReserve', color: 'var(--line-strong)' },
] as const

const INHERIT_MODES: Array<{ id: EpochInheritMode; labelKey: string; descKey: string }> = [
  { id: 'handoff_capsule', labelKey: 'contextSegment.modeHandoff', descKey: 'contextSegment.modeHandoffDesc' },
  { id: 'memory_only', labelKey: 'contextSegment.modeMemory', descKey: 'contextSegment.modeMemoryDesc' },
  { id: 'clean_slate', labelKey: 'contextSegment.modeClean', descKey: 'contextSegment.modeCleanDesc' },
]

function summarizePolicy(policy: EpochRotationPolicyCompat, t: (k: string, opts?: Record<string, unknown>) => string): string {
  const norm = normalizeEpochPolicyCompat(policy)
  if (norm.action === 'manual_only') return t('contextSegment.policySummaryManual')
  const suffix = norm.action === 'auto_rotate' ? t('contextSegment.policySummaryAuto') : t('contextSegment.policySummaryRemind')
  if (norm.compaction_limit != null) return t('contextSegment.policySummaryCompaction', { count: norm.compaction_limit, action: suffix })
  if (norm.threshold_pct != null) return t('contextSegment.policySummaryThreshold', { pct: norm.threshold_pct, action: suffix })
  if (norm.turn_limit != null) return t('contextSegment.policySummaryTurns', { count: norm.turn_limit, action: suffix })
  return suffix
}

export function ContextRingTrigger({
  sessionId,
  workspaceKey,
  usage,
  activeGroup = null,
  activeGroupMembers = [],
  activeBackend = null,
  hideCompactButton = false,
  onCompact,
  onSetPolicy,
}: {
  sessionId?: SessionId | null
  workspaceKey?: string | null
  usage?: ContextUsage | null
  activeGroup?: Group | null
  activeGroupMembers?: Bot[]
  activeBackend?: AgentBackendStatus | null
  hideCompactButton?: boolean
  onCompact: (focusHint?: string | null) => Promise<boolean>
  onSetPolicy?: (thresholdPct: number) => Promise<boolean>
  onHandoff?: (focusHint?: string | null) => Promise<unknown>
}) {
  const { t } = useTranslation()
  const fetchWorkspaceContextPolicy = useAppStore((s) => s.fetchWorkspaceContextPolicy)
  const workspacePolicy = useAppStore((s) => (sessionId ? s.workspacePolicyBySession[sessionId] ?? null : null))
  const workspacePolicyLoading = useAppStore((s) => (sessionId ? Boolean(s.workspacePolicyLoadingBySession[sessionId]) : false))
  const workspacePolicyError = useAppStore((s) => (sessionId ? s.workspacePolicyErrorBySession[sessionId] ?? null : null))
  const contextEpochBucket = useAppStore((s) => selectSessionContextEpochBucket(s.contextEpochsBySession, sessionId))
  const globalEpochPolicy = useAppStore((s) => s.globalContextEpochPolicy)
  const contextPopoverRequestSeq = useAppStore((s) => s.contextPopoverRequestSeq)
  const refreshContextEpochs = useAppStore((s) => s.refreshContextEpochs)
  const refreshContextEpochPolicy = useAppStore((s) => s.refreshContextEpochPolicy)
  const rotateContextEpoch = useAppStore((s) => s.rotateContextEpoch)
  const setContextEpochPolicy = useAppStore((s) => s.setContextEpochPolicy)
  const directBotId = useAppStore((s) => {
    if (!sessionId) return null
    const target = s.sessions.find((x) => x.session_id === sessionId)?.target ?? s.snapshots[sessionId]?.summary.target
    return target?.kind === 'direct_bot' ? target.bot_id : null
  })

  const avatarHashes = useMemo(() => activeGroupMembers.map((m) => m.avatar?.hash), [activeGroupMembers])
  const resolveAvatar = useAvatarResolver(avatarHashes)

  const [open, setOpen] = useState(false)
  const [pinned, setPinned] = useState(false)
  const [subview, setSubview] = useState<'main' | 'policy'>('main')
  const [lockedHeight, setLockedHeight] = useState<number | null>(null)
  const [pos, setPos] = useState<CSSProperties | null>(null)
  const [compacting, setCompacting] = useState(false)
  const [rotating, setRotating] = useState(false)
  const [inheritMode, setInheritMode] = useState<EpochInheritMode>('handoff_capsule')
  const [groupScopeKind, setGroupScopeKind] = useState<'whole_room' | 'selected_bots'>('whole_room')
  const [selectedBotIds, setSelectedBotIds] = useState<BotId[]>([])
  const [focusHint, setFocusHint] = useState('')
  const serverThreshold = usage?.auto_compact_threshold_pct ?? 80
  const currentSessionKey = sessionId ?? null
  const [thresholdOverride, setThresholdOverride] = useState<{ sessionId: SessionId | null; base: number; value: number } | null>(null)
  const thresholdDraft =
    thresholdOverride && thresholdOverride.sessionId === currentSessionKey && thresholdOverride.base === serverThreshold
      ? thresholdOverride.value
      : serverThreshold
  const lastCommittedThresholdRef = useRef<number>(serverThreshold)
  const activeSessionRef = useRef<SessionId | null>(currentSessionKey)
  const commitSeqRef = useRef(0)
  const triggerRef = useRef<HTMLButtonElement | null>(null)
  const popRef = useRef<HTMLDivElement | null>(null)
  const primaryCtaRef = useRef<HTMLButtonElement | null>(null)
  const hoverTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const lastOpenReqRef = useRef(contextPopoverRequestSeq)
  const focusCtaOnOpenRef = useRef(false)

  const isGroupChat = Boolean(activeGroup && activeGroupMembers.length > 0)
  const isNativeCli = activeBackend?.kind === 'cli' || activeBackend?.kind === 'acp'
  const effectivePolicy = contextEpochBucket.policyEffective ?? globalEpochPolicy ?? DEFAULT_EPOCH_POLICY
  const defaultInheritFromPolicy: EpochInheritMode = effectivePolicy.default_inherit_mode ?? 'handoff_capsule'

  const clearHoverTimer = () => {
    if (hoverTimerRef.current) { clearTimeout(hoverTimerRef.current); hoverTimerRef.current = null }
  }
  useEffect(() => () => clearHoverTimer(), [])

  const openOnHover = () => {
    clearHoverTimer()
    if (open) return
    hoverTimerRef.current = setTimeout(() => { hoverTimerRef.current = null; setInheritMode(defaultInheritFromPolicy); setOpen(true) }, 180)
  }
  const closeOnLeave = () => {
    clearHoverTimer()
    if (pinned) return
    hoverTimerRef.current = setTimeout(() => { hoverTimerRef.current = null; setOpen(false); setSubview('main'); setLockedHeight(null) }, 160)
  }
  const closePopover = (restoreTriggerFocus = false) => {
    clearHoverTimer()
    focusCtaOnOpenRef.current = false
    setOpen(false)
    setPinned(false)
    setSubview('main')
    setLockedHeight(null)
    if (restoreTriggerFocus) triggerRef.current?.focus()
  }

  // Global shift+mod+K shortcut & store request to toggle popover and focus primary CTA (B5/R2-B2 modal/IME guards)
  useEffect(() => {
    if (!sessionId) return
    const onKey = (e: KeyboardEvent) => {
      if (e.defaultPrevented || isComposingEvent(e)) return
      if (!matches(e, bindingFor('rotateContextEpoch'))) return
      if (
        typeof document !== 'undefined' &&
        document.querySelector(
          '[data-slot="dialog-overlay"]:not([data-state="closed"]), [data-slot="alert-dialog-overlay"]:not([data-state="closed"]), [data-slot="dialog-content"], [data-slot="alert-dialog-content"], [aria-modal="true"], [data-slot="ide-drop-conflict-modal"], [data-slot="ide-trash-confirm-modal"]',
        )
      ) {
        return
      }
      e.preventDefault()
      e.stopPropagation()
      if (open) {
        closePopover(true)
        return
      }
      clearHoverTimer()
      focusCtaOnOpenRef.current = true
      setInheritMode(defaultInheritFromPolicy)
      setSubview('main')
      setOpen(true)
      setPinned(true)
    }
    window.addEventListener('keydown', onKey)
    return () => window.removeEventListener('keydown', onKey)
  }, [sessionId, open, defaultInheritFromPolicy])

  useEffect(() => {
    if (contextPopoverRequestSeq !== lastOpenReqRef.current && sessionId) {
      lastOpenReqRef.current = contextPopoverRequestSeq
      focusCtaOnOpenRef.current = true
      setInheritMode(defaultInheritFromPolicy)
      setSubview('main')
      setOpen(true)
      setPinned(true)
    }
  }, [contextPopoverRequestSeq, sessionId, defaultInheritFromPolicy])

  useLayoutEffect(() => {
    if (!open) return
    const update = () => {
      const base = computeUpwardPopoverStyle(triggerRef.current, 328)
      if (!base || !triggerRef.current || typeof window === 'undefined') { setPos(base); return }
      const rect = triggerRef.current.getBoundingClientRect()
      const w = 328
      const left = Math.max(10, Math.min(rect.right - w, window.innerWidth - w - 10))
      setPos({ ...base, width: w, left })
    }
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [open])

  useEffect(() => {
    if (!open || !pos) return
    if (focusCtaOnOpenRef.current) {
      focusCtaOnOpenRef.current = false
      requestAnimationFrame(() => primaryCtaRef.current?.focus())
    }
  }, [open, pos])

  useEffect(() => {
    if (!open || !sessionId) return
    void fetchWorkspaceContextPolicy(sessionId)
    void refreshContextEpochs(sessionId, true)
    void refreshContextEpochPolicy(sessionId)
  }, [open, sessionId, workspaceKey, fetchWorkspaceContextPolicy, refreshContextEpochs, refreshContextEpochPolicy])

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
    const onKey = (e: KeyboardEvent) => { if (e.key === 'Escape') { e.preventDefault(); closePopover(true) } }
    const onDown = (e: MouseEvent) => {
      const node = e.target as Node
      if (triggerRef.current?.contains(node) || popRef.current?.contains(node)) return
      closePopover(false)
    }
    window.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => { window.removeEventListener('keydown', onKey); document.removeEventListener('mousedown', onDown) }
  }, [open])

  const hasSample = Boolean(usage && usage.window_tokens > 0)
  const pct = hasSample ? Math.min(100, Math.max(0, Math.round((usage!.used_tokens / usage!.window_tokens) * 100))) : 0
  const strokeColor = pct >= 95 ? 'var(--red)' : pct >= 80 ? 'var(--orange)' : 'var(--ink-2)'
  const radius = 8
  const circumference = 2 * Math.PI * radius
  const dashOffset = circumference * (1 - pct / 100)
  const breakdown = usage?.breakdown ?? null

  const memberUsageById = useMemo(() => new Map(contextEpochBucket.memberUsage.map((m) => [m.bot_id, m])), [contextEpochBucket.memberUsage])
  const memberCompactionById = useMemo(() => {
    const out = new Map<BotId, number>()
    for (const item of contextEpochBucket.contextEpochs) {
      if (item.status === 'active' && typeof item.compaction_count === 'number' && item.compaction_count > 0) {
        out.set(item.bot_id, item.compaction_count)
      }
    }
    return out
  }, [contextEpochBucket.contextEpochs])
  const memberRows = useMemo(
    () => activeGroupMembers.map((m) => ({
      bot: m,
      pct: memberUsageById.get(m.bot_id)?.used_pct ?? pct,
      compactionCount: memberCompactionById.get(m.bot_id) ?? 0,
    })),
    [activeGroupMembers, memberUsageById, memberCompactionById, pct],
  )

  const handleSelectHighWatermark = () => {
    const hot = memberRows.filter((r) => r.pct >= 70).map((r) => r.bot.bot_id)
    setGroupScopeKind('selected_bots')
    setSelectedBotIds(hot.length > 0 ? hot : memberRows.slice(0, 1).map((r) => r.bot.bot_id))
  }

  const toggleMember = (botId: BotId) => {
    setGroupScopeKind('selected_bots')
    setSelectedBotIds((prev) => (prev.includes(botId) ? prev.filter((id) => id !== botId) : [...prev, botId]))
  }

  const handleRotate = async () => {
    if (!sessionId) return
    const scope: EpochRotationScope = isGroupChat
      ? groupScopeKind === 'selected_bots' && selectedBotIds.length > 0
        ? selectedBotIds.length === 1
          ? { kind: 'single_bot', bot_id: selectedBotIds[0] }
          : { kind: 'selected_bots', bot_ids: selectedBotIds }
        : { kind: 'whole_room' }
      : directBotId
        ? { kind: 'single_bot', bot_id: directBotId }
        : { kind: 'whole_room' }
    setRotating(true)
    try {
      const res = await rotateContextEpoch({
        sessionId,
        scope,
        inheritMode,
        focusHint: inheritMode === 'handoff_capsule' ? (focusHint.trim() || null) : null,
        triggerSource: 'manual_ui',
      })
      if (res) { setFocusHint(''); closePopover(false) }
    } finally { setRotating(false) }
  }

  const handleCompact = async () => {
    setCompacting(true)
    try {
      const ok = await onCompact(focusHint.trim() || null)
      if (ok) { setFocusHint(''); closePopover(false) }
    } finally { setCompacting(false) }
  }

  const openPolicySubview = () => {
    if (popRef.current) setLockedHeight(popRef.current.getBoundingClientRect().height)
    setSubview('policy')
  }

  const shortcutLabel = formatBinding(bindingFor('rotateContextEpoch'))
  const triggerTooltip = hasSample
    ? t('contextSegment.ringTooltipWithPct', { pct, shortcut: shortcutLabel })
    : `${t('contextWindow.awaitingSample')} (${shortcutLabel})`
  const activeModeMeta = INHERIT_MODES.find((m) => m.id === inheritMode) ?? INHERIT_MODES[0]
  const canSubmitRotate = !rotating && (!isGroupChat || groupScopeKind === 'whole_room' || selectedBotIds.length > 0)

  return (
    <div className="relative inline-flex items-center gap-0.5">
      <button
        ref={triggerRef}
        type="button"
        data-context-ring-trigger
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label={t('contextWindow.title')}
        title={triggerTooltip}
        onMouseEnter={openOnHover}
        onMouseLeave={closeOnLeave}
        onClick={() => {
          clearHoverTimer()
          if (open && pinned) closePopover(false)
          else { setInheritMode(defaultInheritFromPolicy); setOpen(true); setPinned(true) }
        }}
        className={[
          'hx-focus inline-flex size-[26px] cursor-pointer items-center justify-center rounded-full text-ink-2 transition-colors',
          open ? 'bg-hover-2 text-ink ring-1 ring-line-strong' : 'hover:bg-hover hover:text-ink',
        ].join(' ')}
      >
        <svg width="18" height="18" viewBox="0 0 22 22" aria-hidden="true">
          <circle cx="11" cy="11" r={radius} fill="none" stroke="var(--line-strong)" strokeWidth="2.2" />
          {hasSample && (
            <circle cx="11" cy="11" r={radius} fill="none" stroke={strokeColor} strokeWidth="2.2" strokeLinecap="round" strokeDasharray={circumference} strokeDashoffset={dashOffset} transform="rotate(-90 11 11)" />
          )}
        </svg>
      </button>

      {(!hideCompactButton || hasSample) && (
        <button
          type="button"
          data-compact-context-btn
          aria-label={t('contextWindow.compactAction')}
          title={isNativeCli ? t('contextSegment.nativeCliCompactTooltip') : t('contextWindow.compactTooltip')}
          disabled={compacting}
          onClick={() => void handleCompact()}
          className="hx-focus hidden size-[26px] cursor-pointer items-center justify-center rounded-[7px] text-ink-2 transition-colors hover:bg-hover hover:text-ink disabled:opacity-45 @[360px]:inline-flex"
        >
          <Minimize2 className="size-3.5" />
        </button>
      )}

      {open && pos && typeof document !== 'undefined' && createPortal(
        <div
          ref={popRef}
          style={{ ...pos, width: 328, ...(subview === 'policy' && lockedHeight ? { height: lockedHeight } : {}) }}
          role="dialog"
          aria-label={t('contextWindow.title')}
          data-slot="context-window-popover"
          data-popover-subview={subview}
          onMouseEnter={openOnHover}
          onMouseLeave={closeOnLeave}
          className="hx-reveal z-[80] flex max-h-[calc(100vh-24px)] w-[328px] flex-col overflow-y-auto rounded-[var(--r-panel)] bg-surface p-3.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
        >
          {subview === 'policy' ? (
            <div className="flex min-h-0 flex-1 flex-col gap-2.5" data-slot="context-policy-subview">
              <div className="flex shrink-0 items-center justify-between gap-2 border-b border-line-soft pb-2">
                <button type="button" data-popover-policy-back-btn onClick={() => setSubview('main')} className="hx-focus inline-flex cursor-pointer items-center gap-1 rounded px-1 py-0.5 text-[12px] font-medium text-ink-2 hover:bg-hover hover:text-ink">
                  <ArrowLeft className="size-3.5" /><span>{t('contextSegment.backLabel')}</span>
                </button>
                <span className="truncate text-[12px] font-semibold text-ink">{t('contextSegment.autoRulesTitle')}</span>
                <button type="button" aria-label={t('common.close')} onClick={() => closePopover(true)} className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"><X className="size-3.5" /></button>
              </div>
              <div className="min-h-0 flex-1 overflow-y-auto pr-0.5">
                <EpochPolicyCard
                  policy={effectivePolicy}
                  mode="room"
                  hasRoomOverride={contextEpochBucket.policyRoomOverride != null}
                  saving={contextEpochBucket.busy}
                  onSave={(next) => (sessionId ? setContextEpochPolicy(sessionId, next) : undefined)}
                  onRestoreGlobalDefault={() =>
                    sessionId ? setContextEpochPolicy(sessionId, globalEpochPolicy, { restoreGlobalDefault: true }) : undefined
                  }
                />
              </div>
            </div>
          ) : (
            <div className="flex flex-col gap-2.5" data-slot="context-main-subview">
              <div className="flex items-center justify-between gap-2">
                <div className="flex min-w-0 items-center gap-1.5 font-mono text-[11.5px] text-ink-2 tabular-nums">
                  <span className="shrink-0 font-sans text-[11px] font-medium text-ink-3" data-context-window-scope-label>
                    {t('contextWindow.totalWindowLabel')}
                  </span>
                  <span className="font-semibold text-ink">{hasSample ? `${pct}%` : '—'}</span>
                  {hasSample && (
                    <span className="truncate text-[11px] text-ink-3">
                      {usage!.used_tokens.toLocaleString()} / {usage!.window_tokens.toLocaleString()}
                    </span>
                  )}
                </div>
                <div className="flex shrink-0 items-center gap-1.5">
                  <button
                    type="button"
                    data-context-compact-confirm
                    disabled={compacting}
                    title={isNativeCli ? t('contextSegment.nativeCliCompactTooltip') : t('contextWindow.compactTooltip')}
                    onClick={() => void handleCompact()}
                    className="hx-focus cursor-pointer text-[11.5px] text-ink-2 hover:text-ink hover:underline disabled:opacity-45"
                  >
                    {t('contextSegment.compactInPlaceLink')}
                  </button>
                  <button type="button" aria-label={t('common.close')} onClick={() => closePopover(true)} className="cursor-pointer rounded p-0.5 text-ink-3 hover:bg-hover hover:text-ink"><X className="size-3.5" /></button>
                </div>
              </div>

              {hasSample && breakdown && (
                <div data-slot="context-breakdown-bar" className="flex h-1.5 w-full overflow-hidden rounded-full bg-canvas">
                  {SEGMENTS.map((seg) => {
                    const val = breakdown[seg.key] ?? 0
                    const wPct = usage!.window_tokens > 0 ? Math.min(100, (val / usage!.window_tokens) * 100) : 0
                    if (wPct <= 0) return null
                    return <div key={seg.key} data-context-segment={seg.key} style={{ width: `${wPct}%`, background: seg.color }} className="h-full" />
                  })}
                </div>
              )}

              {/* Primary 34px CTA: In-place lossless New Session */}
              <button
                ref={primaryCtaRef}
                type="button"
                data-context-new-session-cta
                disabled={!canSubmitRotate}
                onClick={() => void handleRotate()}
                className="hx-focus inline-flex h-[34px] w-full cursor-pointer items-center justify-center gap-1.5 rounded-[8px] bg-ink px-3 text-[12.5px] font-medium text-page transition-opacity hover:opacity-90 disabled:cursor-default disabled:opacity-45"
              >
                <Sparkles className="size-3.5 shrink-0" aria-hidden="true" />
                <span className="truncate">{t('contextSegment.newSessionCta')}</span>
              </button>

              {/* Group chat scope selector (fixed h-[136px] list for zero layout jump) */}
              {isGroupChat && (
                <div data-slot="context-group-scope" className="flex flex-col gap-1.5 border-t border-line-soft pt-2">
                  <div className="flex items-center justify-between gap-2">
                    <div role="group" aria-label={t('contextSegment.groupScopeAria')} className="flex flex-1 items-center gap-0.5 rounded-[7px] bg-inset p-0.5">
                      <button
                        type="button"
                        aria-pressed={groupScopeKind === 'whole_room'}
                        data-scope-whole-room-btn
                        onClick={() => setGroupScopeKind('whole_room')}
                        className={['hx-focus flex-1 cursor-pointer truncate rounded-[6px] px-2 py-1 text-[11px]', groupScopeKind === 'whole_room' ? 'bg-surface font-medium text-ink ring-1 ring-line-strong' : 'text-ink-2 hover:text-ink'].join(' ')}
                      >
                        {t('contextSegment.scopeWholeGroup')}
                      </button>
                      <button
                        type="button"
                        aria-pressed={groupScopeKind === 'selected_bots'}
                        data-scope-selected-bots-btn
                        onClick={() => setGroupScopeKind('selected_bots')}
                        className={['hx-focus flex-1 cursor-pointer truncate rounded-[6px] px-2 py-1 text-[11px]', groupScopeKind === 'selected_bots' ? 'bg-surface font-medium text-ink ring-1 ring-line-strong' : 'text-ink-2 hover:text-ink'].join(' ')}
                      >
                        {t('contextSegment.scopeSelectedMembers')}
                      </button>
                    </div>
                    <button type="button" data-select-high-watermark-btn onClick={handleSelectHighWatermark} className="hx-focus shrink-0 cursor-pointer text-[11px] font-medium text-accent-ink hover:underline">
                      {t('contextSegment.selectHighWatermark')}
                    </button>
                  </div>
                  <div className="h-[136px] overflow-y-auto rounded-[var(--r-sm)] bg-inset p-1 ring-1 ring-line-soft" data-slot="group-member-usage-list">
                    {memberRows.map(({ bot, pct: memberPct, compactionCount }) => {
                      const checked = groupScopeKind === 'whole_room' || selectedBotIds.includes(bot.bot_id)
                      const pctColor = memberPct >= 95 ? 'text-red-ink' : memberPct >= 80 ? 'text-orange' : 'text-ink-3'
                      return (
                        <label key={bot.bot_id} data-member-usage-row={bot.bot_id} className="flex h-8 cursor-pointer items-center gap-2 rounded-[6px] px-2 text-[12px] hover:bg-hover">
                          <input type="checkbox" checked={checked} onChange={() => toggleMember(bot.bot_id)} className="size-3.5 accent-[var(--ink)]" />
                          <div className="size-5 shrink-0 overflow-hidden rounded-full">
                            <BotAvatarWithPresence id={bot.bot_id} name={bot.display_name} colorToken={bot.color_token} customAvatar={resolveAvatar('bot', bot.bot_id, bot.avatar?.hash)} status="idle" variant="list" />
                          </div>
                          <span className="min-w-0 flex-1 truncate text-ink">{bot.display_name}</span>
                          {compactionCount > 0 && (
                            <span data-member-compaction-badge className="shrink-0 rounded bg-surface px-1 py-0.5 font-mono text-[10px] text-ink-3 tabular-nums ring-1 ring-line-soft">
                              {t('contextSegment.policyCompactionCount', { count: compactionCount })}
                            </span>
                          )}
                          <span className={`shrink-0 font-mono text-[11px] tabular-nums ${pctColor}`} data-member-usage-pct>{memberPct}%</span>
                        </label>
                      )
                    })}
                  </div>
                </div>
              )}

              {/* 3-mode inherit segmented control + fixed min-h description (zero layout jump) */}
              <div className="flex flex-col gap-1.5 border-t border-line-soft pt-2">
                <div role="group" aria-label={t('contextSegment.policyLeverInherit')} className="flex items-center gap-0.5 rounded-[7px] bg-inset p-0.5 ring-1 ring-line-soft">
                  {INHERIT_MODES.map((m) => (
                    <button
                      key={m.id}
                      type="button"
                      aria-pressed={inheritMode === m.id}
                      data-inherit-mode-btn={m.id}
                      onClick={() => setInheritMode(m.id)}
                      className={['hx-focus min-w-0 flex-1 cursor-pointer truncate rounded-[6px] px-1.5 py-1 text-[11.5px] transition-colors', inheritMode === m.id ? 'bg-surface font-medium text-ink shadow-[var(--shadow-xs)] ring-1 ring-line-strong' : 'text-ink-2 hover:text-ink'].join(' ')}
                    >
                      {t(m.labelKey)}
                    </button>
                  ))}
                </div>
                <div className="min-h-[36px] text-[11px] leading-snug text-ink-3" data-inherit-mode-desc>
                  <p>{t(activeModeMeta.descKey)}</p>
                  {inheritMode === 'clean_slate' && isNativeCli && (
                    <p className="mt-0.5 text-ink-3" data-native-cli-clean-caveat>{t('contextSegment.nativeCliCleanCaveat')}</p>
                  )}
                </div>
                <Input
                  value={focusHint}
                  onChange={(e) => setFocusHint(e.target.value)}
                  disabled={inheritMode !== 'handoff_capsule'}
                  placeholder={t('contextSegment.focusHintPlaceholder')}
                  aria-label={t('contextSegment.focusHintPlaceholder')}
                  data-context-focus-hint
                  className="h-7 text-[11.5px] disabled:opacity-45"
                />
              </div>

              <PromptCacheSection usage={usage} />

              {/* Backwards-compatible legacy threshold slider ONLY when onSetPolicy prop is passed directly */}
              {onSetPolicy && (
                <div className="flex flex-col gap-1 border-t border-line-soft pt-2">
                  <div className="flex items-center justify-between text-[11.5px]">
                    <span className="text-ink-2">{t('contextWindow.autoCompactThreshold')}</span>
                    <span className="font-mono font-medium text-ink tabular-nums" data-context-threshold-value>{thresholdDraft}%</span>
                  </div>
                  <input
                    type="range"
                    min={50}
                    max={90}
                    step={5}
                    value={thresholdDraft}
                    aria-label={t('contextWindow.autoCompactThreshold')}
                    data-context-threshold-slider
                    onChange={(e) => setThresholdOverride({ sessionId: sessionId ?? null, base: serverThreshold, value: Math.min(90, Math.max(50, Number(e.target.value))) })}
                    onPointerUp={() => commitThreshold(thresholdDraft)}
                    onTouchEnd={() => commitThreshold(thresholdDraft)}
                    onKeyUp={() => commitThreshold(thresholdDraft)}
                    onBlur={() => commitThreshold(thresholdDraft)}
                    className="w-full accent-[var(--accent-strong)]"
                  />
                </div>
              )}

              {sessionId && (
                <WorkspacePolicySection policy={workspacePolicy} loading={workspacePolicyLoading} error={workspacePolicyError} />
              )}

              {/* Bottom trigger row -> in-popover policy subview */}
              <button
                type="button"
                data-popover-open-policy-btn
                onClick={openPolicySubview}
                className="hx-focus flex w-full cursor-pointer items-center justify-between gap-2 border-t border-line-soft pt-2 text-left text-[11.5px] text-ink-2 hover:text-ink"
              >
                <span className="font-medium text-ink">{t('contextSegment.autoRulesTitle')}</span>
                <span className="flex min-w-0 items-center gap-1 text-ink-3">
                  <span className="truncate">{summarizePolicy(effectivePolicy, t)}</span>
                  <ChevronRight className="size-3.5 shrink-0" />
                </span>
              </button>
            </div>
          )}
        </div>,
        document.body,
      )}
    </div>
  )
}
