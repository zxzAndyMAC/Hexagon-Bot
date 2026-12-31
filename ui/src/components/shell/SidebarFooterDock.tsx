// P0-5 + D34 + D37 + §2.4 Ultra-Compact 1-Row 3-Control Sidebar Footer Dock (<= 280 lines).
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import { Coffee, MoreHorizontal, Zap } from 'lucide-react'
import type { KeepAwakeMode } from '@hexagon/protocol-ts'
import { useAppStore } from '@/store'
import { APP_VERSION } from '@/lib/appVersion'
import { Icon } from '@/components/Icon'
import {
  evaluateLiveRatePhase,
  formatLiveRateText,
  formatLiveTtftMs,
  ingestLiveRateSample,
  type LiveRateActiveContext,
  type LiveRateCompletionFallback,
  type LiveRateSample,
} from '@/lib/liveRateTail'
import {
  buildHonestQuotaCards,
  needsOnDemandQuotaRefresh,
  partitionQuotaWindows,
} from '@/lib/quotaWindows'
import { computeUpwardPopoverStyle } from './popoverPosition'
import { KeepAwakeMenuPortal, QuickMenuPortal, QuotaHoverCardPortal } from './SidebarFooterPopovers'

type FooterMenuKind = 'awake' | 'quick' | null

function collectStreamingTurns(st: {
  activeSessionId: string | null
  liveTurns: ReturnType<typeof useAppStore.getState>['liveTurns']
  liveTurnsBySession?: ReturnType<typeof useAppStore.getState>['liveTurnsBySession']
}) {
  const result = []
  const seen = new Set<string>()
  const primary = st.activeSessionId ? st.liveTurns[st.activeSessionId] : undefined
  if (primary && primary.status === 'streaming') {
    seen.add(`${primary.session_id}:${primary.turn_id}`)
    result.push(primary)
  }
  for (const turn of Object.values(st.liveTurns)) {
    if (!turn || turn.status !== 'streaming') continue
    const key = `${turn.session_id}:${turn.turn_id}`
    if (!seen.has(key)) {
      seen.add(key)
      result.push(turn)
    }
  }
  for (const map of Object.values(st.liveTurnsBySession ?? {})) {
    if (!map) continue
    for (const turn of Object.values(map)) {
      if (!turn || turn.status !== 'streaming') continue
      const key = `${turn.session_id}:${turn.turn_id}`
      if (!seen.has(key)) {
        seen.add(key)
        result.push(turn)
      }
    }
  }
  return result
}

function hasPendingApprovalReceipt(
  turns: ReturnType<typeof collectStreamingTurns>,
): boolean {
  return turns.some((turn) =>
    turn.tool_receipts.some(
      (r) =>
        r.payload?.kind === 'approval' &&
        r.payload.resolution == null &&
        r.status !== 'committed' &&
        r.status !== 'failed',
    ),
  )
}

function extractActiveContext(st: {
  activeRuns: ReturnType<typeof useAppStore.getState>['activeRuns']
  activeSessionId: string | null
  liveTurns: ReturnType<typeof useAppStore.getState>['liveTurns']
  liveTurnsBySession?: ReturnType<typeof useAppStore.getState>['liveTurnsBySession']
  getObservedTurnTtftByTurnId?: ReturnType<typeof useAppStore.getState>['getObservedTurnTtftByTurnId']
}): LiveRateActiveContext {
  const streamingTurns = collectStreamingTurns(st)
  const active = st.activeRuns.length > 0 || streamingTurns.length > 0
  if (!active) return { active: false, phase: null, liveTtftMs: null }
  const primaryRun =
    (st.activeSessionId ? st.activeRuns.find((r) => r.session_id === st.activeSessionId) : undefined) ??
    st.activeRuns[0]
  const primaryTurn = streamingTurns[0]
  const primaryRunTtft =
    primaryRun?.ttft_ms != null && primaryRun.ttft_ms > 0
      ? primaryRun.ttft_ms
      : primaryRun
        ? (st.getObservedTurnTtftByTurnId?.(primaryRun.turn_id) ?? null)
        : null
  const liveTtftMs =
    streamingTurns.find((t) => t.ttft_ms != null && t.ttft_ms > 0)?.ttft_ms ??
    primaryRunTtft ??
    null
  const scopedTurns = primaryRun
    ? streamingTurns.filter((t) => t.session_id === primaryRun.session_id)
    : streamingTurns
  const isWaitingApproval =
    primaryRun?.phase === 'waiting_approval' ||
    hasPendingApprovalReceipt(scopedTurns.length > 0 ? scopedTurns : streamingTurns)
  if (isWaitingApproval) {
    return {
      active: true,
      phase: 'waiting_approval',
      liveTtftMs,
    }
  }
  if (primaryRun?.phase === 'compacting') {
    return {
      active: true,
      phase: 'compacting',
      liveTtftMs,
    }
  }
  const isThinking =
    (primaryRun?.phase === 'thinking' && !(primaryTurn && primaryTurn.text.length > 0)) ||
    (primaryRun == null && Boolean(primaryTurn && primaryTurn.text.length === 0 && primaryTurn.reasoning.length > 0))
  return {
    active: true,
    phase: isThinking
      ? 'thinking'
      : primaryRun?.phase === 'tool_executing'
        ? 'tool_executing'
        : 'streaming',
    liveTtftMs,
  }
}

function extractCompletionFallback(st: ReturnType<typeof useAppStore.getState>): LiveRateCompletionFallback {
  const activeTurn = st.activeSessionId ? st.liveTurns[st.activeSessionId] : undefined
  const matchedTurn =
    activeTurn?.live_tok_per_sec != null && activeTurn.live_tok_per_sec > 0
      ? activeTurn
      : Object.values(st.liveTurns).find((turn) => turn.live_tok_per_sec != null && turn.live_tok_per_sec > 0)
  const streamingTurns = collectStreamingTurns(st)
  const primaryRun =
    (st.activeSessionId ? st.activeRuns.find((r) => r.session_id === st.activeSessionId) : undefined) ??
    st.activeRuns[0]
  const primaryRunTtft =
    primaryRun?.ttft_ms != null && primaryRun.ttft_ms > 0
      ? primaryRun.ttft_ms
      : primaryRun
        ? (st.getObservedTurnTtftByTurnId?.(primaryRun.turn_id) ?? null)
        : null
  const liveTtft =
    streamingTurns.find((t) => t.ttft_ms != null && t.ttft_ms > 0)?.ttft_ms ??
    primaryRunTtft ??
    null
  const avgTtft = st.usageReport?.kpi.avg_ttft_ms
  const fallbackTtft =
    liveTtft ??
    st.lastCompletedRate?.ttftMs ??
    (avgTtft != null && avgTtft > 0 ? avgTtft : null)

  if (matchedTurn && matchedTurn.live_tok_per_sec != null && matchedTurn.live_tok_per_sec > 0) {
    return {
      tokPerSec: matchedTurn.live_tok_per_sec,
      ttftMs: matchedTurn.ttft_ms ?? fallbackTtft,
      turnKey: `${matchedTurn.session_id}:${matchedTurn.turn_id}`,
    }
  }
  if (st.lastCompletedRate && st.lastCompletedRate.tokPerSec > 0) {
    return {
      tokPerSec: st.lastCompletedRate.tokPerSec,
      ttftMs: st.lastCompletedRate.ttftMs ?? fallbackTtft,
      turnKey: st.lastCompletedRate.turnKey,
      observedAtMs: st.lastCompletedRate.observedAtMs,
    }
  }
  return {
    tokPerSec: null,
    ttftMs: fallbackTtft,
    turnKey: null,
  }
}

export function SidebarFooterDock({ collapsed }: { collapsed: boolean }) {
  const { t } = useTranslation()
  const clientMode = useAppStore((s) => s.client.mode)
  const backends = useAppStore((s) => s.backends)
  const usageReport = useAppStore((s) => s.usageReport)
  const lastBackendModelUsageReport = useAppStore((s) => s.lastBackendModelUsageReport)
  const usageDimension = useAppStore((s) => s.usageDimension)
  const quotaWindows = useAppStore((s) => s.quotaWindows)
  const quotaRefreshing = useAppStore((s) => s.quotaRefreshing)
  const refreshQuotaWindows = useAppStore((s) => s.refreshQuotaWindows)
  const setEnginesActiveTab = useAppStore((s) => s.setEnginesActiveTab)
  const keepAwakeState = useAppStore((s) => s.keepAwakeState)
  const setKeepAwakeMode = useAppStore((s) => s.setKeepAwakeMode)
  const activeRuns = useAppStore((s) => s.activeRuns)
  const activeSessionId = useAppStore((s) => s.activeSessionId)
  const liveTurns = useAppStore((s) => s.liveTurns)
  const liveTurnsBySession = useAppStore((s) => s.liveTurnsBySession)
  const jumpToActiveRun = useAppStore((s) => s.jumpToActiveRun)
  const stopActiveRun = useAppStore((s) => s.stopActiveRun)
  const debugLoggingEnabled = useAppStore((s) => Boolean(s.debugLogStatus?.enabled))
  const upgradeStatus = useAppStore((s) => s.upgradeStatus)
  const ptyDrawerOpen = useAppStore((s) => s.ptyDrawerOpen)
  const togglePtyDrawer = useAppStore((s) => s.togglePtyDrawer)
  const sidecarOpen = useAppStore((s) => s.sidecarOpen)
  const setSettingsOpen = useAppStore((s) => s.setSettingsOpen)
  const openSettingsOnTab = useAppStore((s) => s.openSettingsOnTab)
  const setCommandPaletteOpen = useAppStore((s) => s.setCommandPaletteOpen)
  const toggleBrowserSidecar = useAppStore((s) => s.toggleBrowserSidecar)
  const setActiveView = useAppStore((s) => s.setActiveView)
  const themePref = useAppStore((s) => s.themePref)
  const setThemePref = useAppStore((s) => s.setThemePref)

  const [quotaHoverOpen, setQuotaHoverOpen] = useState(false)
  const [quotaPinned, setQuotaPinned] = useState(false)
  const [awakeTipOpen, setAwakeTipOpen] = useState(false)
  const [openMenu, setOpenMenu] = useState<FooterMenuKind>(null)
  const [langSubOpen, setLangSubOpen] = useState(false)
  const [quotaPos, setQuotaPos] = useState<CSSProperties | null>(null)
  const [awakeTipPos, setAwakeTipPos] = useState<CSSProperties | null>(null)
  const [menuPos, setMenuPos] = useState<CSSProperties | null>(null)
  const [nowMs, setNowMs] = useState(() => Date.now())
  const [rateState, setRateState] = useState<{ sample: LiveRateSample | null; nowMs: number }>(() => {
    const now = Date.now()
    const st = useAppStore.getState()
    return {
      sample: ingestLiveRateSample(null, st.usageMicroCard, extractCompletionFallback(st), now),
      nowMs: now,
    }
  })

  useEffect(() => {
    const syncFromStore = (st: ReturnType<typeof useAppStore.getState>) => {
      const now = Date.now()
      setRateState((prev) => {
        const nextSample = ingestLiveRateSample(
          prev.sample,
          st.usageMicroCard,
          extractCompletionFallback(st),
          now,
        )
        if (
          prev.sample === nextSample ||
          (prev.sample != null &&
            nextSample != null &&
            prev.sample.tokPerSec === nextSample.tokPerSec &&
            prev.sample.measurementSource === nextSample.measurementSource &&
            prev.sample.observedAtMs === nextSample.observedAtMs &&
            prev.sample.ttftMs === nextSample.ttftMs &&
            prev.sample.turnKey === nextSample.turnKey)
        ) {
          return prev
        }
        return { sample: nextSample, nowMs: now }
      })
    }
    return useAppStore.subscribe(syncFromStore)
  }, [])

  const activeContext = extractActiveContext({
    activeRuns,
    activeSessionId,
    liveTurns,
    liveTurnsBySession,
    getObservedTurnTtftByTurnId: useAppStore.getState().getObservedTurnTtftByTurnId,
  })
  const rateView = evaluateLiveRatePhase(rateState.sample, rateState.nowMs, activeContext)

  useEffect(() => {
    if (rateView.nextTransitionMs == null) return
    const id = setTimeout(() => {
      setRateState((prev) => ({ ...prev, nowMs: Date.now() }))
    }, rateView.nextTransitionMs)
    return () => clearTimeout(id)
  }, [rateState.sample?.observedAtMs, rateView.phase, rateView.nextTransitionMs])

  useEffect(() => {
    if (activeRuns.length === 0 || (!awakeTipOpen && openMenu !== 'awake')) return
    const id = setInterval(() => setNowMs(Date.now()), 1000)
    return () => clearInterval(id)
  }, [activeRuns.length, awakeTipOpen, openMenu])

  const quotaRef = useRef<HTMLButtonElement | null>(null)
  const quotaPopRef = useRef<HTMLDivElement | null>(null)
  const awakeRef = useRef<HTMLButtonElement | null>(null)
  const quickRef = useRef<HTMLButtonElement | null>(null)
  const popRef = useRef<HTMLDivElement | null>(null)
  const hoverOpenTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const hoverCloseTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null)
  const prevQuotaVisibleRef = useRef(false)

  const quotaVisible = quotaHoverOpen || quotaPinned

  // V412 §13E: On-demand quota refresh when popover opens (false -> true) and any authenticated
  // CLI card is stale_cached, awaiting_observation, or missing 5h while holding 7d (0 timers).
  useEffect(() => {
    const wasVisible = prevQuotaVisibleRef.current
    prevQuotaVisibleRef.current = quotaVisible
    if (wasVisible || !quotaVisible) return
    const st = useAppStore.getState()
    if (st.quotaRefreshing) return
    const { vendorWindows: currentVendorWindows } = partitionQuotaWindows(st.quotaWindows)
    const cards = buildHonestQuotaCards(
      st.backends,
      currentVendorWindows,
      st.usageReport,
      st.lastBackendModelUsageReport,
      st.usageDimension,
      Date.now(),
    )
    if (needsOnDemandQuotaRefresh(cards)) {
      void st.refreshQuotaWindows(null, { forceRefresh: true })
    }
  }, [quotaVisible])

  const clearQuotaTimers = () => {
    if (hoverOpenTimerRef.current) {
      clearTimeout(hoverOpenTimerRef.current)
      hoverOpenTimerRef.current = null
    }
    if (hoverCloseTimerRef.current) {
      clearTimeout(hoverCloseTimerRef.current)
      hoverCloseTimerRef.current = null
    }
  }

  useEffect(() => () => clearQuotaTimers(), [])

  const handleQuotaEnter = () => {
    if (hoverCloseTimerRef.current) {
      clearTimeout(hoverCloseTimerRef.current)
      hoverCloseTimerRef.current = null
    }
    if (quotaVisible) return
    hoverOpenTimerRef.current = setTimeout(() => {
      hoverOpenTimerRef.current = null
      setNowMs(Date.now())
      setQuotaHoverOpen(true)
    }, 180)
  }

  const handleQuotaLeave = () => {
    if (hoverOpenTimerRef.current) {
      clearTimeout(hoverOpenTimerRef.current)
      hoverOpenTimerRef.current = null
    }
    if (quotaPinned) return
    hoverCloseTimerRef.current = setTimeout(() => {
      hoverCloseTimerRef.current = null
      setQuotaHoverOpen(false)
    }, 160)
  }

  useLayoutEffect(() => {
    if (!quotaVisible) return
    const update = () => setQuotaPos(computeUpwardPopoverStyle(quotaRef.current, 320))
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [quotaVisible])

  useLayoutEffect(() => {
    if (!awakeTipOpen || openMenu === 'awake') return
    setAwakeTipPos(computeUpwardPopoverStyle(awakeRef.current, 240))
  }, [awakeTipOpen, openMenu])

  useLayoutEffect(() => {
    if (!openMenu) return
    const update = () => {
      if (openMenu === 'awake') setMenuPos(computeUpwardPopoverStyle(awakeRef.current, 244))
      else if (openMenu === 'quick') setMenuPos(computeUpwardPopoverStyle(quickRef.current, 240))
    }
    update()
    window.addEventListener('resize', update)
    return () => window.removeEventListener('resize', update)
  }, [openMenu])

  useEffect(() => {
    if (!openMenu && !quotaPinned) return
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        setOpenMenu(null)
        setLangSubOpen(false)
        setQuotaPinned(false)
        setQuotaHoverOpen(false)
      }
    }
    const onDown = (e: MouseEvent) => {
      const target = e.target as Node
      if (
        popRef.current?.contains(target) ||
        quotaPopRef.current?.contains(target) ||
        quotaRef.current?.contains(target) ||
        awakeRef.current?.contains(target) ||
        quickRef.current?.contains(target)
      ) {
        return
      }
      setOpenMenu(null)
      setLangSubOpen(false)
      if (quotaPinned) {
        setQuotaPinned(false)
        setQuotaHoverOpen(false)
      }
    }
    window.addEventListener('keydown', onKey)
    document.addEventListener('mousedown', onDown)
    return () => {
      window.removeEventListener('keydown', onKey)
      document.removeEventListener('mousedown', onDown)
    }
  }, [openMenu, quotaPinned])

  const tokPerSec = formatLiveRateText(rateView, t('sidebar.usageCardIdle'), {
    streaming: t('activeRuns.phase.streaming'),
    thinking: t('activeRuns.phase.thinking'),
    waitingApproval: t('activeRuns.phase.waiting_approval'),
    compacting: t('activeRuns.phase.compacting'),
  })
  const ttftLabel = rateView.phase !== 'idle' ? formatLiveTtftMs(rateView.ttftMs) : null
  const rateAriaTitle = ttftLabel ? `${tokPerSec} · ${t('quota.ttftShort', { ms: ttftLabel })}` : tokPerSec
  const awakeMode: KeepAwakeMode = keepAwakeState?.mode ?? 'auto_while_active'
  const awakeAutoPulse = activeRuns.length > 0 && awakeMode === 'auto_while_active'
  const awakeActive = Boolean(keepAwakeState?.active_assertion || awakeMode === 'always_on' || awakeAutoPulse)
  const formatRunElapsed = (startedAtMs: number): string => {
    const secs = Math.max(0, Math.floor((nowMs - startedAtMs) / 1000))
    return `${String(Math.floor(secs / 60)).padStart(2, '0')}:${String(secs % 60).padStart(2, '0')}`
  }
  const { vendorWindows, globalSpendWarn } = partitionQuotaWindows(quotaWindows)
  const appVersion = upgradeStatus?.current_version ?? APP_VERSION

  const toggleMenu = (kind: Exclude<FooterMenuKind, null>) => {
    setLangSubOpen(false)
    setAwakeTipOpen(false)
    setOpenMenu((cur) => (cur === kind ? null : kind))
  }

  const handleTogglePin = () => {
    clearQuotaTimers()
    setNowMs(Date.now())
    setQuotaPinned((p) => {
      const next = !p
      setQuotaHoverOpen(next)
      return next
    })
  }

  return (
    <div data-slot="sidebar-footer-dock" className="shrink-0 border-t border-line-soft p-2">
      {debugLoggingEnabled && (
        <div className={collapsed ? 'mb-1.5 flex justify-center' : 'mb-1.5'}>
          <button
            type="button"
            data-slot="debug-log-indicator"
            aria-label={t('debugLogs.activeBadgeAria')}
            title={t('debugLogs.activeBadgeTooltip')}
            onClick={() => openSettingsOnTab('diagnostics')}
            className={[
              'hx-focus hx-press inline-flex cursor-pointer items-center justify-center gap-1.5 rounded-full bg-inset text-[11px] font-medium text-ink-2 ring-1 ring-line hover:bg-hover hover:text-ink',
              collapsed ? 'size-6 p-0' : 'h-6 w-full px-2.5',
            ].join(' ')}
          >
            <span className="size-1.5 shrink-0 animate-hx-pulse rounded-full bg-orange" aria-hidden="true" />
            <Icon name="logs" size={12} />
            {!collapsed && <span className="truncate">{t('debugLogs.activeBadge')}</span>}
          </button>
        </div>
      )}

      {/* Strictly 3 Controls in 1 Compact Row (~36px) */}
      <div data-slot="sidebar-footer-controls" className={`flex items-center ${collapsed ? 'flex-col gap-1.5' : 'gap-1'}`}>
        {collapsed ? (
          <button
            ref={quotaRef}
            type="button"
            data-slot="usage-micro-card"
            data-quota-pinned={quotaPinned ? 'true' : 'false'}
            data-live-rate-phase={rateView.phase}
            data-live-rate-source={rateView.measurementSource}
            aria-label={rateAriaTitle}
            title={rateAriaTitle}
            onMouseEnter={handleQuotaEnter}
            onMouseLeave={handleQuotaLeave}
            onClick={handleTogglePin}
            className={[
              'hx-focus relative inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-sm)] transition-colors',
              quotaPinned
                ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
                : rateView.phase === 'active' || rateView.phase === 'streaming'
                  ? 'text-ink hover:bg-hover'
                  : 'text-ink-3 hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            <Zap className="size-3.5" />
            <span
              data-slot="usage-micro-card-dot"
              className={`absolute right-1 bottom-1 size-1.5 rounded-full ${globalSpendWarn ? 'bg-orange' : 'bg-ink-3'}`}
            />
          </button>
        ) : (
          <button
            ref={quotaRef}
            type="button"
            data-slot="usage-micro-card"
            data-quota-pinned={quotaPinned ? 'true' : 'false'}
            data-live-rate-phase={rateView.phase}
            data-live-rate-source={rateView.measurementSource}
            title={rateAriaTitle}
            onMouseEnter={handleQuotaEnter}
            onMouseLeave={handleQuotaLeave}
            onClick={handleTogglePin}
            className={[
              'hx-focus flex h-7 min-w-0 flex-1 cursor-pointer items-center justify-between gap-1.5 rounded-[var(--r-sm)] px-2 text-left text-[11px] transition-colors',
              quotaPinned
                ? 'bg-hover-2 text-ink ring-1 ring-line-strong'
                : 'bg-inset text-ink ring-1 ring-line-soft hover:bg-hover',
            ].join(' ')}
          >
            <span className="flex min-w-0 items-baseline gap-1.5 truncate">
              <span
                data-live-rate-value
                className={`truncate font-mono tabular-nums ${rateView.phase === 'active' || rateView.phase === 'streaming' ? 'font-medium text-ink' : 'font-normal text-ink-3'}`}
              >
                {tokPerSec}
              </span>
              {ttftLabel && (
                <span data-live-rate-ttft className="shrink-0 font-mono text-[10px] tabular-nums text-ink-3">
                  {ttftLabel}
                </span>
              )}
            </span>
            <span
              data-slot="usage-micro-card-dot"
              className={`size-1.5 shrink-0 rounded-full ${globalSpendWarn ? 'bg-orange' : 'bg-ink-3'}`}
            />
          </button>
        )}

        <button
          ref={awakeRef}
          type="button"
          data-keep-awake-btn
          aria-label={t('keepAwake.title')}
          aria-haspopup="menu"
          aria-expanded={openMenu === 'awake'}
          onMouseEnter={() => setAwakeTipOpen(true)}
          onMouseLeave={() => setAwakeTipOpen(false)}
          onFocus={() => setAwakeTipOpen(true)}
          onBlur={() => setAwakeTipOpen(false)}
          onClick={() => toggleMenu('awake')}
          className={[
            'hx-focus relative inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-sm)] transition-colors',
            awakeActive ? 'bg-hover-2 text-ink ring-1 ring-line-strong' : 'text-ink-3 hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          <Coffee className="size-3.5" />
          {awakeMode === 'always_on' ? (
            <span
              data-keep-awake-always-badge
              aria-hidden="true"
              className="absolute -right-0.5 -bottom-0.5 grid size-3.5 place-items-center rounded-full bg-ink font-mono text-[8px] font-bold text-page"
            >
              A
            </span>
          ) : awakeAutoPulse ? (
            <span
              data-keep-awake-active-pulse
              aria-hidden="true"
              className="absolute right-1 bottom-1 size-[5px] animate-hx-pulse rounded-full bg-ink"
            />
          ) : awakeActive ? (
            <span aria-hidden="true" className="absolute right-1 bottom-1 size-[5px] rounded-full bg-ink" />
          ) : null}
        </button>

        <button
          ref={quickRef}
          type="button"
          data-quick-menu-btn
          aria-label={t('sidebar.quickMenu')}
          aria-haspopup="menu"
          aria-expanded={openMenu === 'quick'}
          title={t('sidebar.quickMenu')}
          onClick={() => toggleMenu('quick')}
          className={[
            'hx-focus inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-[var(--r-sm)] text-ink-2 transition-colors',
            openMenu === 'quick' ? 'bg-hover-2 text-ink ring-1 ring-line-strong' : 'hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          <MoreHorizontal className="size-4" />
        </button>
      </div>

      <QuotaHoverCardPortal
        visible={quotaVisible}
        pos={quotaPos}
        popRef={quotaPopRef}
        tokPerSec={tokPerSec}
        liveRatePhase={rateView.phase}
        liveTtftMs={rateView.ttftMs}
        quotaPinned={quotaPinned}
        clientMode={clientMode}
        backends={backends}
        usageReport={usageReport}
        lastBackendModelUsageReport={lastBackendModelUsageReport}
        usageDimension={usageDimension}
        vendorWindows={vendorWindows}
        globalSpendWarn={globalSpendWarn}
        quotaRefreshing={quotaRefreshing}
        nowMs={nowMs}
        onRefreshQuota={() => {
          setNowMs(Date.now())
          void refreshQuotaWindows(null, { forceRefresh: true })
        }}
        onOpenEngines={() => {
          setQuotaPinned(false)
          setQuotaHoverOpen(false)
          setEnginesActiveTab('engines')
          setActiveView('usage')
        }}
        onEnter={handleQuotaEnter}
        onLeave={handleQuotaLeave}
        onTogglePin={() => setQuotaPinned((p) => !p)}
        onOpenUsage={() => {
          setQuotaPinned(false)
          setQuotaHoverOpen(false)
          setActiveView('usage')
        }}
        onOpenGeneralSettings={() => {
          setQuotaPinned(false)
          setQuotaHoverOpen(false)
          openSettingsOnTab('general')
        }}
      />

      {awakeTipOpen &&
        openMenu !== 'awake' &&
        awakeTipPos &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            role="tooltip"
            style={awakeTipPos}
            data-slot="keep-awake-tooltip"
            className="hx-reveal pointer-events-none z-[75] rounded-[var(--r-card)] bg-surface p-2.5 text-[11px] leading-relaxed text-ink-2 shadow-[var(--shadow-overlay)] ring-1 ring-line"
          >
            <div className="font-medium text-ink">
              {t('keepAwake.title')} ·{' '}
              {awakeMode === 'always_on'
                ? t('keepAwake.modeAlways')
                : awakeMode === 'off'
                  ? t('keepAwake.modeOff')
                  : t('keepAwake.modeAuto')}
            </div>
            <div className="mt-0.5 text-ink-3">{t('keepAwake.tooltipNote')}</div>
            {activeRuns.length > 0 && (
              <div className="mt-2 flex flex-col gap-1 border-t border-line-soft pt-1.5" data-keep-awake-tip-runs>
                {activeRuns.slice(0, 3).map((run) => {
                  const tool =
                    run.phase === 'waiting_approval'
                      ? t('activeRuns.phase.waiting_approval')
                      : (run.current_tool_name ?? t(`activeRuns.phase.${run.phase}`))
                  return (
                    <div
                      key={`${run.session_id}:${run.turn_id}`}
                      className="flex items-center justify-between gap-1.5 text-[10.5px] text-ink-2"
                    >
                      <span className="min-w-0 truncate">
                        {run.session_title} · {tool}
                      </span>
                      <span className="shrink-0 font-mono text-ink-3 tabular-nums">
                        {formatRunElapsed(run.started_at_ms)}
                      </span>
                    </div>
                  )
                })}
                <div className="pt-0.5 text-[10.5px] font-medium text-ink">
                  {t('keepAwake.keepingAliveCount', { count: activeRuns.length })}
                </div>
              </div>
            )}
          </div>,
          document.body,
        )}

      <KeepAwakeMenuPortal
        open={openMenu === 'awake'}
        pos={menuPos}
        popRef={popRef}
        awakeMode={awakeMode}
        activeRuns={activeRuns}
        nowMs={nowMs}
        onJumpToRun={(run) => {
          setOpenMenu(null)
          void jumpToActiveRun(run)
        }}
        onStopRun={(sid) => {
          void stopActiveRun(sid)
        }}
        onSelect={(mode) => {
          void setKeepAwakeMode(mode)
          setOpenMenu(null)
        }}
      />

      <QuickMenuPortal
        open={openMenu === 'quick'}
        pos={menuPos}
        popRef={popRef}
        sidecarOpen={sidecarOpen}
        ptyDrawerOpen={ptyDrawerOpen}
        themePref={themePref}
        langSubOpen={langSubOpen}
        appVersion={appVersion}
        onToggleLangSub={() => setLangSubOpen((v) => !v)}
        onToggleWorkbench={() => {
          setOpenMenu(null)
          toggleBrowserSidecar()
        }}
        onTogglePty={() => {
          setOpenMenu(null)
          togglePtyDrawer()
        }}
        onOpenPalette={() => {
          setOpenMenu(null)
          setCommandPaletteOpen(true)
        }}
        onSelectTheme={(pref) => setThemePref(pref)}
        onOpenSettings={() => {
          setOpenMenu(null)
          setSettingsOpen(true)
        }}
        onOpenDiagnostics={() => {
          setOpenMenu(null)
          openSettingsOnTab('diagnostics')
        }}
        onClose={() => {
          setOpenMenu(null)
          setLangSubOpen(false)
        }}
      />
    </div>
  )
}
