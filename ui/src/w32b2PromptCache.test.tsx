// Wave 3.2B-2 Prompt Cache UI & UsageAnalytics KPI Regression Suite (<= 220 lines).
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { ContextUsage } from '@hexagon/protocol-ts'
import '@/i18n'
import i18n from '@/i18n'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { TooltipProvider } from '@/components/ui/tooltip'
import { PromptCacheSection } from '@/components/chat/PromptCacheSection'
import { ContextRingTrigger } from '@/components/chat/ContextWindowPopover'
import { UsageAnalyticsTab } from '@/components/engines/UsageAnalyticsTab'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let container: HTMLDivElement | null = null
let demo: DemoTransport

const flush = (ms = 20) =>
  act(async () => {
    await new Promise<void>((r) => setTimeout(r, ms))
  })

async function renderNode(node: React.ReactNode): Promise<HTMLDivElement> {
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return container
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  if (container) {
    container.remove()
    container = null
  }
  vi.restoreAllMocks()
})

describe('W32B2-UI: PromptCacheSection & UsageAnalytics Cache Details', () => {
  it('renders hit rate and read/write tokens in normal hit state without regression notice', async () => {
    const usage: ContextUsage = {
      used_tokens: 48_000,
      window_tokens: 200_000,
      cache_hit_rate_bps: 8420,
      cache_read_tokens: 10_400,
      cache_creation_tokens: 600,
      cache_regression_warning: false,
    }
    const host = await renderNode(<PromptCacheSection usage={usage} />)

    const section = host.querySelector('[data-slot="prompt-cache-section"]')
    expect(section).not.toBeNull()
    expect(section?.textContent).toContain('Prompt Cache')

    const rate = section?.querySelector('[data-prompt-cache-hit-rate]')
    expect(rate?.textContent).toBe('84.2%')
    expect(rate?.getAttribute('aria-label')).toBe('Hit rate')
    expect(rate?.getAttribute('title')).toBe('Hit rate')

    const tokens = section?.querySelector('[data-prompt-cache-tokens]')
    expect(tokens?.textContent).toBe('Read 10.4k · Write 600')
    expect(section?.querySelector('[data-slot="prompt-cache-regression"]')).toBeNull()
  })

  it('renders read-only copy when only cache_read_tokens is present without crashing', async () => {
    const usage: ContextUsage = {
      used_tokens: 32_000,
      window_tokens: 200_000,
      cache_read_tokens: 4_200,
    }
    const host = await renderNode(<PromptCacheSection usage={usage} />)

    const section = host.querySelector('[data-slot="prompt-cache-section"]')
    expect(section).not.toBeNull()
    expect(section?.querySelector('[data-prompt-cache-hit-rate]')).toBeNull()
    expect(section?.querySelector('[data-prompt-cache-tokens]')?.textContent).toBe('Read 4.2k')
    expect(section?.querySelector('[data-slot="prompt-cache-regression"]')).toBeNull()
  })

  it('hides section completely when unsampled and never fabricates 0%', async () => {
    const unsampled: ContextUsage = {
      used_tokens: 20_000,
      window_tokens: 200_000,
      cache_hit_rate_bps: null,
      cache_read_tokens: null,
      cache_creation_tokens: null,
      cache_regression_warning: false,
    }
    const host = await renderNode(
      <>
        <PromptCacheSection usage={unsampled} />
        <PromptCacheSection usage={null} />
      </>,
    )

    expect(host.querySelector('[data-slot="prompt-cache-section"]')).toBeNull()
    expect(host.textContent ?? '').not.toContain('0%')
    expect(host.textContent ?? '').not.toContain('0.0%')
  })

  it('renders low-noise regression notice with left orange border, warn dot, localized copy, and 0 modal/toast', async () => {
    const usage: ContextUsage = {
      used_tokens: 64_000,
      window_tokens: 200_000,
      cache_hit_rate_bps: 0,
      cache_read_tokens: 0,
      cache_creation_tokens: 1_200,
      cache_regression_warning: true,
    }
    const host = await renderNode(<PromptCacheSection usage={usage} />)

    const regression = host.querySelector('[data-slot="prompt-cache-regression"]')
    expect(regression).not.toBeNull()
    expect(regression?.getAttribute('role')).toBe('status')
    expect(regression?.className).toContain('border-l-[var(--orange)]')
    expect(regression?.querySelector('[data-slot="dot"][data-tone="warn"]')).not.toBeNull()
    expect(regression?.textContent).toContain(
      'Prefix cache missed despite unchanged rules; check recent edits or provider cache TTL.',
    )
    expect(document.querySelector('[role="dialog"]')).toBeNull()
    expect(document.querySelector('[role="alertdialog"]')).toBeNull()
    expect(document.querySelector('[data-sonner-toast]')).toBeNull()
  })

  it('renders cache read/write token details inside the 4th KPI card of UsageAnalyticsTab', async () => {
    await act(async () => {
      await useAppStore.getState().refreshUsageReport()
    })
    const host = await renderNode(<UsageAnalyticsTab />)

    const kpi = useAppStore.getState().usageReport?.kpi
    expect(kpi?.total_cache_read_tokens).toBeGreaterThan(0)
    expect(kpi?.total_cache_write_tokens).toBeGreaterThan(0)

    const kpiTokens = host.querySelector('[data-slot="usage-kpis"] [data-kpi-cache-tokens]')
    expect(kpiTokens).not.toBeNull()
    expect(kpiTokens?.textContent).toBe('Read 271.8k · Write 38.4k')
  })

  it('loads realistic Prompt Cache sample from DemoTransport load_session and renders 84.2% in ContextRingTrigger', async () => {
    const loaded = await demo.query({ op: 'load_session', session_id: 'sess-demo-repo' })
    expect(loaded.op).toBe('session_loaded')
    if (loaded.op !== 'session_loaded') throw new Error('expected session_loaded')

    const usage = loaded.snapshot.context_usage
    expect(usage?.cache_hit_rate_bps).toBe(8420)
    expect(usage?.cache_read_tokens).toBe(10_400)
    expect(usage?.cache_creation_tokens).toBe(600)
    expect(usage?.cache_regression_warning).toBe(false)

    const host = await renderNode(
      <ContextRingTrigger
        sessionId="sess-demo-repo"
        workspaceKey="scope-demo-repo"
        usage={usage}
        onCompact={async () => true}
      />,
    )

    const trigger = host.querySelector<HTMLButtonElement>('[data-context-ring-trigger]')!
    await act(async () => {
      trigger.click()
    })
    await flush(30)

    const popover = document.querySelector('[data-slot="context-window-popover"]')
    expect(popover).not.toBeNull()
    const section = popover?.querySelector('[data-slot="prompt-cache-section"]')
    expect(section).not.toBeNull()
    expect(section?.querySelector('[data-prompt-cache-hit-rate]')?.textContent).toBe('84.2%')
    expect(section?.querySelector('[data-prompt-cache-tokens]')?.textContent).toBe('Read 10.4k · Write 600')
    expect(section?.querySelector('[data-slot="prompt-cache-regression"]')).toBeNull()
  })
})
