// USAGE-TPS-P1-UI Regression Suite (INV-USAGE-05, 06, 11, 12, 13, 15).
// Covers duration_s-first formatWindowDuration, stale window retention past 61s,
// honest CLI capability hints (Codex/Agy/OpenCode, Claude statusLine, Gemini/Cursor),
// 8s active -> 180s dimmed tail -> >180s idle liveRateTail with 0 timers in idle/unmount,
// SidebarFooterPopovers / SidebarFooterDock / UsageAnalyticsTab rendering,
// and 7-locale parity + zero FORBIDDEN_RE / zero Latin CJK leaks / zero forbidden credential terms.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AgentBackendStatus, QuotaWindow, UsageReport } from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { TooltipProvider } from '@/components/ui/tooltip'
import { formatWindowDuration } from '@/components/engines/enginesHelpers'
import { UsageAnalyticsTab } from '@/components/engines/UsageAnalyticsTab'
import { SidebarFooterDock } from '@/components/shell/SidebarFooterDock'
import { QuotaHoverCardPortal } from '@/components/shell/SidebarFooterPopovers'
import {
  buildHonestQuotaCards,
  formatBurnRateEta,
  formatObservedAge,
  isQuotaWindowStale,
} from '@/lib/quotaWindows'
import {
  evaluateLiveRatePhase,
  formatLiveRateText,
  formatLiveTtftMs,
  ingestLiveRateSample,
  LIVE_RATE_ACTIVE_MS,
  LIVE_RATE_TAIL_MS,
} from '@/lib/liveRateTail'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const FORBIDDEN_CREDENTIAL_RE =
  /\.credentials\.json|auth\.json|keychain|SecItemCopyMatching|CLAUDE_WEB_COOKIE|state\.vscdb|WorkosCursorSessionToken|wham\/usage|api\/oauth\/usage|cloudcode-pa/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

let root: Root | null = null
let host: HTMLDivElement | null = null

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return host
}

function makeCliBackend(
  backendId: string,
  displayName: string,
  overrides: Partial<AgentBackendStatus> = {},
): AgentBackendStatus {
  return {
    backend_id: backendId,
    host_id: { kind: 'local_host' },
    display_name: displayName,
    kind: 'cli',
    capabilities: {
      streaming: true,
      native_tools: true,
      mcp_injection: false,
      session_resume: true,
      multimodal_vision: false,
      exact_usage_tokens: true,
      quota_probe: true,
      cua_compatible: false,
      cancel_inflight: true,
    },
    orthogonal: {
      installation: { kind: 'available', resolved_path: `/usr/local/bin/${backendId}`, version: '1.6.5' },
      auth: 'authenticated',
      protocol: { kind: 'cli' },
      driver_version: '1.0.0',
      privilege_boundary: 'local_user_privilege',
      inspected_at_ms: 1_700_000_000_000,
    },
    ui_status: { primary: 'ready', sub_badges: [] },
    available_models: [],
    quota: null,
    ...overrides,
  }
}

function makeWindow(overrides: Partial<QuotaWindow> = {}): QuotaWindow {
  return {
    backend_id: 'codex-cli',
    pool_ref: 'codex-pool',
    metric: 'requests',
    window_id: 'primary',
    duration_s: 604_800,
    remaining_bps: 7_400,
    reset_at_ms: 1_700_500_000_000,
    observed_at_ms: 1_700_000_000_000,
    valid_until_ms: 1_700_000_060_000,
    source: 'codex_local_jsonl',
    trust_tier: 'local_ledger',
    enforcement: 'soft_warn',
    burn_rate_eta_s: 14_400,
    ...overrides,
  }
}

function makeReport(overrides: Partial<UsageReport> = {}): UsageReport {
  return {
    window: 'twenty_four_hours',
    generated_at_ms: 1_700_000_000_000,
    kpi: {
      live_tok_per_sec: 48.2,
      live_tok_per_sec_sparkline: [32.1, 45.0, 48.2],
      total_input_tokens: 12_000,
      total_output_tokens: 4_800,
      total_cache_read_tokens: 6_000,
      total_cache_write_tokens: 1_200,
      estimated_cost_usd: 0.42,
      cost_source: 'exact',
      primary_quota: null,
      cache_hit_ratio: 0.5,
      avg_ttft_ms: 0,
      total_active_generation_ms: 90_000,
    },
    series: [],
    attribution: [
      {
        dimension: 'backend_model',
        row_key: 'codex-cli:gpt-5',
        label: 'Codex · gpt-5',
        backend_id: 'codex-cli',
        model_id: 'gpt-5',
        input_tokens: 12_000,
        output_tokens: 4_800,
        cache_read_tokens: 6_000,
        cache_hit_ratio: 0.5,
        avg_tok_per_sec: 48.2,
        active_generation_ms: 90_000,
        billing: { kind: 'subscription_included', estimated_usd: null },
        source: 'exact',
      },
      {
        dimension: 'backend_model',
        row_key: 'claude-code:sonnet',
        label: 'Claude · sonnet',
        backend_id: 'claude-code',
        model_id: 'sonnet',
        input_tokens: 4_000,
        output_tokens: 1_200,
        cache_read_tokens: 1_000,
        cache_hit_ratio: 0.25,
        avg_tok_per_sec: 35.6,
        active_generation_ms: 33_000,
        billing: { kind: 'subscription_included', estimated_usd: null },
        source: 'estimated',
      },
    ],
    ...overrides,
  }
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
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
  vi.useRealTimers()
  useAppStore.setState({
    backends: [],
    quotaWindows: [],
    usageMicroCard: null,
    usageReport: null,
    lastBackendModelUsageReport: null,
    liveTurns: {},
    activeRuns: [],
  })
})

describe('USAGE-TPS-P1-UI: formatWindowDuration & stale window retention', () => {
  it('prioritizes duration_s (604800s -> 7d, 18000s -> 5h, 1800s -> 30m) and falls back to window_id only when absent/invalid', () => {
    // Codex prolite primary (10080 min = 604800s) MUST format as 7d, NEVER 5h!
    expect(formatWindowDuration(makeWindow({ window_id: 'primary', duration_s: 604_800 }))).toBe('7d')
    expect(formatWindowDuration(makeWindow({ window_id: 'five_hour', duration_s: 604_800 }))).toBe('7d')
    expect(formatWindowDuration(makeWindow({ window_id: 'primary', duration_s: 18_000 }))).toBe('5h')
    expect(formatWindowDuration(makeWindow({ window_id: 'short', duration_s: 1_800 }))).toBe('30m')
    expect(formatWindowDuration(makeWindow({ window_id: 'one_day', duration_s: 86_400 }))).toBe('1d')

    // Fallback when duration_s is absent or invalid (<= 0)
    expect(formatWindowDuration(makeWindow({ window_id: 'five_hour', duration_s: null }))).toBe('5h')
    expect(formatWindowDuration(makeWindow({ window_id: 'seven_day', duration_s: null }))).toBe('7d')
    expect(formatWindowDuration(makeWindow({ window_id: '5h_rolling', duration_s: 0 }))).toBe('5h')
    expect(formatWindowDuration(makeWindow({ window_id: '7d_weekly', duration_s: -1 }))).toBe('7d')
    expect(formatWindowDuration(makeWindow({ window_id: 'custom_bucket', duration_s: null }))).toBe('custom_bucket')
  })

  it('retains stale windows past 61s until reset_at_ms and classifies Codex/Agy/OpenCode, Claude, Gemini/Cursor honestly', () => {
    const t0 = 1_700_000_000_000
    const staleWin = makeWindow({
      backend_id: 'codex-cli',
      window_id: 'primary',
      duration_s: 604_800,
      observed_at_ms: t0,
      valid_until_ms: t0 + 60_000,
      reset_at_ms: t0 + 5 * 86_400_000,
      burn_rate_eta_s: 14_400,
    })

    expect(isQuotaWindowStale(staleWin, t0 + 59_999)).toBe(false)
    expect(isQuotaWindowStale(staleWin, t0 + 60_000)).toBe(true)
    expect(isQuotaWindowStale(staleWin, t0 + 61_000)).toBe(true)
    expect(formatObservedAge(t0, t0 + 61_000)).toBe('1m')
    expect(formatBurnRateEta(14_400)).toBe('4h')

    const codex = makeCliBackend('codex-cli', 'Codex CLI')
    const agy = makeCliBackend('agy-acp', 'Antigravity', { kind: 'acp' })
    const opencode = makeCliBackend('opencode-cli', 'OpenCode')
    const claude = makeCliBackend('claude-code', 'Claude Code')
    const gemini = makeCliBackend('gemini-cli', 'Gemini CLI')
    const cursor = makeCliBackend('cursor-cli', 'Cursor')

    // Past 61s: Codex window stays displayed as stale_cached, NEVER dropped to unsupported_local
    const cards = buildHonestQuotaCards(
      [codex, agy, opencode, claude, gemini, cursor],
      [staleWin],
      null,
      null,
      undefined,
      t0 + 61_000,
    )

    const byId = new Map(cards.map((c) => [c.backendId, c]))
    expect(byId.get('codex-cli')?.state).toBe('stale_cached')
    expect(byId.get('codex-cli')?.windows).toHaveLength(1)
    expect(byId.get('agy-acp')?.state).toBe('awaiting_observation')
    expect(byId.get('opencode-cli')?.state).toBe('awaiting_observation')
    expect(byId.get('claude-code')?.state).toBe('opt_in_status_line')
    expect(byId.get('gemini-cli')?.state).toBe('unsupported_local')
    expect(byId.get('gemini-cli')?.hintKind).toBe('local_usage_only')
    expect(byId.get('cursor-cli')?.state).toBe('unsupported_local')
    expect(byId.get('cursor-cli')?.hintKind).toBe('local_usage_only')
  })
})

describe('USAGE-TPS-P1-UI: liveRateTail 8s -> 180s -> idle & zero idle timers', () => {
  it('handles pure 3-phase transitions with Exact (no ~) vs Estimated (with ~) and preserves rate when backend zeroes live_rates', () => {
    const t0 = 1_700_000_000_000
    const sExact = ingestLiveRateSample(
      null,
      { live_tok_per_sec: 52.4, measurement_source: 'exact', timestamp_ms: t0 },
      { tokPerSec: null, ttftMs: 380 },
      t0,
    )
    const activeExact = evaluateLiveRatePhase(sExact, t0 + 4_000)
    expect(activeExact.phase).toBe('active')
    expect(formatLiveRateText(activeExact, 'Idle')).toBe('52.4 tok/s')
    expect(formatLiveTtftMs(activeExact.ttftMs)).toBe('380ms')

    // Backend zeroes live_rates on turn end (INV-USAGE-13): sample MUST be preserved
    const afterZero = ingestLiveRateSample(
      sExact,
      { live_tok_per_sec: 0, measurement_source: 'exact', timestamp_ms: t0 + 5_000 },
      { tokPerSec: null, ttftMs: 380 },
      t0 + 5_000,
    )
    expect(afterZero?.tokPerSec).toBe(52.4)
    expect(afterZero?.observedAtMs).toBe(t0)

    const tailView = evaluateLiveRatePhase(afterZero, t0 + LIVE_RATE_ACTIVE_MS + 1)
    expect(tailView.phase).toBe('tail')
    expect(formatLiveRateText(tailView, 'Idle')).toBe('52.4 tok/s')

    const idleView = evaluateLiveRatePhase(afterZero, t0 + LIVE_RATE_TAIL_MS + 1)
    expect(idleView.phase).toBe('idle')
    expect(idleView.nextTransitionMs).toBeNull()
    expect(formatLiveRateText(idleView, 'Idle')).toBe('Idle')

    // Estimated source renders ~ prefix
    const sEst = ingestLiveRateSample(
      null,
      { live_tok_per_sec: 29.5, measurement_source: 'estimated', timestamp_ms: t0 },
      null,
      t0,
    )
    expect(formatLiveRateText(evaluateLiveRatePhase(sEst, t0), 'Idle')).toBe('~29.5 tok/s')
  })

  it('SidebarFooterDock schedules strictly 1 bounded one-shot setTimeout per phase, leaves 0 timers in idle/unmount, and 0 infinite CSS animations', async () => {
    vi.useFakeTimers()
    const t0 = 1_700_000_000_000
    vi.setSystemTime(t0)

    useAppStore.setState({
      usageMicroCard: {
        live_tok_per_sec: 61.3,
        measurement_source: 'exact',
        timestamp_ms: t0,
      },
      usageReport: makeReport({
        kpi: { ...makeReport().kpi, avg_ttft_ms: 420 },
      }),
    })

    const el = await mountNode(<SidebarFooterDock collapsed={false} />)
    const btn = el.querySelector('[data-slot="usage-micro-card"]')!
    expect(btn.getAttribute('data-live-rate-phase')).toBe('active')
    expect(el.querySelector('[data-live-rate-value]')?.textContent).toBe('61.3 tok/s')
    expect(el.querySelector('[data-live-rate-value]')?.textContent).not.toContain('~')
    expect(el.querySelector('[data-live-rate-ttft]')?.textContent).toBe('420ms')
    expect(vi.getTimerCount()).toBe(1)

    // Backend zeroes live_rates at turn end (t0 + 2s): stays active and preserves 61.3 tok/s
    await act(async () => {
      vi.advanceTimersByTime(2_000)
      useAppStore.setState({
        usageMicroCard: {
          live_tok_per_sec: 0,
          measurement_source: 'exact',
          timestamp_ms: t0 + 2_000,
        },
      })
    })
    expect(btn.getAttribute('data-live-rate-phase')).toBe('active')
    expect(el.querySelector('[data-live-rate-value]')?.textContent).toBe('61.3 tok/s')

    // Cross 8s boundary -> dimmed tail phase preserving last pure decode tok/s & TTFT
    await act(async () => {
      vi.advanceTimersByTime(6_005)
    })
    expect(btn.getAttribute('data-live-rate-phase')).toBe('tail')
    expect(el.querySelector('[data-live-rate-value]')?.textContent).toBe('61.3 tok/s')
    expect(el.querySelector('[data-live-rate-value]')?.className).toContain('text-ink-3')
    expect(el.querySelector('[data-live-rate-ttft]')?.textContent).toBe('420ms')
    expect(vi.getTimerCount()).toBe(1)

    // Cross 180s boundary -> idle phase with 0 timers and 0 infinite CSS animations
    await act(async () => {
      vi.advanceTimersByTime(172_005)
    })
    expect(btn.getAttribute('data-live-rate-phase')).toBe('idle')
    expect(el.querySelector('[data-live-rate-value]')?.textContent).toBe('Idle')
    expect(el.querySelector('[data-live-rate-ttft]')).toBeNull()
    expect(vi.getTimerCount()).toBe(0)
    expect(
      el.querySelectorAll('.animate-hx-pulse, .animate-hx-spin, .animate-hx-skl, .hx-avatar-working-ring'),
    ).toHaveLength(0)

    // New estimated tick -> schedules 1 timer and cleans up to 0 on unmount
    const t2 = Date.now()
    await act(async () => {
      useAppStore.setState({
        usageMicroCard: {
          live_tok_per_sec: 19.8,
          measurement_source: 'estimated',
          timestamp_ms: t2,
        },
      })
    })
    expect(el.querySelector('[data-live-rate-value]')?.textContent).toBe('~19.8 tok/s')
    expect(vi.getTimerCount()).toBe(1)

    await act(async () => {
      root?.unmount()
      root = null
    })
    expect(vi.getTimerCount()).toBe(0)
  })
})

describe('USAGE-TPS-P1-UI: SidebarFooterPopovers & UsageAnalyticsTab rendering', () => {
  it('renders duration_s labels (7d, never raw primary), stale badge + observed age, burn_rate_eta_s, Claude statusLine guidance, and clean avg_ttft_ms --', async () => {
    const t0 = 1_700_000_000_000
    const now = t0 + 185_000 // 3m 5s after observed_at_ms -> stale (> 60s)
    const codex = makeCliBackend('codex-cli', 'Codex CLI')
    const agy = makeCliBackend('agy-acp', 'Antigravity', { kind: 'acp' })
    const claude = makeCliBackend('claude-code', 'Claude Code')
    const gemini = makeCliBackend('gemini-cli', 'Gemini CLI')
    const staleWeekly = makeWindow({
      backend_id: 'codex-cli',
      window_id: 'primary',
      duration_s: 604_800,
      remaining_bps: 7_400,
      observed_at_ms: t0,
      valid_until_ms: t0 + 60_000,
      reset_at_ms: now + 3 * 86_400_000,
      burn_rate_eta_s: 7_200,
    })

    // 1. SidebarFooterPopovers (QuotaHoverCardPortal)
    await mountNode(
      <QuotaHoverCardPortal
        visible={true}
        pos={{ position: 'fixed', left: 12, bottom: 48, width: 320 }}
        popRef={{ current: null }}
        tokPerSec="48.2 tok/s"
        liveRatePhase="tail"
        liveTtftMs={350}
        quotaPinned={false}
        clientMode="tauri"
        backends={[codex, agy, claude, gemini]}
        vendorWindows={[staleWeekly]}
        globalSpendWarn={null}
        nowMs={now}
        onRefreshQuota={() => {}}
        onOpenEngines={() => {}}
        onEnter={() => {}}
        onLeave={() => {}}
        onTogglePin={() => {}}
        onOpenUsage={() => {}}
        onOpenGeneralSettings={() => {}}
      />,
    )

    const hoverCard = document.body.querySelector('[data-slot="quota-hover-card"]')!
    expect(hoverCard.getAttribute('data-live-rate-phase')).toBe('tail')
    expect(hoverCard.querySelector('[data-quota-hover-ttft]')?.textContent).toContain('350ms')
    const codexHover = hoverCard.querySelector('[data-quota-hover-row="codex-cli"]')!
    expect(codexHover.getAttribute('data-quota-state')).toBe('stale_cached')
    expect(codexHover.querySelector('[data-quota-window-duration]')?.textContent).toBe('7d')
    expect(codexHover.textContent).not.toContain('primary')
    expect(codexHover.querySelector('[data-quota-window-stale-badge]')?.textContent).toBe('Cached')
    expect(codexHover.querySelector('[data-quota-observed-at]')?.textContent).toContain('3m')
    expect(codexHover.querySelector('[data-quota-burn-rate-eta]')?.textContent).toContain('2h')

    const agyHover = hoverCard.querySelector('[data-quota-hover-row="agy-acp"]')!
    expect(agyHover.getAttribute('data-quota-state')).toBe('awaiting_observation')
    expect(agyHover.querySelector('[data-quota-awaiting-observation]')).not.toBeNull()

    const claudeHover = hoverCard.querySelector('[data-quota-hover-row="claude-code"]')!
    expect(claudeHover.getAttribute('data-quota-state')).toBe('opt_in_status_line')
    expect(claudeHover.textContent).toContain('statusLine')
    expect(claudeHover.textContent ?? '').not.toMatch(FORBIDDEN_CREDENTIAL_RE)

    const geminiHover = hoverCard.querySelector('[data-quota-hover-row="gemini-cli"]')!
    expect(geminiHover.getAttribute('data-quota-state')).toBe('unsupported_local')
    expect(geminiHover.textContent).toContain('local observed usage')

    // 2. UsageAnalyticsTab
    vi.useFakeTimers()
    vi.setSystemTime(now)
    const origRefreshQuota = useAppStore.getState().refreshQuotaWindows
    const refreshQuotaSpy = vi.fn(async () => {})
    useAppStore.setState({
      backends: [codex, agy, claude, gemini],
      quotaWindows: [staleWeekly],
      quotaRefreshing: false,
      refreshQuotaWindows: refreshQuotaSpy,
      usageMicroCard: { live_tok_per_sec: 48.2, measurement_source: 'exact', timestamp_ms: now },
      usageReport: makeReport(),
    })

    try {
      const el = await mountNode(<UsageAnalyticsTab />)
      expect(refreshQuotaSpy).toHaveBeenCalledWith(null, { forceRefresh: true })
      const codexCard = el.querySelector('[data-subscription-quota-card="codex-cli"]')!
      expect(codexCard.getAttribute('data-quota-state')).toBe('stale_cached')
      expect(codexCard.querySelector('[data-quota-window-duration]')?.textContent).toBe('7d')
      expect(codexCard.querySelector('[data-quota-observed-at]')?.textContent).toContain('3m')
      expect(codexCard.querySelector('[data-quota-burn-rate-eta]')?.textContent).toContain('2h')

      // Exact KPI tok/s has NO ~; avg_ttft_ms === 0 renders clean --
      const kpiRate = el.querySelector('[data-kpi-throughput-value]')!
      expect(kpiRate.textContent).toBe('48.2 tok/s')
      expect(kpiRate.textContent).not.toContain('~')
      expect(el.querySelector('[data-kpi-avg-ttft]')?.textContent).toBe('Avg TTFT --')

      // Switch to estimated source -> renders ~ prefix; positive avg_ttft_ms -> renders ms
      await act(async () => {
        useAppStore.setState({
          usageMicroCard: { live_tok_per_sec: 48.2, measurement_source: 'estimated', timestamp_ms: now },
          usageReport: makeReport({ kpi: { ...makeReport().kpi, avg_ttft_ms: 512 } }),
        })
      })
      expect(el.querySelector('[data-kpi-throughput-value]')?.textContent).toBe('~48.2 tok/s')
      expect(el.querySelector('[data-kpi-avg-ttft]')?.textContent).toBe('Avg TTFT 512ms')

      // Claude card shows opt-in statusLine guidance with zero forbidden credential references
      const claudeCard = el.querySelector('[data-subscription-quota-card="claude-code"]')!
      expect(claudeCard.getAttribute('data-quota-state')).toBe('opt_in_status_line')
      expect(claudeCard.textContent).toContain('statusLine')
      expect(claudeCard.textContent ?? '').not.toMatch(FORBIDDEN_CREDENTIAL_RE)
    } finally {
      await act(async () => {
        useAppStore.setState({ refreshQuotaWindows: origRefreshQuota })
      })
    }
  })
})

describe('USAGE-TPS-P1-UI: 7-locale parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, 0 forbidden credential terms', () => {
  const NEW_KEYS = [
    'quota.staleBadge',
    'quota.observedAgo',
    'quota.burnRateEta',
    'quota.awaitingTelemetryHint',
    'quota.claudeStatusLineHint',
    'quota.localUsageOnlyHint',
    'quota.ttftShort',
    'engines.kpiAvgTtftEmpty',
  ] as const

  const LOCALES: Record<string, Record<string, unknown>> = {
    en: enLocale,
    es: esLocale,
    fr: frLocale,
    ja: jaLocale,
    pt: ptLocale,
    'zh-CN': zhCnLocale,
    'zh-TW': zhTwLocale,
  }

  function flattenKeys(obj: Record<string, unknown>, prefix = '', out = new Map<string, string>()): Map<string, string> {
    for (const [k, v] of Object.entries(obj)) {
      const key = prefix ? `${prefix}.${k}` : k
      if (v && typeof v === 'object' && !Array.isArray(v)) {
        flattenKeys(v as Record<string, unknown>, key, out)
      } else if (typeof v === 'string') {
        out.set(key, v)
      }
    }
    return out
  }

  it('maintains exact 7-locale key parity and clean copy across all added keys', () => {
    const enFlat = flattenKeys(enLocale)
    for (const [loc, data] of Object.entries(LOCALES)) {
      const flat = flattenKeys(data)
      expect(flat.size, `${loc} key count`).toBe(enFlat.size)
      for (const key of NEW_KEYS) {
        const val = flat.get(key)
        expect(val, `${loc}.${key} missing`).toBeTruthy()
        expect(val!, `${loc}.${key} matched FORBIDDEN_RE`).not.toMatch(FORBIDDEN_RE)
        expect(val!, `${loc}.${key} matched forbidden credential terms`).not.toMatch(FORBIDDEN_CREDENTIAL_RE)
        if (loc === 'en' || loc === 'es' || loc === 'fr' || loc === 'pt') {
          expect(val!, `${loc}.${key} leaked CJK`).not.toMatch(CJK_RE)
        }
      }
    }
  })
})
