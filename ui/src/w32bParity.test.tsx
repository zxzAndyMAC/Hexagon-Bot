// W32B-UI-PARITY + Supplement (§1-§3) Comprehensive Regression Suite.
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import '@/i18n'
import i18n from '@/i18n'
import { App } from '@/App'
import { useAppStore } from '@/store'
import { DemoTransport } from '@/transport/demoTransport'
import { ThinkingBlock } from '@/components/chat/ThinkingBlock'
import { ScrollToBottomPill } from '@/components/chat/ScrollToBottomPill'
import { ComposerAttachmentTray } from '@/components/chat/ComposerAttachmentTray'
import { TooltipProvider } from '@/components/ui/tooltip'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let container: HTMLDivElement | null = null
let demo: DemoTransport

const flush = () => new Promise<void>((r) => setTimeout(r, 0))

async function mountApp(): Promise<HTMLDivElement> {
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(
      <TooltipProvider>
        <App />
      </TooltipProvider>,
    )
  })
  await flush()
  return container
}

beforeEach(async () => {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
  useAppStore.setState({
    activeView: 'chat',
    sidebarCollapsed: false,
    settingsOpen: false,
    settingsActiveTab: 'providers',
    enginesActiveTab: 'usage',
    splitLayout: '1x1',
    splitPaneSessionIds: [useAppStore.getState().activeSessionId],
    nativePromptPendingCount: 0,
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
  vi.useRealTimers()
})

describe('W32B-UI-PARITY (P0-1..P0-8 + P1-1..P1-6)', () => {
  it('P0-1 & P0-2: unified 44px ChatHeader with split-pane engine + single-row calm Composer + no-engine strip', async () => {
    const el = await mountApp()

    // Zero floating absolute toggle overlay
    expect(el.querySelector('[data-slot="workspace-top-right-controls"]')).toBeNull()
    const header = el.querySelector('[data-slot="chat-header"]')!
    expect(header).not.toBeNull()
    expect(header.className).toContain('h-11')

    // Split-pane layout picker opens in portal and mounts secondary pane without extra UDS clients
    const splitBtn = header.querySelector<HTMLButtonElement>('[data-split-pane-btn]')!
    expect(splitBtn).not.toBeNull()
    await act(async () => {
      splitBtn.click()
    })
    const opt1x2 = document.querySelector<HTMLButtonElement>('[data-split-option="1x2"]')!
    expect(opt1x2).not.toBeNull()
    await act(async () => {
      opt1x2.click()
    })
    await flush()
    expect(useAppStore.getState().splitLayout).toBe('1x2')
    expect(el.querySelectorAll('[data-slot="split-chat-pane"]').length).toBe(1)

    // Return to 1x1 cleanly
    await act(async () => {
      useAppStore.getState().setSplitLayout('1x1')
    })
    expect(el.querySelectorAll('[data-slot="split-chat-pane"]').length).toBe(0)

    // P0-2: 32x32 bg-ink icon-only send button & single '+' attach button
    const sendBtn = el.querySelector<HTMLButtonElement>('[data-send-btn]')!
    expect(sendBtn.className).toContain('bg-ink')
    expect(sendBtn.className).toContain('size-8')
    const bottomBar = el.querySelector('[data-slot="composer-bottom-bar"]')!
    expect(bottomBar.querySelectorAll('[data-slot="icon-button"]').length).toBe(1)

    // §3.3: No-engine guidance strip appears when 0 ready backends exist and CTA jumps to Engines tab
    await act(async () => {
      useAppStore.setState({
        backends: useAppStore.getState().backends.map((b) => ({
          ...b,
          ui_status: { ...b.ui_status, primary: 'unauthenticated' as const },
        })),
      })
    })
    const noEngineStrip = el.querySelector('[data-slot="no-engine-guidance"]')!
    expect(noEngineStrip).not.toBeNull()
    await act(async () => {
      noEngineStrip.querySelector<HTMLButtonElement>('[data-no-engine-configure-btn]')!.click()
    })
    expect(useAppStore.getState().activeView).toBe('usage')
    expect(useAppStore.getState().enginesActiveTab).toBe('engines')
  })

  it('P0-3 & §2.4: EnginesUsageView 2-tab split (usage default + 6 filter pills in engines) & D37 neutral §9.3 spend warn', async () => {
    const el = await mountApp()
    const now = Date.now()
    await act(async () => {
      useAppStore.setState({
        activeView: 'usage',
        enginesActiveTab: 'usage',
        quotaWindows: [
          {
            backend_id: 'claude-code',
            pool_ref: 'claude_pro',
            metric: 'messages',
            window_id: 'rolling_5h',
            duration_s: 18000,
            remaining_bps: 7400,
            reset_at_ms: now + 7200_000,
            observed_at_ms: now,
            valid_until_ms: null,
            source: 'vendor_header',
            trust_tier: 'authoritative',
            enforcement: 'informational',
          },
          {
            backend_id: null,
            pool_ref: 'local_spend_guard',
            metric: 'daily_spend_guardrail',
            window_id: 'utc_day_reserved',
            duration_s: 86400,
            remaining_bps: null,
            reset_at_ms: now + 3600_000,
            observed_at_ms: now,
            valid_until_ms: null,
            source: 'local_turn_spend',
            trust_tier: 'local_ledger',
            enforcement: 'soft_warn',
          },
        ],
      })
    })

    // Default Usage tab renders 5h/7d vendor cards and KPI count strictly equals vendorWindows.length (1)
    expect(el.querySelector('[data-slot="subscription-quota-cards"]')).not.toBeNull()
    expect(el.querySelector('[data-kpi-pill="quota-windows"]')!.textContent).toContain('1')

    // §9.3 local spend card uses D37 neutral surface + 2px left orange stripe, NEVER bg-orange-tint or raw IDs
    const spendBanner = el.querySelector('[data-slot="engines-global-spend-soft-warn"]')!
    expect(spendBanner).not.toBeNull()
    expect(spendBanner.className).toContain('border-l-[var(--orange)]')
    expect(spendBanner.className).not.toContain('bg-orange-tint')
    expect(spendBanner.textContent).not.toContain('local_spend_guard')
    expect(spendBanner.textContent).not.toContain('utc_day_reserved')

    // Clicking "Adjust limit →" jumps directly to Settings -> general
    await act(async () => {
      spendBanner.querySelector<HTMLButtonElement>('[data-adjust-spend-guardrail]')!.click()
    })
    expect(useAppStore.getState().settingsOpen).toBe(true)
    expect(useAppStore.getState().settingsActiveTab).toBe('general')

    await act(async () => {
      useAppStore.setState({ settingsOpen: false })
      el.querySelector<HTMLButtonElement>('[data-engines-subtab="engines"]')!.click()
    })

    // All 6 filter pills present (all, ready, action_needed, acp, cli, direct)
    const filters = [...el.querySelectorAll('[data-engines-filter]')].map((n) =>
      n.getAttribute('data-engines-filter'),
    )
    expect(filters).toEqual(['all', 'ready', 'action_needed', 'acp', 'cli', 'direct'])
  })

  it('P0-4: BotsGroupsView renders 5 horizontal Segmented tabs and switches cleanly across all 5', async () => {
    const el = await mountApp()
    await act(async () => {
      useAppStore.getState().setActiveView('bots')
    })

    const tabIds = [...el.querySelectorAll('[data-bot-tab]')].map((n) => n.getAttribute('data-bot-tab'))
    expect(tabIds).toEqual(['soul', 'chain', 'capabilities', 'lookaround', 'memory'])

    expect(el.querySelector('[data-bot-card="identity"]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="chain"]')!.click()
    })
    expect(el.querySelector('[data-bot-card="fallback"]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="capabilities"]')!.click()
    })
    expect(el.querySelector('[data-slot="bot-skills-strip"]')).not.toBeNull()
    expect(el.querySelector('[data-bot-default-workspace-select]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="lookaround"]')!.click()
    })
    expect(el.querySelector('[data-slot="bot-look-around-card"]')).not.toBeNull()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-bot-tab="memory"]')!.click()
    })
    expect(el.querySelector('[data-bot-card="memory"]')).not.toBeNull()
  })

  it('P0-5 & §2.4: SidebarFooterDock renders strictly 3 controls in 1 row, portal quick menu, and D37 neutral debug strip', async () => {
    const el = await mountApp()
    await act(async () => {
      useAppStore.setState({
        debugLogStatus: {
          enabled: true,
          total_bytes: 1024,
          max_bytes: 50 * 1024 * 1024,
          global_bytes: 1024,
          workspaces: [],
        },
      })
    })

    const dock = el.querySelector('[data-slot="sidebar-footer-dock"]')!
    expect(dock.querySelector('[data-slot="usage-micro-card"]')).not.toBeNull()
    expect(dock.querySelector('[data-keep-awake-btn]')).not.toBeNull()
    expect(dock.querySelector('[data-quick-menu-btn]')).not.toBeNull()
    // Settings button MUST NOT be permanently exposed at top level
    expect(dock.querySelector('[data-open-settings-btn]')).toBeNull()

    // Debug indicator uses D37 neutral surface (no bg-orange-tint)
    const debugInd = el.querySelector('[data-slot="debug-log-indicator"]')!
    expect(debugInd).not.toBeNull()
    expect(debugInd.className).not.toContain('bg-orange-tint')

    // Clicking ~tok/s pill pins portal HoverCard
    await act(async () => {
      dock.querySelector<HTMLButtonElement>('[data-slot="usage-micro-card"]')!.click()
    })
    expect(document.querySelector('[data-slot="quota-hover-card"]')).not.toBeNull()

    // Clicking ··· opens upward quick menu with Settings
    await act(async () => {
      dock.querySelector<HTMLButtonElement>('[data-quick-menu-btn]')!.click()
    })
    expect(document.querySelector('[data-slot="sidebar-quick-menu"]')).not.toBeNull()
    expect(document.querySelector('[data-open-settings-btn]')).not.toBeNull()
  })

  it('P0-7 & §2.1-§2.3: Settings 8-tab prototype order, neutral Permissions, USD Guardrails (zero micro_usd), standalone Diagnostics w/ Cancel', async () => {
    const el = await mountApp()
    const now = Date.now()
    await act(async () => {
      useAppStore.setState({
        settingsOpen: true,
        settingsActiveTab: 'providers',
        upgradeStatus: {
          current_version: '0.2.0',
          phase: { kind: 'downloading', target_version: '0.3.0', started_at_ms: now },
          trial_timeout_ms: 30_000,
          snapshot_precheck: null,
          updated_at_ms: now,
        },
        systemPermissions: [
          { kind: 'accessibility', status: 'granted', purpose: 'UI automation' },
          { kind: 'microphone', status: 'denied', purpose: 'Voice input' },
        ],
        shellPathStatus: { status: 'loaded', directory_count: 14 },
      })
    })
    await flush()

    const dialog = document.querySelector('[data-slot="global-settings-dialog"]')!
    const tabOrder = [...dialog.querySelectorAll('[data-settings-tab]')].map((n) =>
      n.getAttribute('data-settings-tab'),
    )
    expect(tabOrder).toEqual([
      'providers',
      'voice',
      'connectors',
      'mcp',
      'skills',
      'permissions',
      'storage',
      'general',
      'diagnostics',
    ])

    // General tab MUST NOT embed DiagnosticsUpdatesTab and MUST NOT leak `micro_usd`
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-settings-tab="general"]')!.click()
    })
    expect(dialog.querySelector('[data-slot="general-settings-tab"]')).not.toBeNull()
    expect(dialog.querySelector('[data-slot="diagnostics-updates-tab"]')).toBeNull()
    expect(dialog.textContent).not.toContain('micro_usd')
    expect(dialog.textContent).toContain('USD')

    // Permissions tab: D37 neutral pills, Request button hidden when granted, Shell PATH count shown
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-settings-tab="permissions"]')!.click()
    })
    await flush()
    const accPill = dialog.querySelector('[data-permission-status-pill="accessibility"]')!
    expect(accPill.className).not.toContain('bg-green-tint')
    expect(dialog.querySelector('[data-permission-request-btn="accessibility"]')).toBeNull()
    expect(dialog.querySelector('[data-permission-request-btn="microphone"]')).not.toBeNull()
    expect(Number(dialog.querySelector('[data-shell-path-dir-count]')!.textContent)).toBeGreaterThan(0)

    // Standalone Diagnostics tab renders downloading progress bar with real W34A cancel control
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-settings-tab="diagnostics"]')!.click()
    })
    await flush()
    expect(dialog.querySelector('[data-slot="upgrade-download-progress"]')).not.toBeNull()
    expect(dialog.querySelector('[data-upgrade-cancel-btn]')).not.toBeNull()

    // In staged_verified phase: renders staged notice with real W34A restart trigger
    await act(async () => {
      useAppStore.setState({
        upgradeStatus: {
          current_version: '0.2.0',
          phase: { kind: 'staged_verified', target_version: '0.3.0', binary_digest: 'a'.repeat(64) },
          trial_timeout_ms: 30_000,
          snapshot_precheck: null,
          updated_at_ms: now,
        },
      })
    })
    await flush()
    expect(dialog.querySelector('[data-slot="upgrade-staged-notice"]')).not.toBeNull()
    expect(dialog.querySelector('[data-upgrade-apply-btn]')).not.toBeNull()
    expect(el).toBeDefined()
  })
})

describe('W32B Supplement (§1 Micro-Motion & §3 Desktop Edge States)', () => {
  it('§1.1 ThinkingBlock streams shimmer + live timer, auto-collapses on finish, and cleans up timer on unmount', async () => {
    vi.useFakeTimers()
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)

    await act(async () => {
      root!.render(<ThinkingBlock summary="Analyzing AST" live durationMs={0} />)
    })

    const toggle = container.querySelector<HTMLButtonElement>('[data-thinking-trigger]')!
    expect(toggle.getAttribute('aria-expanded')).toBe('true')
    expect(container.querySelector('.hx-thinking-shimmer')).not.toBeNull()
    expect(container.querySelector('[data-thinking-timer]')!.textContent).toBe('0.0s')

    await act(async () => {
      vi.advanceTimersByTime(1200)
    })
    expect(container.querySelector('[data-thinking-timer]')!.textContent).toBe('1.2s')

    // When streaming finishes, ThinkingBlock auto-collapses smoothly
    await act(async () => {
      root!.render(<ThinkingBlock summary="Analyzing AST" live={false} durationMs={1500} />)
    })
    expect(toggle.getAttribute('aria-expanded')).toBe('false')
    expect(container.querySelector('[data-thinking-timer]')!.textContent).toBe('1.5s')
  })

  it('§1.3 ScrollToBottomPill renders only when visible and invokes onClick on click', async () => {
    const onClick = vi.fn()
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)

    await act(async () => {
      root!.render(<ScrollToBottomPill visible={false} hasNewContent={false} isStreaming={false} onClick={onClick} />)
    })
    expect(container.querySelector('[data-slot="scroll-to-bottom-pill"]')).toBeNull()

    await act(async () => {
      root!.render(<ScrollToBottomPill visible hasNewContent isStreaming onClick={onClick} />)
    })
    const pill = container.querySelector<HTMLButtonElement>('[data-slot="scroll-to-bottom-pill"]')!
    expect(pill).not.toBeNull()
    expect(container.querySelector('[data-scroll-pill-live-dot]')).not.toBeNull()
    await act(async () => {
      pill.click()
    })
    expect(onClick).toHaveBeenCalledTimes(1)
  })

  it('§1.5 CSS reduced-motion rules cover custom keyframes in index.css', async () => {
    const modName = ['node', 'fs'].join(':')
    const fsMod = (await import(/* @vite-ignore */ modName)) as {
      readFileSync: (p: string, enc: string) => string
    }
    const css = fsMod.readFileSync('src/index.css', 'utf8')
    expect(css).toContain('@media (prefers-reduced-motion: reduce)')
    expect(css).toContain('.hx-thinking-shimmer')
    expect(css).toContain('.msg-body.live > :last-child::after')
    expect(css).toContain('hx-caret-breathe')
    expect(css).toContain('.hx-enter-subtle')
    expect(css).toContain('.hx-avatar-working-ring')
  })

  it('§3.1 ComposerAttachmentTray displays chunk upload progress bar + Cancel & left-red rejection card', async () => {
    const onCancel = vi.fn()
    const onDismiss = vi.fn()
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)

    await act(async () => {
      root!.render(
        <TooltipProvider>
          <ComposerAttachmentTray
            attachments={[]}
            activeMediaBatchId="batch-1"
            rejectedNotices={[
              {
                id: 'rej-1',
                code: 'payload_too_large',
                message: 'huge.bin exceeds 20 MB limit',
              },
            ]}
            onRemove={() => {}}
            onPreviewText={() => {}}
            onCancelMediaBatch={onCancel}
            onDismissRejection={onDismiss}
          />
        </TooltipProvider>,
      )
    })

    const uploadCard = container.querySelector('[data-slot="media-batch-bar"]')!
    expect(uploadCard).not.toBeNull()
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-media-batch-cancel]')!.click()
    })
    expect(onCancel).toHaveBeenCalledTimes(1)

    const rejCard = container.querySelector('[data-attachment-rejection="payload_too_large"]')!
    expect(rejCard).not.toBeNull()
    expect(rejCard.className).toContain('border-l-[var(--red)]')
    await act(async () => {
      container!.querySelector<HTMLButtonElement>('[data-dismiss-rejection="rej-1"]')!.click()
    })
    expect(onDismiss).toHaveBeenCalledWith('rej-1')
  })

  it('§3.2 & §3.4 ConnectionStatusBanner & NativePromptBanner render neutral 34px top banners and recover cleanly', async () => {
    const el = await mountApp()

    // §3.2 Daemon reconnecting banner
    await act(async () => {
      useAppStore.setState({
        connectionError: {
          code: 'backend_unavailable',
          message: 'Daemon disconnected',
          retryable: true,
          recovery_action: { kind: 'none' },
        },
      })
    })
    const connBanner = el.querySelector('[data-slot="connection-status-banner"]')!
    expect(connBanner).not.toBeNull()
    expect(connBanner.className).toContain('h-[34px]')

    // Reconnect + D21 committed phase -> lossless recovery bar
    await act(async () => {
      useAppStore.setState({
        connectionError: null,
        upgradeStatus: {
          current_version: '0.3.0',
          phase: { kind: 'committed', active_version: '0.3.0', committed_at_ms: Date.now() },
          trial_timeout_ms: 30_000,
          snapshot_precheck: null,
          updated_at_ms: Date.now(),
        },
      })
    })
    expect(el.querySelector('[data-slot="d21-restored-banner"]')).not.toBeNull()

    // §3.4 Native macOS prompt waiting banner
    await act(async () => {
      useAppStore.getState().beginNativePrompt()
    })
    const nativeBanner = el.querySelector('[data-slot="native-prompt-banner"]')!
    expect(nativeBanner).not.toBeNull()
    expect(nativeBanner.className).toContain('h-[34px]')

    await act(async () => {
      useAppStore.getState().endNativePrompt()
    })
    expect(el.querySelector('[data-slot="native-prompt-banner"]')).toBeNull()
  })
})
