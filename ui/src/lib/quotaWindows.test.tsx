import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { QuotaWindow } from '@hexagon/protocol-ts'
import '@/i18n'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport'
import { TooltipProvider } from '@/components/ui/tooltip'
import { SidebarFooterDock } from '@/components/shell/SidebarFooterDock'
import { EnginesToolbarAndUpdates } from '@/components/views/EnginesToolbarAndUpdates'
import {
  buildHonestQuotaCards,
  classifyLocalSpendStage,
  formatObservedAge,
  formatQuotaResetUtc,
  isGlobalLocalSpendWarnWindow,
  isQuotaWindowStale,
  partitionQuotaWindows,
} from './quotaWindows'
import { formatWindowDuration } from '@/components/engines/enginesHelpers'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const FORBIDDEN_RAW_TOKENS = [
  'local_spend_guard',
  'local_turn_spend',
  'daily_spend_guardrail',
  'utc_day_reserved',
  'utc_day_settled',
] as const

const RESET_UTC_MS = Date.UTC(2026, 3, 21, 0, 0, 0)
const OBSERVED_MS = Date.UTC(2026, 3, 20, 14, 30, 0)

function makeGlobalSpendWarn(windowId: string): QuotaWindow {
  return {
    backend_id: null,
    pool_ref: 'local_spend_guard',
    metric: 'daily_spend_guardrail',
    window_id: windowId,
    duration_s: 86_400,
    remaining_bps: null,
    reset_at_ms: RESET_UTC_MS,
    observed_at_ms: OBSERVED_MS,
    valid_until_ms: null,
    source: 'local_turn_spend',
    trust_tier: 'local_ledger',
    enforcement: 'soft_warn',
    burn_rate_eta_s: null,
  }
}

function makeVendorWindow(backendId: 'claude_code' | 'codex', windowId: '5h' | '7d', remainingBps: number): QuotaWindow {
  return {
    backend_id: backendId,
    pool_ref: `${backendId}-pool`,
    metric: 'requests',
    window_id: windowId,
    duration_s: windowId === '5h' ? 18_000 : 604_800,
    remaining_bps: remainingBps,
    reset_at_ms: RESET_UTC_MS,
    observed_at_ms: OBSERVED_MS,
    valid_until_ms: null,
    source: 'vendor_header',
    trust_tier: 'authoritative',
    enforcement: 'hard_stop',
    burn_rate_eta_s: 3_600,
  }
}

function assertNoRawTechnicalIds(text: string) {
  for (const token of FORBIDDEN_RAW_TOKENS) {
    expect(text).not.toContain(token)
  }
}

describe('§9.3 global local spend soft-warn quotaWindows helper', () => {
  it('identifies global local spend soft-warn windows and partitions them cleanly from vendor windows', () => {
    const reserved = makeGlobalSpendWarn('utc_day_reserved')
    const settled = makeGlobalSpendWarn('utc_day_settled')
    const v1 = makeVendorWindow('claude_code', '5h', 8_200)
    const v2 = makeVendorWindow('codex', '7d', 6_400)
    const otherGlobal: QuotaWindow = {
      ...reserved,
      pool_ref: 'some_other_global_pool',
    }

    expect(isGlobalLocalSpendWarnWindow(reserved)).toBe(true)
    expect(isGlobalLocalSpendWarnWindow(settled)).toBe(true)
    expect(isGlobalLocalSpendWarnWindow(v1)).toBe(false)
    expect(isGlobalLocalSpendWarnWindow(otherGlobal)).toBe(false)
    expect(isGlobalLocalSpendWarnWindow({ ...reserved, enforcement: 'hard_stop' })).toBe(false)
    expect(isGlobalLocalSpendWarnWindow({ ...reserved, trust_tier: 'estimated' })).toBe(false)

    expect(classifyLocalSpendStage('utc_day_reserved')).toBe('reserved')
    expect(classifyLocalSpendStage('utc_day_settled')).toBe('settled')
    expect(classifyLocalSpendStage('other_window')).toBe('unknown')
    expect(formatQuotaResetUtc(RESET_UTC_MS)).toBe('2026-04-21 00:00 UTC')

    const partitioned = partitionQuotaWindows([reserved, v1, otherGlobal, v2])
    expect(partitioned.globalSpendWarn).toEqual(reserved)
    expect(partitioned.vendorWindows).toEqual([v1, v2])
  })

  it('retains stale windows past 60s via isQuotaWindowStale and formats window duration by duration_s first', () => {
    const baseMs = Date.UTC(2026, 6, 1, 12, 0, 0)
    const staleCodexWeekly: QuotaWindow = {
      ...makeVendorWindow('codex', '5h', 6_200),
      window_id: 'primary',
      duration_s: 604_800,
      observed_at_ms: baseMs,
      valid_until_ms: baseMs + 60_000,
      reset_at_ms: baseMs + 5 * 86_400_000,
    }
    expect(formatWindowDuration(staleCodexWeekly)).toBe('7d')
    expect(isQuotaWindowStale(staleCodexWeekly, baseMs + 59_999)).toBe(false)
    expect(isQuotaWindowStale(staleCodexWeekly, baseMs + 61_000)).toBe(true)
    expect(formatObservedAge(baseMs, baseMs + 125_000)).toBe('2m')

    const cards = buildHonestQuotaCards([], [staleCodexWeekly], null, null, undefined, baseMs + 61_000)
    expect(cards).toHaveLength(1)
    expect(cards[0]?.state).toBe('stale_cached')
    expect(cards[0]?.hasStaleWindow).toBe(true)
    expect(cards[0]?.windows).toHaveLength(1)
  })
})

describe('§9.3 UI pairing in SidebarFooterDock & EnginesToolbarAndUpdates', () => {
  let demo: DemoTransport
  let host: HTMLDivElement | null = null
  let root: Root | null = null

  beforeEach(async () => {
    await i18n.changeLanguage('en')
    demo = new DemoTransport({ streamDelayMs: 0 })
    host = document.createElement('div')
    document.body.appendChild(host)
    root = createRoot(host)
  })

  afterEach(async () => {
    if (root) {
      await act(async () => {
        root?.unmount()
      })
      root = null
    }
    host?.remove()
    host = null
  })

  it('handles GetQuotaWindows(None) and quota_windows_changed transitions between reserved and settled without leaking raw IDs or fabricated metrics', async () => {
    const queryWindows: QuotaWindow[] = [makeGlobalSpendWarn('utc_day_reserved')]
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'get_quota_windows' && req.backend_id === null) {
        return Promise.resolve({
          op: 'quota_windows',
          backend_id: null,
          windows: queryWindows,
          observed_at_ms: OBSERVED_MS,
        })
      }
      return origQuery(req)
    })

    await act(async () => {
      await useAppStore.getState().setClient(demo)
      await useAppStore.getState().bootstrap()
      await useAppStore.getState().refreshQuotaWindows(null)
    })

    const backends = useAppStore.getState().backends
    await act(async () => {
      root?.render(
        <TooltipProvider>
          <SidebarFooterDock collapsed={false} />
          <EnginesToolbarAndUpdates backends={backends} searchQuery="" onSearchChange={() => {}} />
        </TooltipProvider>,
      )
    })

    // Speed pill dot switches to semantic orange when globalSpendWarn is active.
    const dot = document.querySelector('[data-slot="usage-micro-card-dot"]')
    expect(dot?.className).toContain('bg-orange')

    // KPI pill must count ONLY vendor windows (0 when only global soft-warn exists).
    const kpiPill = document.querySelector('[data-kpi-pill="quota-windows"]')
    expect(kpiPill?.textContent).toContain('0')

    // Engines toolbar displays reserved soft-warn banner with zero raw tokens or fabricated %/ETA.
    const enginesBanner = document.querySelector('[data-slot="engines-global-spend-soft-warn"]')
    expect(enginesBanner?.getAttribute('data-spend-stage')).toBe('reserved')
    const enginesText = enginesBanner?.textContent ?? ''
    expect(enginesText).toContain('Daily spend guardrail warning')
    expect(enginesText).toContain('In-flight reservation')
    expect(enginesText).toContain('Local Ledger')
    expect(enginesText).toContain('Resets 2026-04-21 00:00 UTC')
    expect(enginesText).not.toContain('%')
    expect(enginesText).not.toMatch(/\bETA\b/i)
    assertNoRawTechnicalIds(enginesText)

    // Open SidebarFooterDock quota hover card.
    const microCardBtn = document.querySelector('[data-slot="usage-micro-card"]') as HTMLButtonElement
    await act(async () => {
      microCardBtn.click()
    })

    const hoverCard = document.querySelector('[data-slot="quota-hover-card"]')
    const sidebarWarn = hoverCard?.querySelector('[data-slot="global-spend-soft-warn"]')
    expect(sidebarWarn?.getAttribute('data-spend-stage')).toBe('reserved')
    expect(sidebarWarn?.textContent).toContain('In-flight reservation')
    expect(sidebarWarn?.textContent).toContain('Local Ledger')
    expect(sidebarWarn?.textContent).not.toContain('%')
    expect(sidebarWarn?.querySelector('.rounded-full.bg-hover-2')).toBeNull()
    assertNoRawTechnicalIds(hoverCard?.textContent ?? '')
    // When honest PAYG/unknown cards exist with zero vendor windows, generic empty placeholder stays hidden
    // and zero progress bars are rendered; when no backends/cards exist, generic empty placeholder is shown.
    expect(hoverCard?.querySelector('[data-quota-empty-honest]')).toBeNull()
    expect(hoverCard?.querySelector('[role="progressbar"]')).toBeNull()
    const savedBackends = useAppStore.getState().backends
    await act(async () => {
      useAppStore.setState({ backends: [] })
    })
    expect(document.querySelector('[data-slot="quota-hover-card"] [data-quota-empty-honest]')).not.toBeNull()
    await act(async () => {
      useAppStore.setState({ backends: savedBackends })
    })

    // Stream quota_windows_changed transitioning to utc_day_settled + 2 vendor dual-window quotas.
    const vendor1 = makeVendorWindow('claude_code', '5h', 7_800)
    const vendor2 = makeVendorWindow('codex', '7d', 5_400)
    await act(async () => {
      demo.emitTestEvent('quota_windows', {
        channel: 'quota_windows_changed',
        backend_id: null,
        windows: [makeGlobalSpendWarn('utc_day_settled'), vendor1, vendor2],
        observed_at_ms: OBSERVED_MS + 5_000,
      })
    })

    // Stage switches cleanly to settled across both surfaces with distinct localized text.
    const settledSidebarWarn = document.querySelector('[data-slot="global-spend-soft-warn"]')
    const settledEnginesBanner = document.querySelector('[data-slot="engines-global-spend-soft-warn"]')
    expect(settledSidebarWarn?.getAttribute('data-spend-stage')).toBe('settled')
    expect(settledEnginesBanner?.getAttribute('data-spend-stage')).toBe('settled')
    expect(settledSidebarWarn?.textContent).toContain('Settled daily spend')
    expect(settledSidebarWarn?.textContent).not.toContain('In-flight reservation')
    expect(settledEnginesBanner?.textContent).toContain('Settled daily spend')
    assertNoRawTechnicalIds(document.body.textContent ?? '')

    // KPI counts strictly the 2 vendor windows, NOT the global spend record.
    expect(document.querySelector('[data-kpi-pill="quota-windows"]')?.textContent).toContain('2')

    // Vendor dual-window cards render normally alongside the global warning, and honest empty box disappears.
    const updatedHoverCard = document.querySelector('[data-slot="quota-hover-card"]')
    expect(updatedHoverCard?.querySelector('[data-quota-empty-honest]')).toBeNull()
    expect(updatedHoverCard?.textContent).toContain('78%')
    expect(updatedHoverCard?.textContent).toContain('54%')
    expect(settledSidebarWarn?.textContent).not.toContain('%')

    // Clearing global warn restores neutral dot and hides banners.
    await act(async () => {
      demo.emitTestEvent('quota_windows', {
        channel: 'quota_windows_changed',
        backend_id: null,
        windows: [vendor1, vendor2],
        observed_at_ms: OBSERVED_MS + 10_000,
      })
    })
    expect(document.querySelector('[data-slot="global-spend-soft-warn"]')).toBeNull()
    expect(document.querySelector('[data-slot="engines-global-spend-soft-warn"]')).toBeNull()
    expect(document.querySelector('[data-slot="usage-micro-card-dot"]')?.className).toContain('bg-ink-3')
    expect(document.querySelector('[data-slot="quota-hover-card"]')?.textContent).toContain('78%')
  })
})
