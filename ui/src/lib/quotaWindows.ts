import type { QuotaWindow } from '@hexagon/protocol-ts'

export type LocalSpendStage = 'reserved' | 'settled' | 'unknown'

export const GLOBAL_LOCAL_SPEND_POOL_REF = 'local_spend_guard'
export const GLOBAL_LOCAL_SPEND_SOURCE = 'local_turn_spend'
export const GLOBAL_LOCAL_SPEND_METRIC = 'daily_spend_guardrail'

export function isGlobalLocalSpendWarnWindow(w: QuotaWindow): boolean {
  return (
    w.backend_id === null &&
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
