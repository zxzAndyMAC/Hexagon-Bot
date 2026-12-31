// Extracted viewport-clamped createPortal popovers for SidebarFooterDock (P0-5 / D37 / D40).
import { useRef, useState, type CSSProperties, type KeyboardEvent, type RefObject } from 'react'
import { createPortal } from 'react-dom'
import { useTranslation } from 'react-i18next'
import {
  ArrowUpRight, Check, Globe, Languages, Monitor, Moon, Pin, PinOff,
  RefreshCw, Settings, ShieldAlert, Square, Sun, Terminal,
} from 'lucide-react'
import type {
  ActiveRunEntry, AgentBackendStatus, KeepAwakeMode, QuotaWindow,
  SessionId, UsageAttributionDimension, UsageReport,
} from '@hexagon/protocol-ts'
import { bindingFor } from '@/keymap'
import { LOCALE_LABELS, SUPPORTED, setLang, type Locale } from '@/i18n'
import { iconKeyForBackendStatus } from '@/providerIcons'
import { Icon } from '@/components/Icon'
import { ProviderIcon } from '@/components/ProviderIcon'
import { ShortcutKbd } from '@/components/ui/kbd'
import { formatWindowDuration } from '@/components/engines/enginesHelpers'
import { formatLiveTtftMs, type LiveRatePhase } from '@/lib/liveRateTail'
import {
  buildHonestQuotaCards, classifyLocalSpendStage, formatBurnRateEta,
  formatHonestPaygText, formatObservedAge, formatQuotaResetCountdown,
  formatQuotaResetUtc, isQuotaWindowStale, localSpendStageLabelKey,
} from '@/lib/quotaWindows'

export function QuotaHoverCardPortal({
  visible, pos, popRef, tokPerSec, liveRatePhase = 'active', liveTtftMs = null,
  quotaPinned, clientMode, backends, usageReport, lastBackendModelUsageReport,
  usageDimension, vendorWindows, globalSpendWarn, quotaRefreshing, nowMs,
  onRefreshQuota, onOpenEngines, onEnter, onLeave, onTogglePin, onOpenUsage,
  onOpenGeneralSettings,
}: {
  visible: boolean
  pos: CSSProperties | null
  popRef: RefObject<HTMLDivElement | null>
  tokPerSec: string
  liveRatePhase?: LiveRatePhase
  liveTtftMs?: number | null
  quotaPinned: boolean
  clientMode: string
  backends: AgentBackendStatus[]
  usageReport?: UsageReport | null
  lastBackendModelUsageReport?: UsageReport | null
  usageDimension?: UsageAttributionDimension
  vendorWindows: QuotaWindow[]
  globalSpendWarn: QuotaWindow | null
  quotaRefreshing?: boolean
  nowMs?: number
  onRefreshQuota?: () => void
  onOpenEngines?: () => void
  onEnter: () => void
  onLeave: () => void
  onTogglePin: () => void
  onOpenUsage: () => void
  onOpenGeneralSettings: () => void
}) {
  const { t } = useTranslation()
  const [fallbackNowMs] = useState(() => Date.now())
  if (!visible || !pos || typeof document === 'undefined') return null

  const effectiveNowMs = nowMs ?? fallbackNowMs
  const quotaBarTone = (pct: number) => (pct <= 10 ? 'bg-red' : pct <= 20 ? 'bg-orange' : 'bg-ink/70')
  const globalSpendStage = globalSpendWarn ? classifyLocalSpendStage(globalSpendWarn.window_id) : null
  const globalSpendReset =
    globalSpendWarn?.reset_at_ms != null ? formatQuotaResetUtc(globalSpendWarn.reset_at_ms) : ''
  const honestCards = buildHonestQuotaCards(
    backends,
    vendorWindows,
    usageReport ?? null,
    lastBackendModelUsageReport ?? null,
    usageDimension,
    effectiveNowMs,
  )
  const ttftLabel = liveRatePhase !== 'idle' ? formatLiveTtftMs(liveTtftMs) : null

  return createPortal(
    <div
      ref={popRef}
      style={pos}
      data-slot="quota-hover-card"
      data-live-rate-phase={liveRatePhase}
      onMouseEnter={onEnter}
      onMouseLeave={onLeave}
      className="hx-reveal z-[75] max-h-[calc(100vh-24px)] overflow-y-auto rounded-[var(--r-panel)] bg-surface p-3.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
    >
      <div className="mb-2.5 flex items-center justify-between gap-2">
        <div className="flex min-w-0 items-baseline gap-1.5">
          <span
            data-quota-hover-rate
            className={`font-mono text-[13px] font-semibold tabular-nums ${liveRatePhase === 'active' || liveRatePhase === 'streaming' ? 'text-ink' : 'text-ink-3'}`}
          >
            {tokPerSec}
          </span>
          {ttftLabel && (
            <span data-quota-hover-ttft className="font-mono text-[10.5px] tabular-nums text-ink-3">
              {t('quota.ttftShort', { ms: ttftLabel })}
            </span>
          )}
        </div>
        <div className="flex items-center gap-1.5">
          {onRefreshQuota && (
            <button
              type="button"
              data-quota-hover-refresh-btn
              aria-label={t('common.refresh')}
              title={t('common.refresh')}
              onClick={onRefreshQuota}
              className="hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded-[6px] text-ink-3 transition-colors hover:bg-hover hover:text-ink"
            >
              <RefreshCw className={`size-3 ${quotaRefreshing ? 'animate-[hx-spin_0.8s_linear_infinite]' : ''}`} />
            </button>
          )}
          <button
            type="button"
            data-quota-pin-btn
            aria-pressed={quotaPinned}
            aria-label={quotaPinned ? t('projects.unpin') : t('projects.pin')}
            title={quotaPinned ? t('projects.unpin') : t('projects.pin')}
            onClick={onTogglePin}
            className={[
              'hx-focus inline-flex size-6 cursor-pointer items-center justify-center rounded-[6px] transition-colors',
              quotaPinned ? 'bg-hover-2 text-ink' : 'text-ink-3 hover:bg-hover hover:text-ink',
            ].join(' ')}
          >
            {quotaPinned ? <PinOff className="size-3" /> : <Pin className="size-3" />}
          </button>
          <button
            type="button"
            onClick={onOpenUsage}
            className="cursor-pointer text-[11px] font-medium text-accent-ink hover:underline"
          >
            {t('quota.viewDashboard')} →
          </button>
        </div>
      </div>

      {vendorWindows.length === 0 && honestCards.length === 0 && (
        <div
          data-quota-empty-honest
          className="mb-2 rounded-[var(--r-sm)] bg-inset px-3 py-2.5 text-[11.5px] leading-relaxed text-ink-2 ring-1 ring-line-soft"
        >
          {clientMode === 'tauri' ? t('quota.noAuthoritativeSamples') : t('quota.noSamplesYet')}
        </div>
      )}

      {honestCards.length > 0 && (
        <div className="flex flex-col gap-2">
          {honestCards.map((card) => (
            <div
              key={card.backendId}
              data-quota-hover-row={card.backendId}
              data-quota-state={card.state}
              className="rounded-[var(--r-sm)] bg-inset p-2.5"
            >
              <div className="mb-1 flex items-center justify-between gap-2 text-[11.5px]">
                <span className="flex min-w-0 items-center gap-1.5 font-medium text-ink">
                  <ProviderIcon
                    iconKey={iconKeyForBackendStatus(card.backend ?? { backend_id: card.backendId })}
                    size={16}
                  />
                  <span className="truncate">{card.displayName}</span>
                </span>
                {card.state === 'verified_live' ? (
                  <span className="shrink-0 text-[10px] text-ink-3">
                    {t(`quota.trust.${card.windows[0]?.trust_tier ?? 'authoritative'}`)}
                  </span>
                ) : card.state === 'stale_cached' ? (
                  <span data-quota-stale-badge className="shrink-0 text-[10px] text-ink-3">
                    {t('quota.staleBadge')}
                  </span>
                ) : card.state === 'payg' ? (
                  <span className="shrink-0 text-[10px] text-ink-3">{t('quota.paygBadge')}</span>
                ) : card.state === 'awaiting_observation' ||
                  card.state === 'opt_in_status_line' ||
                  card.state === 'unsupported_local' ? (
                  <span className="size-1.5 shrink-0 rounded-full bg-green" aria-hidden="true" />
                ) : (
                  <span className="size-1.5 shrink-0 rounded-full ring-1 ring-ink-3" aria-hidden="true" />
                )}
              </div>

              {(card.state === 'verified_live' || card.state === 'stale_cached') &&
                card.windows.map((w) => {
                  const pct =
                    w.remaining_bps != null ? Math.max(0, Math.min(100, Math.round(w.remaining_bps / 100))) : null
                  if (pct == null) return null
                  const prefix = w.trust_tier === 'estimated' ? '~' : ''
                  const durationLabel = formatWindowDuration(w)
                  const stale = isQuotaWindowStale(w, effectiveNowMs)
                  const burnEta = formatBurnRateEta(w.burn_rate_eta_s)
                  return (
                    <div
                      key={`${card.backendId}:${w.window_id}`}
                      data-quota-window-row={w.window_id}
                      data-quota-window-stale={stale ? 'true' : 'false'}
                      className="mt-1.5 first:mt-0"
                    >
                      <div className="mb-1 flex items-center justify-between text-[10.5px] text-ink-2">
                        <span className="flex items-center gap-1 font-mono text-ink-3">
                          <span data-quota-window-duration>{durationLabel}</span>
                          {stale && (
                            <span
                              data-quota-window-stale-badge
                              className="rounded-[4px] bg-surface px-1 py-0.5 font-sans text-[9.5px] text-ink-3 ring-1 ring-line-soft"
                            >
                              {t('quota.staleBadge')}
                            </span>
                          )}
                        </span>
                        <span className="font-mono tabular-nums text-ink">
                          {prefix}
                          {pct}%
                          {w.reset_at_ms != null && (
                            <span className="ml-1 text-[10px] text-ink-3">
                              {formatQuotaResetCountdown(w.reset_at_ms, effectiveNowMs)}
                            </span>
                          )}
                        </span>
                      </div>
                      <div
                        role="progressbar"
                        aria-valuenow={pct}
                        aria-valuemin={0}
                        aria-valuemax={100}
                        aria-label={`${card.displayName} ${durationLabel}`}
                        className="h-[3px] w-full overflow-hidden rounded-full bg-hover-2"
                      >
                        <div
                          className={`h-full rounded-full ${quotaBarTone(pct)} ${stale ? 'opacity-65' : ''}`}
                          style={{ width: `${pct}%` }}
                        />
                      </div>
                      {(stale || burnEta) && (
                        <div className="mt-1 flex flex-wrap items-center justify-between gap-1 text-[9.5px] text-ink-3">
                          {stale && (
                            <span data-quota-observed-at className="font-mono tabular-nums">
                              {t('quota.observedAgo', { age: formatObservedAge(w.observed_at_ms, effectiveNowMs) })}
                            </span>
                          )}
                          {burnEta && (
                            <span data-quota-burn-rate-eta className="ml-auto font-mono tabular-nums">
                              {t('quota.burnRateEta', { eta: burnEta })}
                            </span>
                          )}
                        </div>
                      )}
                    </div>
                  )
                })}

              {card.state === 'payg' && (
                <div className="text-[11px] text-ink-2">{formatHonestPaygText(card, t)}</div>
              )}

              {card.state === 'awaiting_observation' && (
                <div className="mt-1 flex items-center justify-between gap-2 text-[10.5px] text-ink-3" data-quota-awaiting-observation>
                  <span>{t('quota.awaitingTelemetryHint')}</span>
                  {onRefreshQuota && (
                    <button
                      type="button"
                      data-quota-awaiting-refresh
                      onClick={onRefreshQuota}
                      className="shrink-0 cursor-pointer font-medium text-accent-ink hover:underline"
                    >
                      {t('common.refresh')}
                    </button>
                  )}
                </div>
              )}

              {card.state === 'opt_in_status_line' && (
                <div className="mt-1 text-[10.5px] leading-snug text-ink-3" data-quota-claude-statusline-hint>
                  {t('quota.claudeStatusLineHint')}
                </div>
              )}

              {card.state === 'unsupported_local' && (
                <div className="mt-1 flex flex-col gap-1" data-quota-unsupported-local>
                  <div className="text-[10.5px] text-ink-3">
                    {card.hintKind === 'local_usage_only'
                      ? t('quota.localUsageOnlyHint')
                      : t('quota.cliQueryUnsupportedHint')}
                  </div>
                </div>
              )}

              {card.state === 'unknown' && (
                <div className="mt-1 flex flex-col gap-1.5">
                  <div className="h-[3px] w-full rounded-full bg-line-soft" aria-hidden="true" />
                  <div className="flex items-center justify-between gap-2 text-[10.5px] text-ink-3">
                    <span className="truncate">
                      {card.signedOut ? t('quota.signedOutHint') : t('quota.apiUnavailableHint')}
                    </span>
                    {card.signedOut && onOpenEngines && (
                      <button
                        type="button"
                        data-quota-sign-in-link
                        onClick={onOpenEngines}
                        className="shrink-0 cursor-pointer font-medium text-accent-ink hover:underline"
                      >
                        {t('quota.signInLink')}
                      </button>
                    )}
                  </div>
                </div>
              )}
            </div>
          ))}
        </div>
      )}

      {globalSpendWarn && globalSpendStage && (
        <div
          data-slot="global-spend-soft-warn"
          data-spend-stage={globalSpendStage}
          className="mt-2.5 rounded-[var(--r-sm)] border-l-2 border-l-[var(--orange)] bg-inset px-3 py-2 text-[12px] text-ink-2 ring-1 ring-line-soft"
        >
          <div className="flex items-start justify-between gap-2">
            <span className="flex min-w-0 items-center gap-1.5 text-[11.5px] font-semibold text-ink">
              <ShieldAlert className="size-3.5 shrink-0 text-orange-ink" aria-hidden="true" />
              <span className="truncate">{t('quota.localSpendWarnTitle')}</span>
            </span>
            <span className="inline-flex shrink-0 items-center gap-1 rounded-full bg-surface px-1.5 py-0.5 text-[10px] font-medium text-ink-2 ring-1 ring-line-soft">
              <span className="size-1.5 rounded-full bg-orange" aria-hidden="true" />
              {t(localSpendStageLabelKey(globalSpendStage))}
            </span>
          </div>
          <p className="mt-1 text-[11px] leading-snug text-ink-2">{t('quota.localSpendWarnDesc')}</p>
          <div className="mt-1.5 flex flex-wrap items-center justify-between gap-1.5 text-[10.5px] text-ink-3">
            <span>{t('quota.trust.local_ledger')}</span>
            {globalSpendReset && (
              <span className="font-mono tabular-nums">
                {t('quota.localSpendResetAt', { time: globalSpendReset })}
              </span>
            )}
            <button
              type="button"
              data-adjust-spend-guardrail
              onClick={onOpenGeneralSettings}
              className="ml-auto cursor-pointer font-medium text-accent-ink hover:underline"
            >
              {t('quota.adjustGuardrail')} →
            </button>
          </div>
        </div>
      )}
    </div>,
    document.body,
  )
}

export function KeepAwakeMenuPortal({
  open,
  pos,
  popRef,
  awakeMode,
  activeRuns = [],
  nowMs = 0,
  onJumpToRun,
  onStopRun,
  onSelect,
}: {
  open: boolean
  pos: CSSProperties | null
  popRef: RefObject<HTMLDivElement | null>
  awakeMode: KeepAwakeMode
  activeRuns?: ActiveRunEntry[]
  nowMs?: number
  onJumpToRun?: (run: ActiveRunEntry) => void
  onStopRun?: (sessionId: SessionId) => void
  onSelect: (mode: KeepAwakeMode) => void
}) {
  const { t } = useTranslation()
  if (!open || !pos || typeof document === 'undefined') return null

  const formatElapsed = (startedAtMs: number): string => {
    const refMs = nowMs > 0 ? nowMs : startedAtMs
    const secs = Math.max(0, Math.floor((refMs - startedAtMs) / 1000))
    return `${String(Math.floor(secs / 60)).padStart(2, '0')}:${String(secs % 60).padStart(2, '0')}`
  }

  return createPortal(
    <div
      ref={popRef}
      style={pos}
      role="menu"
      data-slot="keep-awake-popover"
      className="hx-reveal z-[75] rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
    >
      <div className="px-2 py-1 text-[10.5px] font-semibold text-ink-3">{t('keepAwake.title')}</div>
      {(
        [
          { mode: 'auto_while_active', labelKey: 'keepAwake.modeAuto', descKey: 'keepAwake.descAuto' },
          { mode: 'always_on', labelKey: 'keepAwake.modeAlways', descKey: 'keepAwake.descAlways' },
          { mode: 'off', labelKey: 'keepAwake.modeOff', descKey: 'keepAwake.descOff' },
        ] as { mode: KeepAwakeMode; labelKey: string; descKey: string }[]
      ).map((opt) => (
        <button
          key={opt.mode}
          type="button"
          role="menuitemradio"
          aria-checked={awakeMode === opt.mode}
          data-keep-awake-option={opt.mode}
          onClick={() => onSelect(opt.mode)}
          className={[
            'flex w-full cursor-pointer items-start justify-between gap-2 rounded-[7px] px-2 py-1.5 text-left transition-colors',
            awakeMode === opt.mode ? 'bg-hover-2 text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
          ].join(' ')}
        >
          <div className="min-w-0">
            <div className="text-[12px] font-medium">{t(opt.labelKey)}</div>
            <div className="text-[10.5px] text-ink-3">{t(opt.descKey)}</div>
          </div>
          {awakeMode === opt.mode && <Check className="mt-0.5 size-3.5 shrink-0 text-ink" />}
        </button>
      ))}
      {activeRuns.length > 0 && (
        <div className="mt-1.5 border-t border-line-soft pt-1.5" data-keep-awake-active-runs>
          <div className="flex flex-col gap-0.5">
            {activeRuns.slice(0, 3).map((run) => {
              const tool =
                run.phase === 'waiting_approval'
                  ? t('activeRuns.phase.waiting_approval')
                  : (run.current_tool_name ?? t(`activeRuns.phase.${run.phase}`))
              return (
                <div
                  key={`${run.session_id}:${run.turn_id}`}
                  data-keep-awake-run-row={run.session_id}
                  className="flex items-center justify-between gap-1 rounded-[6px] px-1.5 py-1 text-[11px] hover:bg-hover"
                >
                  <button
                    type="button"
                    data-keep-awake-run-jump={run.session_id}
                    onClick={() => onJumpToRun?.(run)}
                    title={`${run.session_title} · ${tool}`}
                    className="hx-focus flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left"
                  >
                    <span className="size-1.5 shrink-0 animate-hx-pulse rounded-full bg-accent-strong" aria-hidden="true" />
                    <span className="min-w-0 truncate text-ink">{run.session_title}</span>
                    <span className="shrink-0 font-mono text-[10px] text-ink-3">· {tool}</span>
                  </button>
                  <span className="shrink-0 font-mono text-[10px] text-ink-3 tabular-nums">
                    {formatElapsed(run.started_at_ms)}
                  </span>
                  <button
                    type="button"
                    data-keep-awake-run-open={run.session_id}
                    aria-label={t('activeRuns.locateMessage')}
                    title={t('activeRuns.locateMessage')}
                    onClick={() => onJumpToRun?.(run)}
                    className="hx-focus inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover-2 hover:text-ink"
                  >
                    <ArrowUpRight className="size-3" />
                  </button>
                  <button
                    type="button"
                    data-keep-awake-run-stop={run.session_id}
                    aria-label={t('activeRuns.cancelRun')}
                    title={t('activeRuns.cancelRun')}
                    onClick={() => onStopRun?.(run.session_id)}
                    className="hx-focus inline-flex size-5 shrink-0 cursor-pointer items-center justify-center rounded text-ink-3 hover:bg-hover-2 hover:text-red-ink"
                  >
                    <Square className="size-2.5 fill-current" />
                  </button>
                </div>
              )
            })}
          </div>
          <div
            data-keep-awake-summary
            className="mt-1 truncate px-2 py-0.5 text-[10.5px] font-medium text-ink-2"
            title={t('keepAwake.keepingAliveCount', { count: activeRuns.length })}
          >
            {t('keepAwake.keepingAliveCount', { count: activeRuns.length })}
          </div>
        </div>
      )}
    </div>,
    document.body,
  )
}

const QUICK_THEME_OPTIONS: { id: 'light' | 'dark' | 'system'; labelKey: string; IconComp: typeof Sun }[] = [
  { id: 'light', labelKey: 'theme.light', IconComp: Sun },
  { id: 'dark', labelKey: 'theme.dark', IconComp: Moon },
  { id: 'system', labelKey: 'theme.system', IconComp: Monitor },
]

export function QuickMenuPortal({
  open, pos, popRef, sidecarOpen, ptyDrawerOpen, themePref, langSubOpen, appVersion,
  onToggleLangSub, onToggleWorkbench, onTogglePty, onOpenPalette, onSelectTheme,
  onOpenSettings, onOpenDiagnostics, onClose,
}: {
  open: boolean
  pos: CSSProperties | null
  popRef: RefObject<HTMLDivElement | null>
  sidecarOpen: boolean
  ptyDrawerOpen: boolean
  themePref: string
  langSubOpen: boolean
  appVersion: string
  onToggleLangSub: () => void
  onToggleWorkbench: () => void
  onTogglePty: () => void
  onOpenPalette: () => void
  onSelectTheme: (pref: 'light' | 'dark' | 'system') => void
  onOpenSettings: () => void
  onOpenDiagnostics: () => void
  onClose: () => void
}) {
  const { t, i18n } = useTranslation()
  const themeBtnRefs = useRef<Array<HTMLButtonElement | null>>([])
  if (!open || !pos || typeof document === 'undefined') return null

  const normalizedTheme: 'light' | 'dark' | 'system' =
    themePref === 'light' ? 'light' : themePref === 'dark' || themePref === 'night' ? 'dark' : 'system'

  const handleThemeKeyDown = (idx: number, id: 'light' | 'dark' | 'system', e: KeyboardEvent) => {
    if (e.key === 'ArrowRight' || e.key === 'ArrowDown') {
      e.preventDefault()
      const next = (idx + 1) % QUICK_THEME_OPTIONS.length
      onSelectTheme(QUICK_THEME_OPTIONS[next].id)
      themeBtnRefs.current[next]?.focus()
    } else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') {
      e.preventDefault()
      const prev = (idx + QUICK_THEME_OPTIONS.length - 1) % QUICK_THEME_OPTIONS.length
      onSelectTheme(QUICK_THEME_OPTIONS[prev].id)
      themeBtnRefs.current[prev]?.focus()
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault()
      onSelectTheme(id)
    }
  }

  return createPortal(
    <div
      ref={popRef}
      style={pos}
      role="menu"
      data-slot="sidebar-quick-menu"
      className="hx-reveal z-[75] rounded-[var(--r-card)] bg-surface p-1.5 shadow-[var(--shadow-overlay)] ring-1 ring-line"
    >
      <button
        type="button"
        role="menuitem"
        onClick={onToggleWorkbench}
        className={[
          'flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[12px]',
          sidecarOpen ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
        ].join(' ')}
      >
        <span className="flex items-center gap-2">
          <Globe className="size-3.5 text-ink-3" />
          {t('workbench.toggleRight')}
        </span>
        <ShortcutKbd binding={bindingFor('toggleBrowserSidecar')} />
      </button>

      <button
        type="button"
        role="menuitem"
        data-toggle-pty-btn
        onClick={onTogglePty}
        className={[
          'flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[12px]',
          ptyDrawerOpen ? 'bg-hover-2 font-medium text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
        ].join(' ')}
      >
        <span className="flex items-center gap-2">
          <Terminal className="size-3.5 text-ink-3" />
          {t('pty.openButton')}
        </span>
      </button>

      <button
        type="button"
        role="menuitem"
        onClick={onOpenPalette}
        className="flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
      >
        <span className="flex items-center gap-2">
          <Icon name="search" size={13} />
          {t('sidebar.commandPalette')}
        </span>
        <ShortcutKbd binding={bindingFor('commandPalette')} />
      </button>

      <div className="my-1 border-t border-line-soft" />

      <div
        data-slot="quick-menu-theme-row"
        className="flex h-8 items-center justify-between gap-2 rounded-[7px] px-2.5 text-[12px] text-ink-2"
      >
        <span>{t('theme.label')}</span>
        <div
          role="radiogroup"
          aria-label={t('theme.label')}
          data-slot="quick-menu-theme-radiogroup"
          className="inline-flex h-6 items-center gap-0.5 rounded-[var(--r-sm)] bg-inset p-0.5 ring-1 ring-line-soft"
        >
          {QUICK_THEME_OPTIONS.map((opt, idx) => {
            const selected = normalizedTheme === opt.id
            const OptIcon = opt.IconComp
            return (
              <button
                key={opt.id}
                ref={(node) => { themeBtnRefs.current[idx] = node }}
                type="button"
                role="radio"
                aria-checked={selected}
                aria-label={t(opt.labelKey)}
                title={t(opt.labelKey)}
                tabIndex={selected ? 0 : -1}
                data-quick-theme-option={opt.id}
                onClick={() => onSelectTheme(opt.id)}
                onKeyDown={(e) => handleThemeKeyDown(idx, opt.id, e)}
                className={[
                  'hx-press hx-focus inline-flex h-5 w-6 cursor-pointer items-center justify-center rounded-[6px] transition-colors duration-150',
                  selected
                    ? 'bg-surface text-ink shadow-[var(--shadow-xs)] ring-1 ring-line'
                    : 'text-ink-3 hover:bg-hover/60 hover:text-ink',
                ].join(' ')}
              >
                <OptIcon className="size-[13px]" aria-hidden="true" />
              </button>
            )
          })}
        </div>
      </div>

      <button
        type="button"
        role="menuitem"
        data-quick-lang-toggle
        onClick={onToggleLangSub}
        className="flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
      >
        <span className="flex items-center gap-2">
          <Languages className="size-3.5 text-ink-3" />
          {t('lang.label')}
        </span>
        <span className="text-[11px] text-ink-3">
          {LOCALE_LABELS[(i18n.language as Locale) || 'en'] ?? i18n.language}
        </span>
      </button>
      {langSubOpen && (
        <div className="mt-1 flex flex-col gap-0.5 rounded-[7px] bg-inset p-1" data-quick-lang-list>
          {SUPPORTED.map((loc) => {
            const active = i18n.language === loc
            return (
              <button
                key={loc}
                type="button"
                data-lang-option={loc}
                onClick={() => {
                  void setLang(loc)
                  onClose()
                }}
                className={[
                  'flex w-full cursor-pointer items-center justify-between rounded-[6px] px-2 py-1 text-[11.5px]',
                  active ? 'bg-surface font-medium text-ink shadow-[var(--shadow-xs)]' : 'text-ink-2 hover:bg-hover hover:text-ink',
                ].join(' ')}
              >
                <span>{LOCALE_LABELS[loc]}</span>
                {active && <Check className="size-3 text-ink" />}
              </button>
            )
          })}
        </div>
      )}

      <button
        type="button"
        role="menuitem"
        data-open-settings-btn
        onClick={onOpenSettings}
        className="flex w-full cursor-pointer items-center justify-between rounded-[7px] px-2.5 py-1.5 text-[12px] text-ink-2 hover:bg-hover hover:text-ink"
      >
        <span className="flex items-center gap-2">
          <Settings className="size-3.5 text-ink-3" />
          {t('settings.open')}
        </span>
        <ShortcutKbd binding={bindingFor('openSettings')} />
      </button>

      <div className="mt-1.5 flex items-center justify-between border-t border-line-soft px-2 pt-1.5 pb-0.5 text-[10.5px] text-ink-3">
        <span className="font-mono">Hexagon v{appVersion}</span>
        <button type="button" onClick={onOpenDiagnostics} className="cursor-pointer text-accent-ink hover:underline">
          {t('updates.title')}
        </button>
      </div>
    </div>,
    document.body,
  )
}
