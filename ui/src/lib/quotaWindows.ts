// Honest 3-State Quota Classification, Reset Countdown Formatting & §9.3 local_spend_guard Isolation.
import type {
  AgentBackendStatus,
  QuotaWindow,
  UsageAttributionDimension,
  UsageReport,
  UsageWindow,
} from '@hexagon/protocol-ts'

export type LocalSpendStage = 'reserved' | 'settled' | 'unknown'
export type HonestQuotaState = 'verified_live' | 'payg' | 'unknown' | 'unsupported_local'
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

export interface HonestBackendQuotaCard {
  backendId: string
  displayName: string
  backend?: AgentBackendStatus
  state: HonestQuotaState
  windows: QuotaWindow[]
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
 * Projects backends + vendor windows + usage report into identical 3-state honest cards
 * for both `UsageAnalyticsTab` and `SidebarFooterPopovers`:
 * - `verified_live`: real remaining `%` windows (`remaining_bps != null`)
 * - `payg`: direct API backends (NEVER renders 5h/7d progress bars; honest window-accurate spend or UnknownPricing)
 * - `unknown`: signed-out or unavailable quota API (NEVER renders 0%/100% progress bars)
 */
export function buildHonestQuotaCards(
  backends: readonly AgentBackendStatus[],
  vendorWindows: readonly QuotaWindow[],
  usageReport: UsageReport | null,
  fallbackBackendModelReport: UsageReport | null = null,
  currentDimension?: UsageAttributionDimension,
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

  // First include all backends with live vendor windows
  for (const [backendId, windows] of windowsByBackend.entries()) {
    seen.add(backendId)
    const backend = backends.find((b) => b.backend_id === backendId)
    const liveWindows = windows.filter((w) => w.remaining_bps != null)
    const pricing = resolvePricing(backendId)
    const signedOut =
      backend?.ui_status.primary === 'unauthenticated' ||
      backend?.orthogonal.auth === 'signed_out' ||
      backend?.orthogonal.auth === 'expired'

    if (backend?.kind === 'direct_llm' && liveWindows.length === 0) {
      cards.push({
        backendId,
        displayName: backend.display_name,
        backend,
        state: signedOut ? 'unknown' : 'payg',
        windows: [],
        ...pricing,
        signedOut,
        quotaQuerySupported: true,
      })
    } else if (liveWindows.length > 0) {
      cards.push({
        backendId,
        displayName: backend?.display_name ?? backendId,
        backend,
        state: 'verified_live',
        windows: liveWindows.slice(0, 3),
        ...pricing,
        signedOut,
        quotaQuerySupported: true,
      })
    } else {
      cards.push({
        backendId,
        displayName: backend?.display_name ?? backendId,
        backend,
        state: 'unknown',
        windows: [],
        ...pricing,
        signedOut,
        quotaQuerySupported: true,
      })
    }
  }

  // Also include PAYG direct_llm, signed-out/unavailable, and installed authenticated CLIs without vendor quota APIs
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
        cards.push({
          backendId: backend.backend_id,
          displayName: backend.display_name,
          backend,
          state: 'unsupported_local',
          windows: [],
          ...pricing,
          signedOut: false,
          quotaQuerySupported: false,
        })
      } else if (backend.quota?.status.kind === 'unknown') {
        cards.push({
          backendId: backend.backend_id,
          displayName: backend.display_name,
          backend,
          state: 'unknown',
          windows: [],
          ...pricing,
          signedOut: false,
          quotaQuerySupported: true,
        })
      }
    }
  }

  return cards
}
