// Honest 3-State Quota Classification, Reset Countdown Formatting & §9.3 local_spend_guard Isolation.
import type {
  AgentBackendStatus,
  QuotaWindow,
  UsageAttributionDimension,
  UsageReport,
  UsageWindow,
} from '@hexagon/protocol-ts'
import { iconKeyForBackendStatus } from '@/providerIcons'

export type LocalSpendStage = 'reserved' | 'settled' | 'unknown'
export type HonestQuotaState =
  | 'verified_live'
  | 'stale_cached'
  | 'payg'
  | 'awaiting_observation'
  | 'opt_in_status_line'
  | 'unknown'
  | 'unsupported_local'
export type QuotaHintKind =
  | 'none'
  | 'awaiting_observation'
  | 'claude_status_line'
  | 'local_usage_only'
  | 'unsupported_local'
export type HonestPricingState = 'known' | 'unknown' | 'unavailable_for_dimension'

export const GLOBAL_LOCAL_SPEND_POOL_REF = 'local_spend_guard'
export const GLOBAL_LOCAL_SPEND_SOURCE = 'local_turn_spend'
export const GLOBAL_LOCAL_SPEND_METRIC = 'daily_spend_guardrail'

export function isGlobalLocalSpendWarnWindow(w: QuotaWindow): boolean {
  return (
    w.backend_id == null &&
    w.trust_tier === 'local_ledger' &&
    w.enforcement === 'soft_warn' &&
    w.pool_ref === GLOBAL_LOCAL_SPEND_POOL_REF &&
    w.source === GLOBAL_LOCAL_SPEND_SOURCE &&
    w.metric === GLOBAL_LOCAL_SPEND_METRIC
  )
}

export function classifyLocalSpendStage(windowId: string): LocalSpendStage {
  if (windowId === 'utc_day_reserved') return 'reserved'
  if (windowId === 'utc_day_settled') return 'settled'
  return 'unknown'
}

export function partitionQuotaWindows(windows: readonly QuotaWindow[]): {
  vendorWindows: QuotaWindow[]
  globalSpendWarn: QuotaWindow | null
} {
  const vendorWindows: QuotaWindow[] = []
  let globalSpendWarn: QuotaWindow | null = null

  for (const w of windows) {
    if (isGlobalLocalSpendWarnWindow(w)) {
      if (!globalSpendWarn) globalSpendWarn = w
      continue
    }
    if (w.backend_id != null) {
      vendorWindows.push(w)
    }
  }

  return { vendorWindows, globalSpendWarn }
}

export function localSpendStageLabelKey(stage: LocalSpendStage): string {
  if (stage === 'reserved') return 'quota.localSpendReserved'
  if (stage === 'settled') return 'quota.localSpendSettled'
  return 'quota.localSpendUnknown'
}

export function formatQuotaResetUtc(resetAtMs: number): string {
  const d = new Date(resetAtMs)
  if (Number.isNaN(d.getTime())) return ''
  return `${d.toISOString().slice(0, 16).replace('T', ' ')} UTC`
}

/** Concise countdown label for tabular-nums reset display (e.g. `2h 15m` or `3d 4h`). */
export function formatQuotaResetCountdown(resetAtMs: number, nowMs = Date.now()): string {
  const diffMs = Math.max(0, resetAtMs - nowMs)
  const totalMins = Math.ceil(diffMs / 60_000)
  if (totalMins < 60) return `${totalMins}m`
  const totalHours = Math.floor(totalMins / 60)
  const mins = totalMins % 60
  if (totalHours < 24) return mins > 0 ? `${totalHours}h ${mins}m` : `${totalHours}h`
  const days = Math.floor(totalHours / 24)
  const hours = totalHours % 24
  return hours > 0 ? `${days}d ${hours}h` : `${days}d`
}

/** Returns true when a retained quota window is past its authoritative hard-stop TTL (`valid_until_ms`). */
export function isQuotaWindowStale(
  w: Pick<QuotaWindow, 'valid_until_ms'>,
  nowMs = Date.now(),
): boolean {
  return w.valid_until_ms != null && w.valid_until_ms <= nowMs
}

/** Concise relative age string for `observed_at_ms` (e.g. `45s`, `3m`, `2h`, `1d`). */
export function formatObservedAge(observedAtMs: number, nowMs = Date.now()): string {
  const diffMs = Math.max(0, nowMs - observedAtMs)
  if (diffMs < 60_000) return `${Math.max(1, Math.floor(diffMs / 1000))}s`
  if (diffMs < 3_600_000) return `${Math.floor(diffMs / 60_000)}m`
  if (diffMs < 86_400_000) return `${Math.floor(diffMs / 3_600_000)}h`
  return `${Math.floor(diffMs / 86_400_000)}d`
}

/** Concise burn-rate pace duration from `burn_rate_eta_s` (empty when absent or non-positive). */
export function formatBurnRateEta(burnRateEtaS: number | null | undefined): string {
  if (burnRateEtaS == null || !Number.isFinite(burnRateEtaS) || burnRateEtaS <= 0) return ''
  return formatQuotaResetCountdown(burnRateEtaS * 1000, 0)
}

function matchesEngineFamily(
  backend: AgentBackendStatus,
  iconKeys: readonly string[],
  prefixes: readonly string[],
): boolean {
  const iconKey = iconKeyForBackendStatus(backend)
  if (iconKey && iconKeys.includes(iconKey)) return true
  const fields = [backend.backend_id, backend.product_icon_key ?? '', backend.brand_key ?? '']
    .map((s) => s.trim().toLowerCase())
    .filter(Boolean)
  for (const field of fields) {
    for (const p of prefixes) {
      if (field === p || field.startsWith(`${p}-`) || field.startsWith(`${p}_`)) return true
    }
  }
  return false
}

export function classifyCliQuotaHint(
  backend: AgentBackendStatus,
): Exclude<QuotaHintKind, 'none'> {
  if (
    matchesEngineFamily(
      backend,
      ['codex', 'antigravity', 'opencode'],
      ['codex', 'agy', 'antigravity', 'opencode'],
    )
  ) {
    return 'awaiting_observation'
  }
  if (matchesEngineFamily(backend, ['claude-code', 'claude'], ['claude'])) {
    return 'claude_status_line'
  }
  if (matchesEngineFamily(backend, ['gemini-cli', 'gemini', 'cursor-agent'], ['gemini', 'cursor'])) {
    return 'local_usage_only'
  }
  return 'unsupported_local'
}

export interface HonestBackendQuotaCard {
  backendId: string
  displayName: string
  backend?: AgentBackendStatus
  state: HonestQuotaState
  windows: QuotaWindow[]
  hasStaleWindow: boolean
  hintKind: QuotaHintKind
  todaySpendUsd: number | null
  spendWindow: UsageWindow | null
  pricingState: HonestPricingState
  pricingKnown: boolean
  signedOut: boolean
  quotaQuerySupported: boolean
}

export function usageWindowLabelKey(window: UsageWindow): string {
  switch (window) {
    case 'one_hour':
      return 'engines.window1h'
    case 'twenty_four_hours':
      return 'engines.window24h'
    case 'seven_days':
      return 'engines.window7d'
    case 'thirty_days':
      return 'engines.window30d'
  }
}

export function formatHonestPaygText(
  card: HonestBackendQuotaCard,
  t: (key: string, opts?: Record<string, string>) => string,
): string {
  if (card.pricingState === 'known' && card.todaySpendUsd != null) {
    const amount = `$${card.todaySpendUsd.toFixed(2)}`
    if (card.spendWindow === 'twenty_four_hours') {
      return t('quota.paygTodaySpend', { amount })
    }
    return t('quota.paygWindowSpend', {
      window: t(usageWindowLabelKey(card.spendWindow ?? 'twenty_four_hours')),
      amount,
    })
  }
  if (card.pricingState === 'unavailable_for_dimension') {
    return t('quota.paygBadge')
  }
  return t('quota.priceUnknownTokensOnly')
}

function hasBackendModelAttribution(report: UsageReport | null | undefined): boolean {
  return Boolean(report && report.attribution.some((row) => row.dimension === 'backend_model'))
}

function isNonBackendModelAttribution(report: UsageReport | null | undefined): boolean {
  return Boolean(
    report &&
      report.attribution.length > 0 &&
      report.attribution.every((row) => row.dimension !== 'backend_model'),
  )
}

/**
 * Projects backends + vendor windows + usage report into identical honest quota cards
 * for both `UsageAnalyticsTab` and `SidebarFooterPopovers`:
 * - `verified_live` / `stale_cached`: real remaining `%` windows (`remaining_bps != null`), retained past 60s until `reset_at_ms`
 * - `payg`: direct API backends (NEVER renders 5h/7d progress bars; honest window-accurate spend or UnknownPricing)
 * - `awaiting_observation`: Codex / Agy / OpenCode before first window observation (never falsely marked unsupported)
 * - `opt_in_status_line`: Claude Code zero-credential opt-in `statusLine` guidance
 * - `unsupported_local`: Gemini / Cursor (local observed usage) or other CLIs without vendor quota API
 * - `unknown`: signed-out or unavailable quota API (NEVER renders 0%/100% progress bars)
 */
export function buildHonestQuotaCards(
  backends: readonly AgentBackendStatus[],
  vendorWindows: readonly QuotaWindow[],
  usageReport: UsageReport | null,
  fallbackBackendModelReport: UsageReport | null = null,
  currentDimension?: UsageAttributionDimension,
  nowMs = Date.now(),
): HonestBackendQuotaCard[] {
  const windowsByBackend = new Map<string, QuotaWindow[]>()
  for (const w of vendorWindows) {
    if (!w.backend_id) continue
    const list = windowsByBackend.get(w.backend_id) ?? []
    list.push(w)
    windowsByBackend.set(w.backend_id, list)
  }

  const nonBackendDimActive =
    (currentDimension != null && currentDimension !== 'backend_model') ||
    isNonBackendModelAttribution(usageReport)

  let effectiveReport: UsageReport | null = null
  let hasBackendModelSource = false
  if (hasBackendModelAttribution(usageReport)) {
    effectiveReport = usageReport
    hasBackendModelSource = true
  } else if (nonBackendDimActive) {
    if (fallbackBackendModelReport && !isNonBackendModelAttribution(fallbackBackendModelReport)) {
      effectiveReport = fallbackBackendModelReport
      hasBackendModelSource = true
    } else {
      effectiveReport = null
      hasBackendModelSource = false
    }
  } else if (fallbackBackendModelReport && hasBackendModelAttribution(fallbackBackendModelReport)) {
    effectiveReport = fallbackBackendModelReport
    hasBackendModelSource = true
  } else if (usageReport) {
    effectiveReport = usageReport
    hasBackendModelSource = true
  }

  const spendByBackend = new Map<string, { usd: number | null; pricingKnown: boolean }>()
  for (const row of effectiveReport?.attribution ?? []) {
    if (row.dimension !== 'backend_model' || !row.backend_id) continue
    if (row.billing.kind === 'api_metered_usd') {
      const cur = spendByBackend.get(row.backend_id)
      if (row.billing.usd != null) {
        spendByBackend.set(row.backend_id, {
          usd: (cur?.usd ?? 0) + row.billing.usd,
          pricingKnown: true,
        })
      } else if (!cur) {
        spendByBackend.set(row.backend_id, { usd: null, pricingKnown: false })
      }
    }
  }

  const resolvePricing = (
    backendId: string,
  ): {
    todaySpendUsd: number | null
    spendWindow: UsageWindow | null
    pricingState: HonestPricingState
    pricingKnown: boolean
  } => {
    const spend = spendByBackend.get(backendId)
    if (spend?.pricingKnown && spend.usd != null) {
      return {
        todaySpendUsd: spend.usd,
        spendWindow: effectiveReport?.window ?? null,
        pricingState: 'known',
        pricingKnown: true,
      }
    }
    if (!hasBackendModelSource && nonBackendDimActive) {
      return {
        todaySpendUsd: null,
        spendWindow: null,
        pricingState: 'unavailable_for_dimension',
        pricingKnown: false,
      }
    }
    return {
      todaySpendUsd: null,
      spendWindow: effectiveReport?.window ?? null,
      pricingState: 'unknown',
      pricingKnown: false,
    }
  }

  const seen = new Set<string>()
  const cards: HonestBackendQuotaCard[] = []

  const buildUnobservedCliCard = (
    backend: AgentBackendStatus,
    pricing: ReturnType<typeof resolvePricing>,
  ): HonestBackendQuotaCard => {
    const hintKind = classifyCliQuotaHint(backend)
    if (hintKind === 'awaiting_observation') {
      return {
        backendId: backend.backend_id,
        displayName: backend.display_name,
        backend,
        state: 'awaiting_observation',
        windows: [],
        hasStaleWindow: false,
        hintKind,
        ...pricing,
        signedOut: false,
        quotaQuerySupported: true,
      }
    }
    if (hintKind === 'claude_status_line') {
      return {
        backendId: backend.backend_id,
        displayName: backend.display_name,
        backend,
        state: 'opt_in_status_line',
        windows: [],
        hasStaleWindow: false,
        hintKind,
        ...pricing,
        signedOut: false,
        quotaQuerySupported: true,
      }
    }
    return {
      backendId: backend.backend_id,
      displayName: backend.display_name,
      backend,
      state: 'unsupported_local',
      windows: [],
      hasStaleWindow: false,
      hintKind,
      ...pricing,
      signedOut: false,
      quotaQuerySupported: false,
    }
  }

  // First include all backends with live or retained stale vendor windows
  for (const [backendId, windows] of windowsByBackend.entries()) {
    seen.add(backendId)
    const backend = backends.find((b) => b.backend_id === backendId)
    const retainedWindows = windows.filter(
      (w) =>
        w.remaining_bps != null &&
        !(isQuotaWindowStale(w, nowMs) && w.reset_at_ms != null && w.reset_at_ms <= nowMs),
    )
    const pricing = resolvePricing(backendId)
    const signedOut =
      backend?.ui_status.primary === 'unauthenticated' ||
      backend?.orthogonal.auth === 'signed_out' ||
      backend?.orthogonal.auth === 'expired'

    if (backend?.kind === 'direct_llm' && retainedWindows.length === 0) {
      cards.push({
        backendId,
        displayName: backend.display_name,
        backend,
        state: signedOut ? 'unknown' : 'payg',
        windows: [],
        hasStaleWindow: false,
        hintKind: 'none',
        ...pricing,
        signedOut,
        quotaQuerySupported: true,
      })
    } else if (retainedWindows.length > 0) {
      const topWindows = retainedWindows.slice(0, 3)
      const allStale = topWindows.every((w) => isQuotaWindowStale(w, nowMs))
      const hasStaleWindow = topWindows.some((w) => isQuotaWindowStale(w, nowMs))
      cards.push({
        backendId,
        displayName: backend?.display_name ?? backendId,
        backend,
        state: allStale ? 'stale_cached' : 'verified_live',
        windows: topWindows,
        hasStaleWindow,
        hintKind: 'none',
        ...pricing,
        signedOut,
        quotaQuerySupported: true,
      })
    } else if (backend && !signedOut) {
      cards.push(buildUnobservedCliCard(backend, pricing))
    } else {
      cards.push({
        backendId,
        displayName: backend?.display_name ?? backendId,
        backend,
        state: 'unknown',
        windows: [],
        hasStaleWindow: false,
        hintKind: 'none',
        ...pricing,
        signedOut,
        quotaQuerySupported: true,
      })
    }
  }

  // Also include PAYG direct_llm, signed-out/unavailable, and installed authenticated CLIs
  for (const backend of backends) {
    if (seen.has(backend.backend_id)) continue
    const signedOut =
      backend.ui_status.primary === 'unauthenticated' ||
      backend.orthogonal.auth === 'signed_out' ||
      backend.orthogonal.auth === 'expired'
    const pricing = resolvePricing(backend.backend_id)

    if (backend.kind === 'direct_llm') {
      cards.push({
        backendId: backend.backend_id,
        displayName: backend.display_name,
        backend,
        state: signedOut ? 'unknown' : 'payg',
        windows: [],
        hasStaleWindow: false,
        hintKind: 'none',
        ...pricing,
        signedOut,
        quotaQuerySupported: true,
      })
    } else if (signedOut) {
      cards.push({
        backendId: backend.backend_id,
        displayName: backend.display_name,
        backend,
        state: 'unknown',
        windows: [],
        hasStaleWindow: false,
        hintKind: 'none',
        ...pricing,
        signedOut: true,
        quotaQuerySupported: true,
      })
    } else {
      const installed =
        backend.orthogonal.installation.kind === 'available' ||
        backend.ui_status.primary === 'ready' ||
        backend.ui_status.primary === 'quota_exhausted'
      const authenticated =
        backend.orthogonal.auth === 'authenticated' ||
        backend.orthogonal.auth === 'configured' ||
        backend.orthogonal.auth === 'not_required' ||
        backend.ui_status.primary === 'ready'
      if (installed && authenticated) {
        cards.push(buildUnobservedCliCard(backend, pricing))
      } else if (backend.quota?.status.kind === 'unknown') {
        cards.push({
          backendId: backend.backend_id,
          displayName: backend.display_name,
          backend,
          state: 'unknown',
          windows: [],
          hasStaleWindow: false,
          hintKind: 'none',
          ...pricing,
          signedOut: false,
          quotaQuerySupported: true,
        })
      }
    }
  }

  return cards
}

function isFiveHourWindow(w: QuotaWindow): boolean {
  const id = w.window_id.trim().toLowerCase()
  if (id === 'five_hour' || id === '5h' || id.includes('five_hour') || id.includes('5h')) return true
  return w.duration_s != null && w.duration_s >= 14_400 && w.duration_s <= 21_600
}

function isSevenDayWindow(w: QuotaWindow): boolean {
  const id = w.window_id.trim().toLowerCase()
  if (id === 'seven_day' || id === '7d' || id.includes('seven_day') || id.includes('7d') || id.includes('weekly')) {
    return true
  }
  return w.duration_s != null && w.duration_s >= 5 * 86_400 && w.duration_s <= 8 * 86_400
}

/**
 * V412 §13E: Returns true when any authenticated CLI quota card is stale, awaiting observation,
 * or retains a 7d window without a 5h window (e.g. expired 5h cache) and warrants an on-demand refresh.
 */
export function needsOnDemandQuotaRefresh(cards: readonly HonestBackendQuotaCard[]): boolean {
  return cards.some((card) => {
    if (card.signedOut || card.backend?.kind === 'direct_llm' || !card.quotaQuerySupported) return false
    if (card.state === 'stale_cached' || card.state === 'awaiting_observation') return true
    if (card.state === 'verified_live' && card.windows.length > 0) {
      return card.windows.some(isSevenDayWindow) && !card.windows.some(isFiveHourWindow)
    }
    return false
  })
}
