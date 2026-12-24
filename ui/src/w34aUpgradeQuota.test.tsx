// Wave 3.4A Regression Tests: 7-State Ed25519 Hot Upgrade, Recovery Banner,
// Honest 3-State Quotas & Pricing, and Built-in `hex` CLI Status Card.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { AgentBackendStatus, CommandResponse, QuotaWindow, UsageReport, UsageWindow } from '@hexagon/protocol-ts'
import i18n from './i18n'
import { useAppStore } from './store'
import { DemoTransport } from './transport/demoTransport'
import { TooltipProvider } from './components/ui/tooltip'
import { UpdateCenterPopover } from './components/shell/UpdateCenterPopover'
import { UpdateResumeBanner } from './components/shell/UpdateResumeBanner'
import { UsageAnalyticsTab } from './components/engines/UsageAnalyticsTab'
import { HexCliStatusCard } from './components/engines/HexCliStatusCard'
import { DiagnosticsUpdatesTab } from './components/settings/DiagnosticsUpdatesTab'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let container: HTMLDivElement | null = null
let root: Root | null = null

async function renderNode(node: ReactNode) {
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
}

async function flush() {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
  })
}

function makeBackend(overrides: Partial<AgentBackendStatus> & { backend_id: string; display_name: string }): AgentBackendStatus {
  const now = Date.now()
  return {
    backend_id: overrides.backend_id,
    display_name: overrides.display_name,
    kind: overrides.kind ?? 'cli',
    host_id: { kind: 'local_host' },
    capabilities: {
      streaming: true,
      native_tools: true,
      mcp_injection: true,
      session_resume: true,
      multimodal_vision: true,
      exact_usage_tokens: true,
      quota_probe: true,
      cua_compatible: false,
      cancel_inflight: true,
    },
    available_models: [],
    orthogonal: overrides.orthogonal ?? {
      installation: { kind: 'available', resolved_path: null, version: '1.0.0' },
      auth: 'authenticated',
      protocol: { kind: 'cli' },
      driver_version: '1.0.0',
      privilege_boundary: 'local_user_privilege',
      inspected_at_ms: now,
    },
    ui_status: overrides.ui_status ?? { primary: 'ready', sub_badges: [] },
    quota: overrides.quota ?? null,
    steer_capability: 'unsupported',
  }
}

function makeUsageReport(window: UsageWindow, attribution: UsageReport['attribution']): UsageReport {
  return {
    window,
    generated_at_ms: Date.now(),
    kpi: {
      live_tok_per_sec: 42,
      live_tok_per_sec_sparkline: [30, 42],
      total_input_tokens: 1_000,
      total_output_tokens: 500,
      total_cache_read_tokens: 0,
      total_cache_write_tokens: 0,
      total_active_generation_ms: 1_200,
      estimated_cost_usd: null,
      cost_source: 'exact',
      primary_quota: null,
      cache_hit_ratio: null,
      avg_ttft_ms: 210,
    },
    series: [],
    attribution,
  }
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  const demo = new DemoTransport()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
})

afterEach(async () => {
  vi.useRealTimers()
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
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
})

describe('W34A Pillar 1: 7-State Hot Upgrade & Post-Restart Recovery Banner', () => {
  it('runs check -> download -> verified -> 3s countdown and Cancel stops auto-restart into safe resting state', async () => {
    vi.useFakeTimers()
    await renderNode(<UpdateCenterPopover />)

    // Open popover
    const badgeBtn = container!.querySelector<HTMLButtonElement>('[data-updates-badge-btn]')!
    await act(async () => {
      badgeBtn.click()
    })
    expect(document.querySelector('[data-slot="upgrade-state-idle"]')).not.toBeNull()

    // State 1 -> State 2 (Check for updates)
    const checkBtn = document.querySelector<HTMLButtonElement>('[data-upgrade-check-btn]')!
    await act(async () => {
      checkBtn.click()
      await Promise.resolve()
    })
    expect(document.querySelector('[data-slot="upgrade-state-available"]')).not.toBeNull()

    // State 2 -> State 3 (Download & Restart)
    const dlBtn = document.querySelector<HTMLButtonElement>('[data-upgrade-download-btn]')!
    await act(async () => {
      dlBtn.click()
      await Promise.resolve()
    })
    expect(document.querySelector('[data-slot="upgrade-state-downloading"]')).not.toBeNull()

    // Advance demo download ticks -> State 4 (verified)
    await act(async () => {
      vi.advanceTimersByTime(600)
      await Promise.resolve()
    })
    expect(document.querySelector('[data-slot="upgrade-state-verified"]')).not.toBeNull()

    // Advance 300ms -> State 5 (3-second countdown)
    await act(async () => {
      vi.advanceTimersByTime(350)
      await Promise.resolve()
    })
    expect(document.querySelector('[data-slot="upgrade-state-countdown"]')).not.toBeNull()
    expect(document.querySelector('[data-upgrade-countdown-text]')?.textContent).toContain('3s')

    // Click Cancel escape hatch -> enters safe resting state and NEVER auto-restarts even after 10s
    const executeSpy = vi.spyOn(useAppStore.getState(), 'executeAppUpdateRestart')
    const cancelBtn = document.querySelector<HTMLButtonElement>('[data-upgrade-cancel-countdown-btn]')!
    await act(async () => {
      cancelBtn.click()
    })
    expect(document.querySelector('[data-slot="upgrade-state-ready-manual"]')).not.toBeNull()

    await act(async () => {
      vi.advanceTimersByTime(10_000)
      await Promise.resolve()
    })
    expect(executeSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().appUpdateStage).toBe('ready_manual')
  })

  it('renders State 7 Ed25519 failure / rollback card without raw error codes in primary copy', async () => {
    await act(async () => {
      useAppStore.setState({
        appUpdateStage: 'error',
        appUpdateError: {
          kind: 'signature_invalid',
          message: i18n.t('updates.errorSignature'),
          technicalDetail: 'signature_invalid',
        },
      })
    })
    await renderNode(<UpdateCenterPopover />)

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-updates-badge-btn]')!.click()
    })
    const card = document.querySelector('[data-slot="upgrade-error-card"]')!
    expect(card).not.toBeNull()
    expect(card.getAttribute('data-upgrade-error-kind')).toBe('signature_invalid')
    expect(card.querySelector('[data-upgrade-redownload-btn]')).not.toBeNull()
    expect(card.querySelector('[data-upgrade-tech-details]')).toBeNull()
    // Primary copy never leaks raw enum token before expanding Technical details
    expect(card.textContent).not.toContain('signature_invalid')

    await act(async () => {
      card.querySelector<HTMLButtonElement>('[data-upgrade-tech-details-toggle]')!.click()
    })
    expect(card.querySelector('[data-upgrade-tech-details]')?.textContent).toContain('signature_invalid')
  })

  it('renders State 6 safe banner with 5s auto-fade vs Fail-Closed pinned banner with Inspect now jump', async () => {
    vi.useFakeTimers()
    await act(async () => {
      useAppStore.setState({
        resumeBanner: {
          version: '0.3.5',
          restoredSessionCount: 3,
          failClosedCount: 0,
          firstNeedsYouId: null,
          dismissed: false,
        },
      })
    })
    await renderNode(<UpdateResumeBanner />)

    const safeBanner = container!.querySelector('[data-slot="update-resume-banner"]')!
    expect(safeBanner).not.toBeNull()
    expect(safeBanner.getAttribute('data-resume-mode')).toBe('safe')
    expect(safeBanner.querySelector('[data-resume-inspect-btn]')).toBeNull()

    // Safe banner auto-fades after 5s
    await act(async () => {
      vi.advanceTimersByTime(5_100)
    })
    expect(container!.querySelector('[data-slot="update-resume-banner"]')).toBeNull()

    // Fail-closed banner stays pinned indefinitely and jumps to NeedsYouView highlighting target item
    await act(async () => {
      useAppStore.setState({
        activeView: 'chat',
        recoveryQueue: null,
        resumeBanner: {
          version: '0.3.5',
          restoredSessionCount: 2,
          failClosedCount: 2,
          firstNeedsYouId: 'ny-rec-1',
          dismissed: false,
        },
      })
    })
    await act(async () => {
      vi.advanceTimersByTime(15_000)
    })
    const pinned = container!.querySelector('[data-slot="update-resume-banner"]')!
    expect(pinned).not.toBeNull()
    expect(pinned.getAttribute('data-resume-mode')).toBe('fail-closed')

    const inspectBtn = pinned.querySelector<HTMLButtonElement>('[data-resume-inspect-btn]')!
    await act(async () => {
      inspectBtn.click()
    })
    expect(useAppStore.getState().activeView).toBe('needs-you')
    expect(useAppStore.getState().highlightedNeedsYouId).toBe('ny-rec-1')
  })

  it('keeps countdown stage on duplicate staged_verified events and blocks reentrant executeAppUpdateRestart calls', async () => {
    const stagedStatus = {
      current_version: '0.2.0',
      phase: { kind: 'staged_verified' as const, target_version: '0.3.5', binary_digest: 'a'.repeat(64) },
      trial_timeout_ms: 30_000,
      updated_at_ms: Date.now(),
      snapshot_precheck: null,
    }
    await act(async () => {
      useAppStore.setState({
        appUpdateStage: 'countdown',
        appUpdateCountdownSec: 2,
        upgradeStatus: stagedStatus,
      })
      useAppStore.getState().onAppUpdateProgressEvent({
        status: stagedStatus,
        downloaded_bytes: 1_000,
        total_bytes: 1_000,
        timestamp_ms: Date.now(),
      })
    })
    expect(useAppStore.getState().appUpdateStage).toBe('countdown')
    expect(useAppStore.getState().appUpdateCountdownSec).toBe(2)

    const client = useAppStore.getState().client
    let resolveNative!: (v: CommandResponse) => void
    const nativeSpy = vi.spyOn(client, 'nativeCommand').mockImplementation(
      () => new Promise<CommandResponse>((resolve) => { resolveNative = resolve }),
    )

    let firstPromise!: Promise<boolean>
    let secondResult!: boolean
    await act(async () => {
      firstPromise = useAppStore.getState().executeAppUpdateRestart()
      secondResult = await useAppStore.getState().executeAppUpdateRestart()
    })
    expect(secondResult).toBe(false)
    expect(nativeSpy).toHaveBeenCalledTimes(1)

    await act(async () => {
      resolveNative({
        op: 'app_update_restart_prepared',
        target_version: '0.3.5',
        binary_digest: 'a'.repeat(64),
        snapshot_precheck: {
          verified: true,
          main_db_bytes: 1_024,
          required_disk_bytes: 4_096,
          available_disk_bytes: 1_000_000,
          has_wal_digest: true,
          has_shm_digest: true,
        },
      })
      await firstPromise
    })
  })

  it('renders 0% (never fabricated 66%) in DiagnosticsUpdatesTab when download total_bytes is missing', async () => {
    const downloadingStatus = {
      current_version: '0.2.0',
      phase: { kind: 'downloading' as const, target_version: '0.3.5', started_at_ms: Date.now() },
      trial_timeout_ms: 30_000,
      updated_at_ms: Date.now(),
      snapshot_precheck: null,
    }
    await act(async () => {
      useAppStore.setState({
        upgradeStatus: downloadingStatus,
        appUpdateStage: 'downloading',
        appUpdateProgress: {
          status: downloadingStatus,
          downloaded_bytes: 4096,
          total_bytes: null,
          timestamp_ms: Date.now(),
        },
      })
    })
    await renderNode(<DiagnosticsUpdatesTab onCloseDialog={() => {}} />)
    await flush()

    const progressCard = container!.querySelector('[data-slot="upgrade-download-progress"]')!
    expect(progressCard).not.toBeNull()
    expect(progressCard.querySelector('[data-upgrade-download-pct]')?.textContent).toBe('0%')
    expect(progressCard.querySelector('[role="progressbar"]')?.getAttribute('aria-valuenow')).toBe('0')
    expect(progressCard.textContent).not.toContain('66%')
  })

  it('drops late downloading/staged_verified events after cancel, maps countdownCancelled staged_verified to ready_manual, and projects cold-start staged_verified in UpdateCenterPopover', async () => {
    const now = Date.now()
    const dlStatus = {
      current_version: '0.2.0',
      phase: { kind: 'downloading' as const, target_version: '0.3.5', started_at_ms: now },
      trial_timeout_ms: 30_000,
      updated_at_ms: now,
      snapshot_precheck: null,
    }
    const stagedStatus = {
      current_version: '0.2.0',
      phase: { kind: 'staged_verified' as const, target_version: '0.3.5', binary_digest: 'b'.repeat(64) },
      trial_timeout_ms: 30_000,
      updated_at_ms: now,
      snapshot_precheck: null,
    }

    // 1. Cancel download -> late downloading & staged_verified events must be suppressed (no resurrection / no verified deadlock)
    await act(async () => {
      await useAppStore.getState().checkAppUpdate()
      await useAppStore.getState().startAppUpdateDownload()
      await useAppStore.getState().cancelAppUpdateDownload()
      useAppStore.getState().onAppUpdateProgressEvent({
        status: dlStatus,
        downloaded_bytes: 512,
        total_bytes: 1_000,
        timestamp_ms: now + 10,
      })
      useAppStore.getState().onAppUpdateProgressEvent({
        status: stagedStatus,
        downloaded_bytes: 1_000,
        total_bytes: 1_000,
        timestamp_ms: now + 20,
      })
    })
    expect(useAppStore.getState().appUpdateStage).toBe('available')

    // 2. When countdownCancelled is true (not downloadSuppressed), staged_verified must enter ready_manual (never verified deadlock)
    await act(async () => {
      await useAppStore.getState().startAppUpdateDownload()
      useAppStore.getState().cancelAppUpdateCountdown()
      useAppStore.setState({ appUpdateStage: 'downloading' })
      useAppStore.getState().onAppUpdateProgressEvent({
        status: stagedStatus,
        downloaded_bytes: 1_000,
        total_bytes: 1_000,
        timestamp_ms: now + 30,
      })
    })
    expect(useAppStore.getState().appUpdateStage).toBe('ready_manual')

    // 3. Cold start with only upgradeStatus.phase = staged_verified and appUpdateStage = 'idle'
    await act(async () => {
      useAppStore.setState({
        appUpdateStage: 'idle',
        appUpdateInfo: null,
        upgradeStatus: stagedStatus,
      })
    })
    await renderNode(<UpdateCenterPopover />)
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-updates-badge-btn]')!.click()
    })
    expect(document.querySelector('[data-slot="upgrade-state-ready-manual"]')).not.toBeNull()
    expect(document.querySelector('[data-upgrade-restart-now-btn]')).not.toBeNull()
  })
})

describe('W34A Pillar 2: Honest 3-State Quotas, Pricing & HexCliStatusCard', () => {
  it('renders verified_live bar thresholds, PAYG without progress bars (UnknownPricing honest), unknown without 0%/100% bars, and keeps local_spend_guard isolated', async () => {
    const now = Date.now()
    const backends: AgentBackendStatus[] = [
      makeBackend({ backend_id: 'claude_code', display_name: 'Claude Code', kind: 'cli' }),
      makeBackend({ backend_id: 'openai_direct', display_name: 'OpenAI Direct', kind: 'direct_llm' }),
      makeBackend({
        backend_id: 'codex_cli',
        display_name: 'Codex CLI',
        kind: 'cli',
        ui_status: { primary: 'unauthenticated', sub_badges: [] },
        orthogonal: {
          installation: { kind: 'available', resolved_path: null, version: '1.0.0' },
          auth: 'signed_out',
          protocol: { kind: 'cli' },
          driver_version: '1.0.0',
          privilege_boundary: 'local_user_privilege',
          inspected_at_ms: now,
        },
      }),
    ]
    const quotaWindows: QuotaWindow[] = [
      {
        backend_id: 'claude_code',
        pool_ref: 'claude_pro',
        metric: 'messages',
        window_id: '5h',
        duration_s: 18_000,
        remaining_bps: 1_500, // 15% -> orange threshold (11-20%)
        reset_at_ms: now + 3_600_000,
        observed_at_ms: now,
        valid_until_ms: now + 60_000,
        source: 'provider_http_headers',
        trust_tier: 'authoritative',
        enforcement: 'soft_warn',
      },
      {
        backend_id: null,
        pool_ref: 'local_spend_guard',
        metric: 'daily_spend_guardrail',
        window_id: 'utc_day_settled',
        remaining_bps: null,
        reset_at_ms: now + 10_000,
        observed_at_ms: now,
        source: 'local_turn_spend',
        trust_tier: 'local_ledger',
        enforcement: 'soft_warn',
      },
    ]
    const usageReport = makeUsageReport('twenty_four_hours', [
      {
        dimension: 'backend_model',
        row_key: 'openai_direct:custom-relay',
        label: 'custom-relay',
        backend_id: 'openai_direct',
        model_id: 'custom-relay',
        input_tokens: 1_000,
        output_tokens: 500,
        cache_read_tokens: 0,
        active_generation_ms: 1_200,
        cache_hit_ratio: null,
        avg_tok_per_sec: 40,
        billing: { kind: 'api_metered_usd', usd: null },
        source: 'exact',
      },
    ])

    await act(async () => {
      useAppStore.setState({ backends, quotaWindows, usageReport })
    })
    await renderNode(<UsageAnalyticsTab />)
    await flush()

    // local_spend_guard is strictly excluded from vendor cards
    expect(container!.querySelector('[data-subscription-quota-card="local_spend_guard"]')).toBeNull()

    // verified_live card renders 15% with orange bar tone
    const liveCard = container!.querySelector('[data-subscription-quota-card="claude_code"]')!
    expect(liveCard.getAttribute('data-quota-state')).toBe('verified_live')
    expect(liveCard.querySelector('[data-quota-fill-bar]')?.className).toContain('bg-orange')
    expect(liveCard.textContent).toContain('15%')

    // PAYG card renders ZERO progress bars and displays honest UnknownPricing message (no $0.00)
    const paygCard = container!.querySelector('[data-subscription-quota-card="openai_direct"]')!
    expect(paygCard.getAttribute('data-quota-state')).toBe('payg')
    expect(paygCard.querySelector('[role="progressbar"]')).toBeNull()
    expect(paygCard.textContent).toContain('Price unknown · Tokens only')
    expect(paygCard.textContent).not.toContain('$0.00')

    // Unknown signed-out card renders ZERO progress bars and includes "Sign in →"
    const unknownCard = container!.querySelector('[data-subscription-quota-card="codex_cli"]')!
    expect(unknownCard.getAttribute('data-quota-state')).toBe('unknown')
    expect(unknownCard.querySelector('[role="progressbar"]')).toBeNull()
    expect(unknownCard.querySelector('[data-quota-sign-in-link]')).not.toBeNull()
  })

  it('labels 7d/30d PAYG spend with exact window (never Today) and preserves known pricing when attribution switches to bot_or_group', async () => {
    const backends: AgentBackendStatus[] = [
      makeBackend({ backend_id: 'openai_direct', display_name: 'OpenAI Direct', kind: 'direct_llm' }),
    ]
    const meteredRow = {
      dimension: 'backend_model' as const,
      row_key: 'openai_direct:gpt-5',
      label: 'gpt-5',
      backend_id: 'openai_direct',
      model_id: 'gpt-5',
      input_tokens: 10_000,
      output_tokens: 4_000,
      cache_read_tokens: 0,
      active_generation_ms: 3_000,
      cache_hit_ratio: null,
      avg_tok_per_sec: 55,
      billing: { kind: 'api_metered_usd' as const, usd: 12.34 },
      source: 'exact' as const,
    }
    const report7d = makeUsageReport('seven_days', [meteredRow])
    const report30d = makeUsageReport('thirty_days', [{ ...meteredRow, billing: { kind: 'api_metered_usd', usd: 45.67 } }])
    const botGroupReport = makeUsageReport('seven_days', [
      {
        ...meteredRow,
        dimension: 'bot_or_group',
        row_key: 'bot:architect',
        label: 'Architect',
        backend_id: null,
        model_id: null,
      },
    ])

    await act(async () => {
      useAppStore.setState({
        backends,
        quotaWindows: [],
        usageDimension: 'backend_model',
        usageReport: report7d,
        lastBackendModelUsageReport: report7d,
      })
    })
    await renderNode(<UsageAnalyticsTab />)
    await flush()

    const payg7d = container!.querySelector('[data-subscription-quota-card="openai_direct"]')!
    expect(payg7d.textContent).toContain('7d')
    expect(payg7d.textContent).toContain('$12.34')
    expect(payg7d.textContent).not.toContain('Today')

    await act(async () => {
      useAppStore.setState({ usageReport: report30d, lastBackendModelUsageReport: report30d })
    })
    const payg30d = container!.querySelector('[data-subscription-quota-card="openai_direct"]')!
    expect(payg30d.textContent).toContain('30d')
    expect(payg30d.textContent).toContain('$45.67')
    expect(payg30d.textContent).not.toContain('Today')

    // Switch to bot_or_group attribution (backend_id: null) with cached backend_model report -> keeps known spend
    await act(async () => {
      useAppStore.setState({ usageDimension: 'bot_or_group', usageReport: botGroupReport })
    })
    const paygBotDim = container!.querySelector('[data-subscription-quota-card="openai_direct"]')!
    expect(paygBotDim.textContent).toContain('$45.67')
    expect(paygBotDim.textContent).not.toContain('Price unknown · Tokens only')

    // Even with NO cached backend_model report on bot_or_group dimension -> shows neutral PAYG, NEVER Price unknown
    await act(async () => {
      useAppStore.setState({ lastBackendModelUsageReport: null })
    })
    const paygNoCache = container!.querySelector('[data-subscription-quota-card="openai_direct"]')!
    expect(paygNoCache.textContent).not.toContain('Price unknown · Tokens only')
    expect(paygNoCache.querySelector('[data-quota-payg-neutral]')).not.toBeNull()
  })

  it('HexCliStatusCard renders installed, update_available, not_installed, and expands manual bar on permission failure', async () => {
    await act(async () => {
      useAppStore.setState({
        cliStatus: 'installed',
        refreshCliStatus: async () => 'installed',
      })
    })
    await renderNode(<HexCliStatusCard />)
    await flush()
    expect(container!.querySelector('[data-hex-cli-pill="installed"]')).not.toBeNull()
    expect(container!.querySelector('[data-hex-cli-copy-example-btn]')).not.toBeNull()

    await renderNode(<HexCliStatusCard modeOverride="update_available" installedVersion="0.3.0" bundledVersion="0.3.5" />)
    expect(container!.querySelector('[data-hex-cli-pill="update_available"]')).not.toBeNull()
    expect(container!.querySelector('[data-hex-cli-delta]')?.textContent).toContain('v0.3.0 → v0.3.5')

    // Simulate permission blocked on install -> expands manual fallback command bar
    await act(async () => {
      useAppStore.setState({
        cliStatus: 'available',
        refreshCliStatus: async () => 'available',
        installCli: async () => 'blocked',
      })
    })
    await renderNode(<HexCliStatusCard />)
    await flush()
    expect(container!.querySelector('[data-hex-cli-pill="not_installed"]')).not.toBeNull()
    expect(container!.querySelector('[data-slot="hex-cli-manual-bar"]')).toBeNull()

    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-hex-cli-install-btn]')!.click()
      await Promise.resolve()
    })
    expect(container!.querySelector('[data-slot="hex-cli-manual-bar"]')).not.toBeNull()
  })
})
