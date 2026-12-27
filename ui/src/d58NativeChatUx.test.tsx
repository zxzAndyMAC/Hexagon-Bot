// D58-UI Comprehensive Regression Suite (Demo v3.7.1 Stage 2B · All 7 Deliverables + 7-Locale Parity)
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { AgentBackendStatus, ResolvedModelSelection, TimelineEntry } from '@hexagon/protocol-ts'
import { GlobalSettingsDialog } from '@/components/shell/GlobalSettingsDialog'
import { SidebarFooterDock } from '@/components/shell/SidebarFooterDock'
import { RightWorkbench } from '@/components/shell/RightWorkbench'
import { ChatHeader } from '@/components/chat/ChatHeader'
import { ChatWorkspacePopover } from '@/components/chat/ChatHeaderPopovers'
import { ChatWelcomeState } from '@/components/chat/ChatWelcomeState'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { StructuredErrorCard } from '@/components/chat/StructuredErrorCard'
import { UnifiedModelPickerPopover } from '@/components/chat/UnifiedModelPickerPopover'
import { ChatView } from '@/components/views/ChatView'
import { CreateBotForGroupDialog } from '@/components/bots/CreateBotForGroupDialog'
import { ComposeAssembleBar } from '@/components/bots/ComposeAssembleBar'
import { EnginesToolbarAndUpdates } from '@/components/views/EnginesToolbarAndUpdates'
import { EnginesUsageView } from '@/components/views/EnginesUsageView'
import { EnginesCatalogTab } from '@/components/engines/EnginesCatalogTab'
import { SystemPermissionsTab } from '@/components/settings/SystemPermissionsTab'
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { IconButton } from '@/components/ui/icon-button'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ToastHost } from '@/components/ToastHost'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'
import { computeCascaderPortalStyle, isBackendReady } from '@/components/ui/routeCascaderHelpers'
import { resolveAuthoritativeDefaultEffort, resolveVendorReasoning, toDaemonWireEffort } from '@/lib/vendorReasoning'
import { clearBotReasoningPref, getBotReasoningPref, setBotReasoningPref } from '@/lib/botReasoningPrefs'
import { saveBotPrimaryRoute } from '@/lib/botRoutePersistence'
import { parseStructuredChatError } from '@/lib/formatProtocolError'
import { shouldRouteAppSettingsNative } from '@/transport/nativeCommandRouting'
import { DemoTransport } from '@/transport/demoTransport'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import jaLocale from '@/i18n/locales/ja.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import ptLocale from '@/i18n/locales/pt.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let demo: DemoTransport

async function setupDemoStore(lang: 'en' | 'zh-CN' = 'en') {
  await i18n.changeLanguage(lang)
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
}

async function mountNode(node: ReactNode) {
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  host?.remove()
  host = document.createElement('div')
  document.body.appendChild(host)
  root = createRoot(host)
  await act(async () => {
    root!.render(
      <TooltipProvider delayDuration={0}>
        {node}
        <ToastHost />
      </TooltipProvider>,
    )
  })
  return host
}

function makeBackend(overrides: Partial<AgentBackendStatus> & { backend_id: string; display_name: string }): AgentBackendStatus {
  const base = useAppStore.getState().backends[0]!
  return {
    ...base,
    ...overrides,
    ui_status: overrides.ui_status ?? { primary: 'ready', sub_badges: [], cooling_down_until_ms: null },
  }
}

beforeEach(() => {
  localStorage.clear()
})

afterEach(async () => {
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  host?.remove()
  host = null
  document.body.innerHTML = ''
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    settingsOpen: false,
    settingsActiveTab: 'general',
    sidecarOpen: false,
    sidecarFullWidth: false,
    activeView: 'chat',
    themePref: 'light',
    sessionErrors: {},
  })
})

describe('D58-1: GlobalSettingsDialog rigid fixed height & tab scroll reset', () => {
  it('locks rigid h-[min(740px,86vh)], shrink-0 bars, independent scroll containers, and resets scrollTop on tab change', async () => {
    await setupDemoStore('en')
    await act(async () => {
      useAppStore.setState({ settingsOpen: true, settingsActiveTab: 'general' })
    })
    await mountNode(<GlobalSettingsDialog />)

    const dialog = document.querySelector<HTMLElement>('[data-slot="global-settings-dialog"]')!
    expect(dialog).not.toBeNull()
    expect(dialog.className).toContain('h-[min(740px,86vh)]')
    expect(dialog.className).not.toContain('max-h-[86vh]')

    const nav = dialog.querySelector<HTMLElement>('nav')!
    expect(nav.className).toContain('min-h-0')
    expect(nav.className).toContain('overflow-y-auto')

    const scrollBox = dialog.querySelector<HTMLElement>('[data-slot="settings-content-scroll"]')!
    expect(scrollBox.className).toContain('min-h-0')
    expect(scrollBox.className).toContain('overflow-y-auto')

    const headerBar = dialog.firstElementChild as HTMLElement
    const footerBar = dialog.lastElementChild as HTMLElement
    expect(headerBar.className).toContain('shrink-0')
    expect(footerBar.className).toContain('shrink-0')

    const scrollSpy = vi.fn()
    scrollBox.scrollTo = scrollSpy
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-settings-tab="permissions"]')!.click()
    })
    expect(scrollSpy).toHaveBeenCalledWith({ top: 0 })
    expect(dialog.querySelector('[data-slot="system-permissions-tab"]')).not.toBeNull()
    expect(dialog.querySelector('[data-slot="native-execution-mode-section"]')).toBeNull()
  })
})

describe('D58-2: Global modal close-button Tooltip root fix', () => {
  it('avoids focusing header close IconButton on open, never opens tooltip on programmatic focus, and opens on hover or keyboard Tab focus', async () => {
    await setupDemoStore('en')
    await mountNode(
      <Dialog open onOpenChange={() => {}}>
        <DialogContent>
          <DialogHeader>
            <DialogTitle>Test Modal</DialogTitle>
            <IconButton data-dialog-close="true" data-test-close label="Close Modal">
              <span>×</span>
            </IconButton>
          </DialogHeader>
          <input data-test-body-input type="text" aria-label="Body input" />
        </DialogContent>
      </Dialog>,
    )

    const closeBtn = document.querySelector<HTMLButtonElement>('[data-test-close]')!
    const bodyInput = document.querySelector<HTMLInputElement>('[data-test-body-input]')!
    expect(document.activeElement).toBe(bodyInput)
    expect(document.activeElement).not.toBe(closeBtn)
    expect(document.querySelector('[data-slot="tooltip-content"]')).toBeNull()

    // Programmatic focus without keyboard Tab must NEVER open the tooltip
    await act(async () => {
      window.dispatchEvent(new MouseEvent('mousedown', { bubbles: true }))
      closeBtn.focus()
    })
    expect(document.querySelector('[data-slot="tooltip-content"]')).toBeNull()

    // Pointer hover opens tooltip via Radix TooltipProvider (respecting delayDuration) and clicking dismisses it cleanly
    const firePointerHover = (target: HTMLElement) => {
      target.dispatchEvent(new MouseEvent('pointerover', { bubbles: true }))
      target.dispatchEvent(new MouseEvent('pointermove', { bubbles: true }))
      target.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }))
    }
    const firePointerLeave = (target: HTMLElement) => {
      target.dispatchEvent(new MouseEvent('pointerout', { bubbles: true }))
      target.dispatchEvent(new MouseEvent('mouseout', { bubbles: true }))
    }

    await act(async () => {
      firePointerHover(closeBtn)
    })
    const hoveredTip = await vi.waitFor(() => {
      const t = document.querySelector('[data-slot="tooltip-content"]')
      if (!t) throw new Error('tooltip not open')
      return t
    })
    expect(hoveredTip.textContent).toContain('Close Modal')

    await act(async () => {
      closeBtn.click()
    })
    expect(document.querySelector('[data-slot="tooltip-content"]')).toBeNull()

    // Leave and re-hover opens tooltip again, then leave closes it cleanly
    await act(async () => {
      firePointerLeave(closeBtn)
      firePointerHover(closeBtn)
    })
    const hoveredAgain = await vi.waitFor(() => {
      const t = document.querySelector('[data-slot="tooltip-content"]')
      if (!t) throw new Error('tooltip not open')
      return t
    })
    expect(hoveredAgain.textContent).toContain('Close Modal')

    await act(async () => {
      firePointerLeave(closeBtn)
    })
    expect(document.querySelector('[data-slot="tooltip-content"]')).toBeNull()

    // Keyboard Tab focus opens tooltip
    await act(async () => {
      closeBtn.blur()
      window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }))
      closeBtn.focus()
    })
    expect(document.querySelector('[data-slot="tooltip-content"]')?.textContent).toContain('Close Modal')
  })
})

describe('D58-3: Quick-menu 3-icon segmented theme radiogroup', () => {
  it('renders light -> dark -> system order, normalizes legacy night to dark, keeps menu open on click, and supports roving Arrow keys', async () => {
    await setupDemoStore('en')
    await act(async () => {
      useAppStore.setState({ themePref: 'night' as never })
    })
    const el = await mountNode(<SidebarFooterDock collapsed={false} />)

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-quick-menu-btn]')!.click()
    })
    const menu = document.querySelector<HTMLElement>('[data-slot="sidebar-quick-menu"]')!
    expect(menu).not.toBeNull()

    const group = menu.querySelector<HTMLElement>('[role="radiogroup"][data-slot="quick-menu-theme-radiogroup"]')!
    const radios = Array.from(group.querySelectorAll<HTMLButtonElement>('[role="radio"]'))
    expect(radios.map((r) => r.getAttribute('data-quick-theme-option'))).toEqual(['light', 'dark', 'system'])
    expect(radios[1].getAttribute('aria-checked')).toBe('true')
    expect(radios[1].tabIndex).toBe(0)
    expect(radios[0].tabIndex).toBe(-1)

    // Clicking 'light' updates theme immediately and KEEPS the quick menu open
    await act(async () => {
      radios[0].click()
    })
    expect(useAppStore.getState().themePref).toBe('light')
    expect(document.querySelector('[data-slot="sidebar-quick-menu"]')).not.toBeNull()

    // ArrowRight moves light -> dark -> system with immediate apply
    await act(async () => {
      radios[0].dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }))
    })
    expect(useAppStore.getState().themePref).toBe('dark')

    await act(async () => {
      radios[1].dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowLeft', bubbles: true }))
    })
    expect(useAppStore.getState().themePref).toBe('light')
  })
})

describe('D58-4: RightWorkbench tab rail, overflow portal menu, dual-state toggles & symmetric ChatHeader', () => {
  it('places + immediately after tab rail, shows overflow ChevronDown portal menu, removes standalone close ×, and eliminates ChatHeader duplicate when expanded', async () => {
    await setupDemoStore('en')
    await act(async () => {
      useAppStore.setState({
        sidecarOpen: true,
        sidecarFullWidth: false,
        workbenchTabs: [
          { id: 't1', kind: 'ide', title: 'Editor 1' },
          { id: 't2', kind: 'diff', title: 'Diff 2' },
          { id: 't3', kind: 'browser', title: 'Browser 3' },
        ],
        activeWorkbenchTabId: 't1',
      })
    })
    const el = await mountNode(<RightWorkbench />)

    const rail = el.querySelector<HTMLElement>('[data-slot="right-workbench-rail"]')!
    const actions = el.querySelector<HTMLElement>('[data-slot="right-workbench-actions"]')!
    expect(rail.querySelector('[data-workbench-add-tab]')).not.toBeNull()
    expect(actions.querySelector('[data-workbench-add-tab]')).toBeNull()
    expect(actions.querySelector('[data-workbench-close-btn]')).toBeNull()
    expect(actions.querySelector('[data-workbench-fullwidth-btn]')).not.toBeNull()
    expect(actions.querySelector('[data-workbench-collapse-btn]')).not.toBeNull()

    // Simulate horizontal overflow -> ChevronDown "All tabs" button appears & opens portal menu
    const tabsEl = el.querySelector<HTMLElement>('[data-slot="right-workbench-tabs"]')!
    Object.defineProperty(tabsEl, 'scrollWidth', { value: 640, configurable: true })
    Object.defineProperty(tabsEl, 'clientWidth', { value: 200, configurable: true })
    await act(async () => {
      window.dispatchEvent(new Event('resize'))
    })
    const allTabsBtn = el.querySelector<HTMLButtonElement>('[data-workbench-all-tabs-btn]')!
    expect(allTabsBtn).not.toBeNull()
    await act(async () => {
      allTabsBtn.click()
    })
    const portalMenu = document.querySelector<HTMLElement>('[data-slot="workbench-all-tabs-menu"]')!
    expect(portalMenu).not.toBeNull()
    expect(portalMenu.parentElement).toBe(document.body)
    expect(portalMenu.querySelectorAll('[data-all-tabs-item]').length).toBe(3)

    // N1: Capture-phase Escape stops propagation, closes menu, and returns focus to all-tabs trigger
    const bubbleEscapeSpy = vi.fn()
    window.addEventListener('keydown', bubbleEscapeSpy, false)
    try {
      await act(async () => {
        window.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true, cancelable: true }))
      })
      expect(document.querySelector('[data-slot="workbench-all-tabs-menu"]')).toBeNull()
      expect(bubbleEscapeSpy).not.toHaveBeenCalled()
      expect(document.activeElement).toBe(allTabsBtn)
    } finally {
      window.removeEventListener('keydown', bubbleEscapeSpy, false)
    }

    // Full-width & collapse toggles
    await act(async () => {
      actions.querySelector<HTMLButtonElement>('[data-workbench-fullwidth-btn]')!.click()
    })
    expect(useAppStore.getState().sidecarFullWidth).toBe(true)

    await act(async () => {
      actions.querySelector<HTMLButtonElement>('[data-workbench-collapse-btn]')!.click()
    })
    expect(useAppStore.getState().sidecarOpen).toBe(false)

    // ChatHeader: shows PanelRightOpen toggle ONLY when collapsed, zero duplicate when expanded
    const st = useAppStore.getState()
    const bot = st.bots[0]!
    const ws = st.boundWorkspaces[0]!
    const renderHeader = () =>
      mountNode(
        <ChatHeader
          sessionId={st.activeSessionId!}
          sessionTitle="Test"
          isColdStart={false}
          isStreaming={false}
          target={{ kind: 'direct_bot', bot_id: bot.bot_id }}
          targetName={bot.display_name}
          activeBot={bot}
          activeGroup={null}
          activeGroupMembers={[]}
          workspace={ws}
          trustedWorkspaces={[ws]}
          isTauriMode={false}
          openPopover={null}
          onOpenPopoverChange={() => {}}
          onPopoverCloseAutoFocus={() => {}}
          onPickTarget={() => {}}
        />,
      )

    const collapsedHeader = await renderHeader()
    expect(collapsedHeader.querySelector('[data-workbench-toggle-btn]')).not.toBeNull()

    await act(async () => {
      useAppStore.setState({ sidecarOpen: true })
    })
    const expandedHeader = await renderHeader()
    expect(expandedHeader.querySelector('[data-workbench-toggle-btn]')).toBeNull()
  })
})

describe('D59 Policy: Direct-by-default native engines, zero ACP/CLI relay UI & preserved sensitive gates', () => {
  it('never gates native_execution_mode as sensitive while keeping L2/spend/launch_at_login gates fail-closed', () => {
    expect(
      shouldRouteAppSettingsNative(
        { native_execution_mode: 'tier1_zero_net_relay' },
        { native_execution_mode: 'tier2_local_login_direct' },
      ),
    ).toBe(false)
    expect(
      shouldRouteAppSettingsNative(null, { native_execution_mode: 'tier2_local_login_direct' }),
    ).toBe(false)
    expect(
      shouldRouteAppSettingsNative(
        { native_execution_mode: 'tier2_local_login_direct' },
        { native_execution_mode: 'tier1_zero_net_relay' },
      ),
    ).toBe(false)
    // Preserved sensitive gates remain fail-closed:
    expect(shouldRouteAppSettingsNative(null, { default_autonomy_tier: 'l2' })).toBe(true)
    expect(shouldRouteAppSettingsNative(null, { launch_at_login: true })).toBe(true)
    expect(
      shouldRouteAppSettingsNative(null, {
        spend_guardrails: {
          daily_warn_micro_usd: null,
          daily_hard_cap_micro_usd: null,
          monthly_hard_cap_micro_usd: null,
          max_tool_steps_per_turn: 32,
          group_loop_breaker_enabled: true,
        },
      }),
    ).toBe(true)
  })

  it('removes native execution mode card & toolbar capsule, and renders ready native CLI/ACP as direct with zero relay hollow rings', async () => {
    await setupDemoStore('en')
    const permEl = await mountNode(<SystemPermissionsTab />)
    expect(permEl.querySelector('[data-slot="native-execution-mode-section"]')).toBeNull()
    expect(permEl.querySelector('[data-native-mode-card]')).toBeNull()
    expect(permEl.querySelector('[data-slot="macos-permissions-section"]')).not.toBeNull()

    const directBackend = makeBackend({
      backend_id: 'codex-cli',
      display_name: 'Codex CLI',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
    })
    const loginNeededBackend = makeBackend({
      backend_id: 'agy-cli',
      display_name: 'Agy CLI',
      kind: 'acp',
      dispatch_readiness: 'needs_login',
      ui_status: { primary: 'unauthenticated', sub_badges: [], cooling_down_until_ms: null },
    })

    const toolbarEl = await mountNode(
      <>
        <EnginesToolbarAndUpdates
          backends={[directBackend, loginNeededBackend]}
          searchQuery=""
          onSearchChange={() => {}}
        />
        <EnginesCatalogTab
          filteredBackends={[directBackend, loginNeededBackend]}
          onOpenGuide={() => {}}
        />
      </>,
    )
    expect(toolbarEl.querySelector('[data-engines-native-mode-capsule]')).toBeNull()
    expect(toolbarEl.querySelector('[data-readiness-dot="hollow"]')).toBeNull()

    const directCard = toolbarEl.querySelector<HTMLElement>('[data-backend-card="codex-cli"]')!
    expect(directCard.querySelector('[data-tone="on"]')).not.toBeNull()
    expect(directCard.querySelector('[data-engine-mode-badge="ready_direct"]')).not.toBeNull()

    const loginCard = toolbarEl.querySelector<HTMLElement>('[data-backend-card="agy-cli"]')!
    expect(loginCard.querySelector('[data-tone="warn"]')).not.toBeNull()
    expect(loginCard.querySelector('[data-tone="on"]')).toBeNull()

    await act(async () => {
      useAppStore.setState({
        backends: [directBackend, loginNeededBackend],
        enginesActiveTab: 'engines',
        enginesFilter: 'ready',
      })
    })
    const usageEl = await mountNode(<EnginesUsageView />)
    expect(usageEl.querySelector('[data-kpi-pill="ready-engines"]')?.textContent).toContain('1/2')
    expect(usageEl.querySelector('[data-kpi-pill="action-needed"]')?.textContent).toContain('1')
    expect(usageEl.querySelector('[data-backend-card="codex-cli"]')).not.toBeNull()
    expect(usageEl.querySelector('[data-backend-card="agy-cli"]')).toBeNull()

    await act(async () => {
      usageEl.querySelector<HTMLButtonElement>('[data-engines-filter="action_needed"]')!.click()
    })
    expect(usageEl.querySelector('[data-backend-card="agy-cli"]')).not.toBeNull()
    expect(usageEl.querySelector('[data-backend-card="codex-cli"]')).toBeNull()
  })
})

describe('D58-6: Rigid-height 3-column cascader, max effort, Offline demo footer & default-bot tauri routing', () => {
  it('computes rigid fixed height, isolates Offline demo footer, resets column scrollTop, supports max effort, and upserts fallback chain in tauri mode', async () => {
    await setupDemoStore('en')

    // Rigid fixed height (never variable maxHeight) + short-viewport bounds clamp
    const fakeBtn = document.createElement('button')
    fakeBtn.getBoundingClientRect = () =>
      ({ top: 500, bottom: 526, left: 40, right: 200, width: 160, height: 26, x: 40, y: 500, toJSON: () => ({}) }) as DOMRect
    const style = computeCascaderPortalStyle(fakeBtn, 600, 360, 'start')
    expect(style.height).toBeTypeOf('number')
    expect(style.maxHeight).toBeUndefined()

    const origInnerHeight = window.innerHeight
    Object.defineProperty(window, 'innerHeight', { value: 380, configurable: true })
    try {
      const margin = 12
      const shortDownBtn = document.createElement('button')
      shortDownBtn.getBoundingClientRect = () =>
        ({ top: 120, bottom: 146, left: 40, right: 200, width: 160, height: 26, x: 40, y: 120, toJSON: () => ({}) }) as DOMRect
      const shortDown = computeCascaderPortalStyle(shortDownBtn, 600, 360, 'start')
      expect(Number(shortDown.top)).toBeGreaterThanOrEqual(margin)
      expect(Number(shortDown.top) + Number(shortDown.height)).toBeLessThanOrEqual(380 - margin)

      const shortUpBtn = document.createElement('button')
      shortUpBtn.getBoundingClientRect = () =>
        ({ top: 260, bottom: 286, left: 40, right: 200, width: 160, height: 26, x: 40, y: 260, toJSON: () => ({}) }) as DOMRect
      const shortUp = computeCascaderPortalStyle(shortUpBtn, 600, 360, 'start')
      expect(Number(shortUp.bottom)).toBeGreaterThanOrEqual(margin)
      expect(Number(shortUp.bottom) + Number(shortUp.height)).toBeLessThanOrEqual(380 - margin)
    } finally {
      Object.defineProperty(window, 'innerHeight', { value: origInnerHeight, configurable: true })
    }

    // Legacy fallback Contract §1.2: unauthenticated & quota_exhausted are NEVER green-dot ready
    const unauthLegacy = makeBackend({
      backend_id: 'legacy-unauth',
      display_name: 'Legacy Unauth',
      dispatch_readiness: null,
      ui_status: { primary: 'unauthenticated', sub_badges: [], cooling_down_until_ms: null },
    })
    const quotaLegacy = makeBackend({
      backend_id: 'legacy-quota',
      display_name: 'Legacy Quota',
      dispatch_readiness: null,
      ui_status: { primary: 'quota_exhausted', sub_badges: [], cooling_down_until_ms: null },
    })
    expect(isBackendReady(unauthLegacy)).toBe(false)
    expect(isBackendReady(quotaLegacy)).toBe(false)

    // max effort wire mapping
    const maxModel = {
      id: 'claude-opus-5-5',
      display_name: 'Claude Opus 5.5',
      effort_spec: { kind: 'levels' as const, values: ['low', 'medium', 'high', 'xhigh', 'max'], default_value: 'high' },
    }
    expect(toDaemonWireEffort(maxModel, 'max')).toBe('max')
    const spec = resolveVendorReasoning(maxModel, 'claude-code', 'anthropic')
    expect(spec.tiers.some((t) => t.value === 'max')).toBe(true)

    const agyBackend = makeBackend({
      backend_id: 'agy',
      display_name: 'Agy',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
      available_models: ['gemini-4-neon', 'gemini-pro-orchestrator-neon'],
      model_descriptors: [
        {
          id: 'gemini-4-neon',
          display_name: 'Gemini Neon',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high', 'xhigh', 'max'], default_value: 'high' },
        },
        {
          id: 'gemini-pro-orchestrator-neon',
          display_name: 'Orchestrator (Neon)',
          effort_spec: { kind: 'unsupported' },
        },
      ],
    })
    const demoBackend = makeBackend({
      backend_id: 'offline-demo',
      display_name: 'Offline demo',
      kind: 'cli',
      dispatch_readiness: 'ready_demo',
      available_models: ['offline/backup'],
      model_descriptors: [{ id: 'offline/backup', display_name: 'Offline demo', effort_spec: { kind: 'unsupported' } }],
    })

    const cascaderEl = await mountNode(
      <RouteTargetCascader
        variant="capsule"
        backends={[demoBackend, agyBackend]}
        backendId="agy"
        modelId="gemini-pro-orchestrator-neon"
        effort={null}
        open
        onOpenChange={() => {}}
        onChange={() => {}}
      />,
    )

    // Fixed-reasoning model omits 3rd capsule effort segment
    expect(cascaderEl.querySelector('[data-cascader-trigger-effort]')).toBeNull()

    const portal = document.querySelector<HTMLElement>('[data-route-cascader-portal="true"]')!
    expect(portal.style.height).toBeTruthy()
    const readySection = portal.querySelector<HTMLElement>('[data-cascader-ready-section]')!
    const demoSection = portal.querySelector<HTMLElement>('[data-cascader-demo-section]')!
    expect(readySection.querySelector('[data-cascader-agent="agy"]')).not.toBeNull()
    expect(readySection.querySelector('[data-cascader-agent="offline-demo"]')).toBeNull()
    expect(demoSection.querySelector('[data-cascader-agent="offline-demo"]')).not.toBeNull()

    // Verify scroll reset when switching models / agents
    const modelsCol = portal.querySelector<HTMLElement>('[data-cascader-col="models"]')!
    const effortCol = portal.querySelector<HTMLElement>('[data-cascader-col="effort"]')!
    modelsCol.scrollTop = 120
    effortCol.scrollTop = 90
    await act(async () => {
      portal.querySelector<HTMLButtonElement>('[data-cascader-model="agy:gemini-4-neon"]')!.dispatchEvent(
        new MouseEvent('mouseover', { bubbles: true }),
      )
    })
    expect(effortCol.scrollTop).toBe(0)
    expect(portal.querySelector('[data-cascader-effort="max"]')).not.toBeNull()

    await act(async () => {
      portal.querySelector<HTMLButtonElement>('[data-cascader-agent="offline-demo"]')!.click()
    })
    expect(modelsCol.scrollTop).toBe(0)

    // B1: Tauri mode ChatView.handleBackendSelect forks shared chain via saveBotFallbackSlots (<= 32 cap),
    // rebinds ONLY Bot A via upsert_bot, leaves Bot B's shared chain untouched, and sends validated wireEffort
    Object.defineProperty(demo, 'mode', { value: 'tauri', configurable: true })
    try {
      const cmdCalls: Array<{
        op: string
        chain_id?: string | null
        shared?: boolean
        slots?: Array<{ backend_id: string; model_id: string; effort?: string | null }>
        bot_id?: string | null
        effort?: string | null
      }> = []
      const origCmd = demo.command.bind(demo)
      const spy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
        if (req.op === 'upsert_fallback_chain') {
          cmdCalls.push({
            op: req.op,
            chain_id: req.chain_id,
            shared: req.shared,
            slots: req.slots,
          })
        } else if (req.op === 'upsert_bot') {
          cmdCalls.push({ op: req.op, bot_id: req.bot_id })
        } else if (req.op === 'select_turn_model') {
          cmdCalls.push({ op: req.op, effort: req.effort })
        }
        return origCmd(req)
      })
      const st = useAppStore.getState()
      const botA = st.bots[0]!
      const botB = st.bots[1] ?? { ...botA, bot_id: 'bot-peer-b', display_name: 'Peer Bot B' }
      const sharedChainId = botA.fallback_chain_id
      const thirtyTwoPriorSlots = Array.from({ length: 32 }, (_, idx) => ({
        backend_id: 'offline-demo',
        model_id: idx === 0 ? 'offline/backup' : `offline/slot-${idx}`,
        effort: null,
        permission_profile: null,
        health: { kind: 'ready' as const },
      }))
      await act(async () => {
        useAppStore.setState({
          backends: [demoBackend, agyBackend],
          bots: [
            botA,
            { ...botB, fallback_chain_id: sharedChainId },
            ...st.bots.slice(2),
          ],
          fallbackChains: st.fallbackChains.map((c) =>
            c.chain_id === sharedChainId
              ? { ...c, shared: true, slots: thirtyTwoPriorSlots }
              : c,
          ),
        })
      })
      const chatEl = await mountNode(<ChatView />)
      // Authoritative footer reflects Bot A's actual persisted Offline demo chain (never lies showing Agy!)
      expect(chatEl.querySelector('[data-cascader-trigger-model]')?.textContent).toContain('Offline demo')

      await act(async () => {
        chatEl.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
      })
      const chatPortal = document.querySelector<HTMLElement>('[data-slot="backend-popover"]')!
      await act(async () => {
        chatPortal.querySelector<HTMLButtonElement>('[data-cascader-agent="agy"]')!.click()
      })
      await act(async () => {
        chatPortal.querySelector<HTMLButtonElement>('[data-cascader-effort="max"]')!.click()
      })
      expect(cmdCalls.map((c) => c.op)).toEqual([
        'upsert_fallback_chain',
        'upsert_bot',
        'select_turn_model',
      ])
      expect(cmdCalls[0].chain_id).toBeNull()
      expect(cmdCalls[0].shared).toBe(false)
      expect(cmdCalls[0].slots?.length).toBe(1)
      expect(cmdCalls[0].slots?.some((s) => s.backend_id === 'offline-demo')).toBe(false)
      expect(cmdCalls[0].slots?.[0]).toMatchObject({
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        effort: 'max',
        permission_profile: null,
      })
      expect(cmdCalls[1].bot_id).toBe(botA.bot_id)
      expect(cmdCalls[2].effort).toBe('max')
      // Peer Bot B still points to the untouched original shared chain; Bot A has no stale override
      const stateAfter = useAppStore.getState()
      const updatedBotA = stateAfter.bots.find((b) => b.bot_id === botA.bot_id)!
      const peerBotB = stateAfter.bots.find((b) => b.bot_id === botB.bot_id)!
      const origSharedAfter = stateAfter.fallbackChains.find((c) => c.chain_id === sharedChainId)!
      expect(updatedBotA.fallback_chain_id).not.toBe(sharedChainId)
      expect(peerBotB.fallback_chain_id).toBe(sharedChainId)
      expect(origSharedAfter.shared).toBe(true)
      expect(origSharedAfter.slots[0].backend_id).toBe('offline-demo')
      expect(stateAfter.overrideBackendBySession[stateAfter.activeSessionId!]).toBeUndefined()
      spy.mockRestore()
    } finally {
      Object.defineProperty(demo, 'mode', { value: 'demo', configurable: true })
    }
  })

  it('D59 Fixes #1-#3: transactional rollback on error, createManualBot dedicated real chain, sendMessage override guard, and honest default levels effort', async () => {
    await setupDemoStore('en')
    const codexBackend = makeBackend({
      backend_id: 'codex',
      display_name: 'Codex',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
      available_models: ['gpt-6.3-astra', 'gpt-6.2-astra'],
      model_descriptors: [
        {
          id: 'gpt-6.3-astra',
          display_name: 'GPT-6.3-Astra',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high', 'xhigh'], default_value: 'medium' },
        },
        {
          id: 'gpt-6.2-astra',
          display_name: 'GPT-6.2-Astra',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high'], default_value: 'high' },
        },
      ],
    })
    const agyUnknownBackend = makeBackend({
      backend_id: 'agy',
      display_name: 'Agy',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
      available_models: ['gemini-pro-orchestrator-neon'],
      model_descriptors: [
        {
          id: 'gemini-pro-orchestrator-neon',
          display_name: 'Orchestrator (Neon)',
          effort_spec: { kind: 'unknown' },
        },
      ],
    })
    const demoBackend = makeBackend({
      backend_id: 'offline-demo',
      display_name: 'Offline demo',
      kind: 'cli',
      dispatch_readiness: 'ready_demo',
      available_models: ['offline/backup'],
      model_descriptors: [{ id: 'offline/backup', display_name: 'Offline demo', effort_spec: { kind: 'unsupported' } }],
    })

    // Fix #3 pure helper checks
    expect(resolveAuthoritativeDefaultEffort(codexBackend.model_descriptors![0])).toBe('medium')
    expect(
      resolveAuthoritativeDefaultEffort({
        id: 'm-no-def',
        effort_spec: { kind: 'levels', values: ['low', 'high'], default_value: null },
      }),
    ).toBe('low')
    expect(resolveAuthoritativeDefaultEffort(agyUnknownBackend.model_descriptors![0])).toBeNull()
    expect(resolveAuthoritativeDefaultEffort(demoBackend.model_descriptors![0])).toBeNull()
    expect(
      resolveAuthoritativeDefaultEffort({
        id: 'm-budget',
        effort_spec: { kind: 'budget', min: 1024, max: 32768, step: 1024 },
      }),
    ).toBeNull()

    // Fix #3: strictAppliedEffort shows default_value on capsule & highlights Col 3 ONLY for levels; hides for unknown/unsupported
    const levelsEl = await mountNode(
      <RouteTargetCascader
        variant="capsule"
        strictAppliedEffort
        backends={[codexBackend, agyUnknownBackend, demoBackend]}
        backendId="codex"
        modelId="gpt-6.3-astra"
        effort={null}
        open
        onOpenChange={() => {}}
        onChange={() => {}}
      />,
    )
    expect(levelsEl.querySelector('[data-cascader-trigger-effort]')?.textContent).toContain('Med')
    const levelsPortal = document.querySelector<HTMLElement>('[data-route-cascader-portal="true"]')!
    expect(
      levelsPortal.querySelector('[data-cascader-effort="medium"]')?.getAttribute('aria-selected'),
    ).toBe('true')

    const unknownEl = await mountNode(
      <RouteTargetCascader
        variant="capsule"
        strictAppliedEffort
        backends={[codexBackend, agyUnknownBackend, demoBackend]}
        backendId="agy"
        modelId="gemini-pro-orchestrator-neon"
        effort={null}
        onChange={() => {}}
      />,
    )
    expect(unknownEl.querySelector('[data-cascader-trigger-effort]')).toBeNull()

    // Fix #1: saveBotPrimaryRoute emits permission_profile: null when creating fresh slot
    const cmdSpy = vi.spyOn(demo, 'command')
    const st0 = useAppStore.getState()
    const freshBot = { ...st0.bots[0]!, fallback_chain_id: 'chain-nonexistent' }
    await act(async () => {
      await saveBotPrimaryRoute(freshBot, { backendId: 'codex', modelId: 'gpt-6.3-astra', effort: 'high' })
    })
    const savedRouteCall = cmdSpy.mock.calls
      .filter(([r]) => r.op === 'upsert_fallback_chain')
      .pop()![0]
    if (savedRouteCall.op === 'upsert_fallback_chain') {
      expect(savedRouteCall.slots[0].permission_profile).toBeNull()
    }
    cmdSpy.mockRestore()

    // Fix #2: createManualBot binds to first ready non-demo engine with dedicated chain (and fails closed on chain error)
    await act(async () => {
      useAppStore.setState({
        backends: [demoBackend, codexBackend],
        fallbackChains: [
          {
            chain_id: 'chain-offline-demo',
            name: 'Offline demo',
            shared: true,
            slots: [
              {
                backend_id: 'offline-demo',
                model_id: 'offline/backup',
                effort: null,
                permission_profile: null,
                health: { kind: 'ready' },
              },
            ],
            updated_at_ms: Date.now(),
          },
        ],
      })
    })
    const origCmd = demo.command.bind(demo)
    const manualSpy = vi.spyOn(demo, 'command')
    manualSpy.mockImplementationOnce(async () => {
      throw new Error('chain_write_failed')
    })
    let failedBot: unknown = 'unset'
    await act(async () => {
      failedBot = await useAppStore.getState().createManualBot('FailClosed Bot')
    })
    expect(failedBot).toBeNull()
    expect(manualSpy.mock.calls.filter(([r]) => r.op === 'upsert_bot').length).toBe(0)

    manualSpy.mockImplementation(origCmd)
    let createdBot: { bot_id: string; fallback_chain_id: string } | null = null
    await act(async () => {
      createdBot = await useAppStore.getState().createManualBot('Real Engine Bot')
    })
    expect(createdBot).not.toBeNull()
    expect(createdBot!.fallback_chain_id).not.toBe('chain-offline-demo')
    const dedicatedChain = useAppStore
      .getState()
      .fallbackChains.find((c) => c.chain_id === createdBot!.fallback_chain_id)!
    expect(dedicatedChain.shared).toBe(false)
    expect(dedicatedChain.slots[0]).toMatchObject({
      backend_id: 'codex',
      model_id: 'gpt-6.3-astra',
      effort: 'medium',
      permission_profile: null,
    })
    manualSpy.mockRestore()

    // Fix #2 in Tauri mode: failed saveBotFallbackSlots leaves prior (backend, model, effort, override) intact,
    // and sendMessage only clears override when chain/selection matches
    Object.defineProperty(demo, 'mode', { value: 'tauri', configurable: true })
    try {
      const sid = useAppStore.getState().activeSessionId!
      const botA = useAppStore.getState().bots[0]!
      await act(async () => {
        useAppStore.setState((s) => ({
          backends: [demoBackend, codexBackend],
          fallbackChains: [
            ...s.fallbackChains,
            {
              chain_id: 'chain-bot-a-codex',
              name: 'Bot A Codex',
              shared: false,
              slots: [
                {
                  backend_id: 'codex',
                  model_id: 'gpt-6.3-astra',
                  effort: 'medium',
                  permission_profile: null,
                  health: { kind: 'ready' },
                },
              ],
              updated_at_ms: Date.now(),
            },
          ],
          bots: s.bots.map((b) =>
            b.bot_id === botA.bot_id ? { ...b, fallback_chain_id: 'chain-bot-a-codex' } : b,
          ),
          reasoningEffortBySession: { ...s.reasoningEffortBySession, [sid]: 'medium' },
          overrideBackendBySession: {},
        }))
      })

      const failSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
        if (req.op === 'upsert_fallback_chain') {
          throw new Error('simulated_chain_failure')
        }
        return origCmd(req)
      })
      const chatEl = await mountNode(<ChatView />)
      expect(chatEl.querySelector('[data-cascader-trigger-model]')?.textContent).toContain('GPT-6.3-Astra')
      expect(chatEl.querySelector('[data-cascader-trigger-effort]')?.textContent).toContain('Med')

      await act(async () => {
        chatEl.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
      })
      const portal = document.querySelector<HTMLElement>('[data-slot="backend-popover"]')!
      await act(async () => {
        portal.querySelector<HTMLButtonElement>('[data-cascader-model="codex:gpt-6.2-astra"]')!.click()
      })
      // Prior route & effort preserved cleanly; zero optimistic override!
      expect(useAppStore.getState().overrideBackendBySession[sid]).toBeUndefined()
      expect(useAppStore.getState().reasoningEffortBySession[sid]).toBe('medium')
      expect(chatEl.querySelector('[data-cascader-trigger-model]')?.textContent).toContain('GPT-6.3-Astra')
      failSpy.mockRestore()

      // sendMessage override cleanup guard in tauri mode: mismatched override stays; matching override clears
      await act(async () => {
        useAppStore.getState().setSessionBackendOverride(sid, {
          backend_id: 'codex',
          model_id: 'gpt-6.2-astra',
        })
      })
      await act(async () => {
        await useAppStore.getState().sendMessage(sid, 'turn 1 mismatch')
      })
      expect(useAppStore.getState().overrideBackendBySession[sid]).toEqual({
        backend_id: 'codex',
        model_id: 'gpt-6.2-astra',
      })

      await act(async () => {
        useAppStore.getState().setSessionBackendOverride(sid, {
          backend_id: 'codex',
          model_id: 'gpt-6.3-astra',
        })
      })
      await act(async () => {
        await useAppStore.getState().sendMessage(sid, 'turn 2 match')
      })
      expect(useAppStore.getState().overrideBackendBySession[sid]).toBeNull()
    } finally {
      Object.defineProperty(demo, 'mode', { value: 'demo', configurable: true })
    }
  })

  it('D59 Pre-Review P1-P3: rolls back dedicated & forked chains on select_turn_model failure, prioritizes slot0 over stale sessionEffort, and blocks static-heuristic leakage', async () => {
    await setupDemoStore('en')
    const codexBackend = makeBackend({
      backend_id: 'codex',
      display_name: 'Codex',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
      available_models: ['gpt-6.3-astra', 'gpt-6.2-astra', 'gpt-5.4-codex-mini'],
      model_descriptors: [
        {
          id: 'gpt-6.3-astra',
          display_name: 'GPT-6.3-Astra',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high'], default_value: 'high' },
        },
        {
          id: 'gpt-6.2-astra',
          display_name: 'GPT-6.2-Astra',
          effort_spec: { kind: 'levels', values: ['low', 'medium', 'high'], default_value: 'medium' },
        },
        {
          id: 'gpt-5.4-codex-mini',
          display_name: 'GPT-5.4-Codex-Mini',
          effort_spec: { kind: 'unknown' },
        },
      ],
    })
    const demoBackend = makeBackend({
      backend_id: 'offline-demo',
      display_name: 'Offline demo',
      kind: 'cli',
      dispatch_readiness: 'ready_demo',
      available_models: ['offline/backup'],
      model_descriptors: [{ id: 'offline/backup', display_name: 'Offline demo', effort_spec: { kind: 'unsupported' } }],
    })

    // B1 / P3: RouteTargetCascader with strictAppliedEffort suppresses static vendor heuristics for unknown effort_spec:
    // Col 2 renders 'Fixed' (not '5 levels'), Col 3 renders unsupported panel with 0 effort buttons, and both Col 2 click & apply button emit effort: null.
    const onUnknownPick = vi.fn()
    await mountNode(
      <RouteTargetCascader
        variant="capsule"
        strictAppliedEffort
        backends={[codexBackend, demoBackend]}
        backendId="codex"
        modelId="gpt-6.3-astra"
        effort="high"
        open
        onOpenChange={() => {}}
        onChange={onUnknownPick}
      />,
    )
    const p3Portal1 = document.querySelector<HTMLElement>('[data-route-cascader-portal="true"]')!
    const miniOpt = p3Portal1.querySelector<HTMLButtonElement>('[data-cascader-model="codex:gpt-5.4-codex-mini"]')!
    expect(miniOpt.textContent).toContain('Fixed')
    expect(miniOpt.textContent).not.toMatch(/\blevels\b/i)
    await act(async () => {
      miniOpt.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }))
    })
    expect(p3Portal1.querySelector('[data-cascader-effort-unsupported="true"]')).not.toBeNull()
    expect(p3Portal1.querySelectorAll('[data-cascader-effort]').length).toBe(0)
    await act(async () => {
      miniOpt.click()
    })
    expect(onUnknownPick).toHaveBeenCalledTimes(1)
    expect(onUnknownPick).toHaveBeenCalledWith({
      backendId: 'codex',
      modelId: 'gpt-5.4-codex-mini',
      effort: null,
    })

    // Also verify clicking [data-cascader-apply-unsupported] in Col 3 emits effort: null
    const onApplyUnsupported = vi.fn()
    await mountNode(
      <RouteTargetCascader
        variant="capsule"
        strictAppliedEffort
        backends={[codexBackend, demoBackend]}
        backendId="codex"
        modelId="gpt-6.3-astra"
        effort="high"
        open
        onOpenChange={() => {}}
        onChange={onApplyUnsupported}
      />,
    )
    const p3PortalApply = document.querySelector<HTMLElement>('[data-route-cascader-portal="true"]')!
    const miniOptApply = p3PortalApply.querySelector<HTMLButtonElement>('[data-cascader-model="codex:gpt-5.4-codex-mini"]')!
    await act(async () => {
      miniOptApply.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }))
    })
    const applyUnsupportedBtn = p3PortalApply.querySelector<HTMLButtonElement>('[data-cascader-apply-unsupported]')!
    expect(applyUnsupportedBtn).not.toBeNull()
    await act(async () => {
      applyUnsupportedBtn.click()
    })
    expect(onApplyUnsupported).toHaveBeenCalledTimes(1)
    expect(onApplyUnsupported).toHaveBeenCalledWith({
      backendId: 'codex',
      modelId: 'gpt-5.4-codex-mini',
      effort: null,
    })

    const onLevelsPick = vi.fn()
    await mountNode(
      <RouteTargetCascader
        variant="capsule"
        strictAppliedEffort
        backends={[codexBackend, demoBackend]}
        backendId="codex"
        modelId="gpt-5.4-codex-mini"
        effort={null}
        open
        onOpenChange={() => {}}
        onChange={onLevelsPick}
      />,
    )
    const p3Portal2 = document.querySelector<HTMLElement>('[data-route-cascader-portal="true"]')!
    const levelsOpt = p3Portal2.querySelector<HTMLButtonElement>('[data-cascader-model="codex:gpt-6.3-astra"]')!
    await act(async () => {
      levelsOpt.dispatchEvent(new MouseEvent('mouseover', { bubbles: true }))
      levelsOpt.click()
    })
    expect(onLevelsPick).toHaveBeenCalledTimes(1)
    expect(onLevelsPick).toHaveBeenCalledWith({
      backendId: 'codex',
      modelId: 'gpt-6.3-astra',
      effort: 'high',
    })

    // P2b & P1 run in tauri mode
    Object.defineProperty(demo, 'mode', { value: 'tauri', configurable: true })
    try {
      const origCmd = demo.command.bind(demo)
      const sid = useAppStore.getState().activeSessionId!
      const botA = useAppStore.getState().bots[0]!

      // P2b: directBot slot0.effort ('low') overrides stale unscoped reasoningEffortBySession ('high') when sessionSelection is absent
      await act(async () => {
        useAppStore.setState((s) => ({
          backends: [demoBackend, codexBackend],
          fallbackChains: [
            ...s.fallbackChains.filter((c) => c.chain_id !== 'chain-p2b-slot0'),
            {
              chain_id: 'chain-p2b-slot0',
              name: 'Bot A Slot0 Low',
              shared: false,
              slots: [
                {
                  backend_id: 'codex',
                  model_id: 'gpt-6.3-astra',
                  effort: 'low',
                  permission_profile: null,
                  health: { kind: 'ready' },
                },
              ],
              updated_at_ms: Date.now(),
            },
          ],
          bots: s.bots.map((b) =>
            b.bot_id === botA.bot_id ? { ...b, fallback_chain_id: 'chain-p2b-slot0' } : b,
          ),
          activeModelSelectionBySession: {},
          reasoningEffortBySession: { ...s.reasoningEffortBySession, [sid]: 'high' },
        }))
      })
      const pickerEl = await mountNode(
        <UnifiedModelPickerPopover
          sessionId={sid}
          backends={[demoBackend, codexBackend]}
          activeBackend={codexBackend}
          activeModel="gpt-6.3-astra"
          liveTurnActive={false}
          open={false}
          onOpenChange={() => {}}
          onSelect={() => {}}
        />,
      )
      expect(pickerEl.querySelector('[data-cascader-trigger-effort]')?.textContent).toContain('Low')
      expect(pickerEl.querySelector('[data-cascader-trigger-effort]')?.textContent).not.toContain('High')

      // P1(a): In-place dedicated chain mutation rolls back completely when select_turn_model fails
      const dedicatedChain = {
        chain_id: 'chain-ded-p1',
        name: 'Bot A Dedicated P1',
        shared: false,
        slots: [
          {
            backend_id: 'codex',
            model_id: 'gpt-6.3-astra',
            effort: 'medium',
            permission_profile: null,
            health: { kind: 'ready' as const },
          },
        ],
        updated_at_ms: Date.now(),
      }
      const priorSelection: ResolvedModelSelection = {
        session_id: sid,
        bot_id: botA.bot_id,
        rev: dedicatedChain.updated_at_ms,
        saved_backend_id: 'codex',
        saved_model_id: 'gpt-6.3-astra',
        saved_effort: 'medium',
        next_turn_backend_id: 'codex',
        next_turn_model_id: 'gpt-6.3-astra',
        next_turn_effort: 'medium',
        applied_policy: 'next_turn_only',
        resolved_at_ms: dedicatedChain.updated_at_ms,
      }
      // Register dedicatedChain inside DemoTransport too so upsert_fallback_chain updates cleanly
      await act(async () => {
        await demo.command({
          op: 'upsert_fallback_chain',
          chain_id: null,
          name: dedicatedChain.name,
          shared: false,
          slots: dedicatedChain.slots,
        })
      })
      const demoChainsAfterCreate = await demo.query({ op: 'list_fallback_chains' })
      const createdDedicated =
        demoChainsAfterCreate.op === 'fallback_chain_list'
          ? demoChainsAfterCreate.chains.find((c) => c.name === dedicatedChain.name)!
          : dedicatedChain
      const priorSelectionReal: ResolvedModelSelection = {
        ...priorSelection,
        rev: createdDedicated.updated_at_ms,
        resolved_at_ms: createdDedicated.updated_at_ms,
      }
      setBotReasoningPref(botA.bot_id, { backendId: 'codex', modelId: 'gpt-6.3-astra', effort: 'medium' })
      await act(async () => {
        useAppStore.setState((s) => ({
          backends: [demoBackend, codexBackend],
          fallbackChains: [
            ...s.fallbackChains.filter((c) => c.chain_id !== createdDedicated.chain_id),
            createdDedicated,
          ],
          bots: s.bots.map((b) =>
            b.bot_id === botA.bot_id ? { ...b, fallback_chain_id: createdDedicated.chain_id } : b,
          ),
          activeModelSelectionBySession: { [sid]: priorSelectionReal },
          reasoningEffortBySession: { ...s.reasoningEffortBySession, [sid]: 'medium' },
          overrideBackendBySession: { ...s.overrideBackendBySession, [sid]: null },
        }))
      })

      const p1aOps: string[] = []
      const p1aSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
        p1aOps.push(req.op)
        if (req.op === 'select_turn_model') {
          throw new Error('simulated_select_turn_model_failure')
        }
        return origCmd(req)
      })
      const chatElA = await mountNode(<ChatView />)
      await act(async () => {
        chatElA.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
      })
      const portalA = document.querySelector<HTMLElement>('[data-slot="backend-popover"]')!
      await act(async () => {
        portalA.querySelector<HTMLButtonElement>('[data-cascader-model="codex:gpt-6.2-astra"]')!.click()
      })
      p1aSpy.mockRestore()

      expect(p1aOps).toEqual(['upsert_fallback_chain', 'select_turn_model', 'upsert_fallback_chain'])
      const stateAfterA = useAppStore.getState()
      const rolledBackChain = stateAfterA.fallbackChains.find((c) => c.chain_id === createdDedicated.chain_id)!
      expect(rolledBackChain.slots[0]).toMatchObject({
        backend_id: 'codex',
        model_id: 'gpt-6.3-astra',
        effort: 'medium',
      })
      expect(stateAfterA.activeModelSelectionBySession[sid]).toEqual(priorSelectionReal)
      expect(getBotReasoningPref(botA.bot_id)).toMatchObject({
        backendId: 'codex',
        modelId: 'gpt-6.3-astra',
        effort: 'medium',
      })
      expect(stateAfterA.reasoningEffortBySession[sid]).toBe('medium')
      expect(stateAfterA.overrideBackendBySession[sid]).toBeNull()
      expect(chatElA.querySelector('[data-cascader-trigger-model]')?.textContent).toContain('GPT-6.3-Astra')

      // P1(b): Forked shared-chain rebind rolls back bot.fallback_chain_id, prefs, and footer when select_turn_model fails
      const sharedRes = await demo.command({
        op: 'upsert_fallback_chain',
        chain_id: null,
        name: 'Shared Demo P1b',
        shared: true,
        slots: [
          {
            backend_id: 'offline-demo',
            model_id: 'offline/backup',
            effort: null,
            permission_profile: null,
            health: { kind: 'ready' },
          },
        ],
      })
      const sharedChainP1b = sharedRes.op === 'fallback_chain_saved' ? sharedRes.chain : createdDedicated
      clearBotReasoningPref(botA.bot_id)
      await act(async () => {
        useAppStore.setState((s) => ({
          backends: [demoBackend, codexBackend],
          fallbackChains: [
            ...s.fallbackChains.filter((c) => c.chain_id !== sharedChainP1b.chain_id),
            sharedChainP1b,
          ],
          bots: s.bots.map((b) =>
            b.bot_id === botA.bot_id ? { ...b, fallback_chain_id: sharedChainP1b.chain_id } : b,
          ),
          activeModelSelectionBySession: {},
          reasoningEffortBySession: { ...s.reasoningEffortBySession, [sid]: '' },
          overrideBackendBySession: { ...s.overrideBackendBySession, [sid]: null },
        }))
      })

      const p1bOps: string[] = []
      const p1bSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
        p1bOps.push(req.op)
        if (req.op === 'select_turn_model') {
          throw new Error('simulated_select_turn_model_failure_shared')
        }
        return origCmd(req)
      })
      const chatElB = await mountNode(<ChatView />)
      expect(chatElB.querySelector('[data-cascader-trigger-model]')?.textContent).toContain('Offline demo')
      await act(async () => {
        chatElB.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
      })
      const portalB = document.querySelector<HTMLElement>('[data-slot="backend-popover"]')!
      await act(async () => {
        portalB.querySelector<HTMLButtonElement>('[data-cascader-agent="codex"]')!.click()
      })
      await act(async () => {
        portalB.querySelector<HTMLButtonElement>('[data-cascader-model="codex:gpt-6.3-astra"]')!.click()
      })
      p1bSpy.mockRestore()

      expect(p1bOps).toEqual(['upsert_fallback_chain', 'upsert_bot', 'select_turn_model', 'upsert_bot'])
      const stateAfterB = useAppStore.getState()
      const rolledBackBotA = stateAfterB.bots.find((b) => b.bot_id === botA.bot_id)!
      expect(rolledBackBotA.fallback_chain_id).toBe(sharedChainP1b.chain_id)
      expect(getBotReasoningPref(botA.bot_id)).toBeNull()
      expect(stateAfterB.activeModelSelectionBySession[sid]).toBeUndefined()
      expect(stateAfterB.reasoningEffortBySession[sid]).toBe('')
      expect(stateAfterB.overrideBackendBySession[sid]).toBeNull()
      expect(chatElB.querySelector('[data-cascader-trigger-model]')?.textContent).toContain('Offline demo')

      // B2(a): Concurrent switch race — Switch #1 blocks on deferred select_turn_model while Switch #2 succeeds;
      // when Switch #1 later rejects, it triggers ZERO rollback and Switch #2's chain/selection/effort/footer stay intact.
      const agyBackendB2 = makeBackend({
        backend_id: 'agy',
        display_name: 'Agy',
        kind: 'acp',
        dispatch_readiness: 'ready_direct',
        available_models: ['gemini-4-neon'],
        model_descriptors: [
          {
            id: 'gemini-4-neon',
            display_name: 'Gemini Neon',
            effort_spec: { kind: 'levels', values: ['low', 'medium', 'high'], default_value: 'high' },
          },
        ],
      })
      const b2aChainRes = await demo.command({
        op: 'upsert_fallback_chain',
        chain_id: null,
        name: 'Bot A B2a Chain',
        shared: false,
        slots: [
          {
            backend_id: 'codex',
            model_id: 'gpt-6.3-astra',
            effort: 'medium',
            permission_profile: null,
            health: { kind: 'ready' },
          },
        ],
      })
      const b2aChain = b2aChainRes.op === 'fallback_chain_saved' ? b2aChainRes.chain : createdDedicated
      await act(async () => {
        useAppStore.setState((s) => ({
          backends: [demoBackend, codexBackend, agyBackendB2],
          fallbackChains: [
            ...s.fallbackChains.filter((c) => c.chain_id !== b2aChain.chain_id),
            b2aChain,
          ],
          bots: s.bots.map((b) =>
            b.bot_id === botA.bot_id ? { ...b, fallback_chain_id: b2aChain.chain_id } : b,
          ),
          activeModelSelectionBySession: {},
          reasoningEffortBySession: { ...s.reasoningEffortBySession, [sid]: 'medium' },
          overrideBackendBySession: { ...s.overrideBackendBySession, [sid]: null },
        }))
      })

      let rejectSwitch1Select!: (err: Error) => void
      const switch1Deferred = new Promise<never>((_, reject) => {
        rejectSwitch1Select = reject
      })
      let switch1SelectHit = false
      const b2aOps: string[] = []
      const b2aSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
        b2aOps.push(
          req.op === 'upsert_fallback_chain'
            ? `upsert_fallback_chain:${req.slots[0]?.backend_id}:${req.slots[0]?.model_id}`
            : req.op === 'select_turn_model'
              ? `select_turn_model:${req.backend_id}:${req.model_id}`
              : req.op,
        )
        if (req.op === 'select_turn_model' && req.model_id === 'gpt-6.2-astra' && !switch1SelectHit) {
          switch1SelectHit = true
          return switch1Deferred
        }
        return origCmd(req)
      })

      const chatElRace = await mountNode(<ChatView />)
      // Launch Switch #1 (codex:gpt-6.2-astra) — pauses at select_turn_model
      await act(async () => {
        chatElRace.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
      })
      const racePortal1 = document.querySelector<HTMLElement>('[data-slot="backend-popover"]')!
      await act(async () => {
        racePortal1.querySelector<HTMLButtonElement>('[data-cascader-model="codex:gpt-6.2-astra"]')!.click()
        await Promise.resolve()
        await Promise.resolve()
      })
      expect(switch1SelectHit).toBe(true)

      // Launch Switch #2 (agy:gemini-4-neon) while Switch #1 is still pending -> completes cleanly
      await act(async () => {
        chatElRace.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
      })
      const racePortal2 = document.querySelector<HTMLElement>('[data-slot="backend-popover"]')!
      await act(async () => {
        racePortal2.querySelector<HTMLButtonElement>('[data-cascader-agent="agy"]')!.click()
      })
      await act(async () => {
        racePortal2.querySelector<HTMLButtonElement>('[data-cascader-model="agy:gemini-4-neon"]')!.click()
      })

      const opsBeforeReject = b2aOps.length
      // Now reject Switch #1's stale select_turn_model
      await act(async () => {
        rejectSwitch1Select(new Error('stale_switch1_select_failed'))
        await Promise.resolve()
        await Promise.resolve()
        await Promise.resolve()
      })
      b2aSpy.mockRestore()

      // Switch #1 MUST NOT emit any rollback upsert_fallback_chain / upsert_bot!
      expect(b2aOps.slice(opsBeforeReject)).toEqual([])
      const stateAfterRace = useAppStore.getState()
      const chainAfterRace = stateAfterRace.fallbackChains.find((c) => c.chain_id === b2aChain.chain_id)!
      expect(chainAfterRace.slots[0]).toMatchObject({
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        effort: 'high',
      })
      expect(stateAfterRace.activeModelSelectionBySession[sid]).toMatchObject({
        next_turn_backend_id: 'agy',
        next_turn_model_id: 'gemini-4-neon',
        next_turn_effort: 'high',
      })
      expect(stateAfterRace.reasoningEffortBySession[sid]).toBe('high')
      expect(chatElRace.querySelector('[data-cascader-trigger-model]')?.textContent).toContain('Gemini Neon')

      // B2(b): Double-failure honest-footer — initial upsert_fallback_chain succeeds (gpt-6.2-astra),
      // select_turn_model fails, and rollback upsert_fallback_chain ALSO fails -> clear selection/override/effort so footer honestly shows GPT-6.2-Astra.
      const b2bChainRes = await demo.command({
        op: 'upsert_fallback_chain',
        chain_id: null,
        name: 'Bot A B2b Chain',
        shared: false,
        slots: [
          {
            backend_id: 'codex',
            model_id: 'gpt-6.3-astra',
            effort: 'medium',
            permission_profile: null,
            health: { kind: 'ready' },
          },
        ],
      })
      const b2bChain = b2bChainRes.op === 'fallback_chain_saved' ? b2bChainRes.chain : b2aChain
      const priorSelB2b: ResolvedModelSelection = {
        session_id: sid,
        bot_id: botA.bot_id,
        rev: b2bChain.updated_at_ms,
        saved_backend_id: 'codex',
        saved_model_id: 'gpt-6.3-astra',
        saved_effort: 'medium',
        next_turn_backend_id: 'codex',
        next_turn_model_id: 'gpt-6.3-astra',
        next_turn_effort: 'medium',
        applied_policy: 'next_turn_only',
        resolved_at_ms: b2bChain.updated_at_ms,
      }
      await act(async () => {
        useAppStore.setState((s) => ({
          backends: [demoBackend, codexBackend],
          fallbackChains: [
            ...s.fallbackChains.filter((c) => c.chain_id !== b2bChain.chain_id),
            b2bChain,
          ],
          bots: s.bots.map((b) =>
            b.bot_id === botA.bot_id ? { ...b, fallback_chain_id: b2bChain.chain_id } : b,
          ),
          activeModelSelectionBySession: { [sid]: priorSelB2b },
          reasoningEffortBySession: { ...s.reasoningEffortBySession, [sid]: 'medium' },
          overrideBackendBySession: { ...s.overrideBackendBySession, [sid]: null },
        }))
      })

      let upsertCountB2b = 0
      const b2bSpy = vi.spyOn(demo, 'command').mockImplementation(async (req) => {
        if (req.op === 'upsert_fallback_chain') {
          upsertCountB2b += 1
          if (upsertCountB2b === 2) {
            throw new Error('simulated_rollback_chain_failure')
          }
          return origCmd(req)
        }
        if (req.op === 'select_turn_model') {
          throw new Error('simulated_select_failure_b2b')
        }
        return origCmd(req)
      })
      const chatElB2b = await mountNode(<ChatView />)
      await act(async () => {
        chatElB2b.querySelector<HTMLButtonElement>('[data-backend-capsule]')!.click()
      })
      const portalB2b = document.querySelector<HTMLElement>('[data-slot="backend-popover"]')!
      await act(async () => {
        portalB2b.querySelector<HTMLButtonElement>('[data-cascader-model="codex:gpt-6.2-astra"]')!.click()
      })
      b2bSpy.mockRestore()

      expect(upsertCountB2b).toBe(2)
      const stateAfterB2b = useAppStore.getState()
      expect(stateAfterB2b.activeModelSelectionBySession[sid]).toBeUndefined()
      expect(stateAfterB2b.overrideBackendBySession[sid]).toBeNull()
      expect(stateAfterB2b.reasoningEffortBySession[sid]).toBe('')
      expect(chatElB2b.querySelector('[data-cascader-trigger-model]')?.textContent).toContain('GPT-6.2-Astra')
      expect(chatElB2b.querySelector('[data-cascader-trigger-model]')?.textContent).not.toContain('GPT-6.3-Astra')
    } finally {
      Object.defineProperty(demo, 'mode', { value: 'demo', configurable: true })
    }
  })
})

describe('D58-7: Four structured human-readable error cards & historical system_notice parity', () => {
  it('renders all 4 structured cards with 1-click actions, collapsible details, and zero bare BackendUnavailable/PolicyHardRefusal headlines', async () => {
    await setupDemoStore('en')
    const agyBackend = makeBackend({ backend_id: 'agy', display_name: 'Agy', kind: 'acp' })

    const cases = [
      {
        input: {
          code: 'backend_blocked',
          message: 'backend_blocked:agy',
          recovery_action: { kind: 'open_permissions_settings' as const },
          backends: [agyBackend],
        },
        category: 'backend_blocked',
        primary: 'open_permissions_settings',
        secondary: 'open_engines_usage',
      },
      {
        input: {
          code: 'auth_expired',
          message: 'cli_unauthenticated:agy',
          recovery_action: { kind: 'reauthenticate' as const, backend_id: 'agy' },
          backends: [agyBackend],
        },
        category: 'cli_unauthenticated',
        primary: 'open_engines_usage',
        secondary: null,
      },
      {
        input: {
          code: 'policy_hard_refusal',
          message: 'workspace_required:agy',
          recovery_action: { kind: 'bind_workspace' as const },
          backends: [agyBackend],
        },
        category: 'workspace_required',
        primary: 'bind_workspace',
        secondary: null,
      },
      {
        input: {
          code: 'backend_unavailable',
          message: 'backend_transient:agy:gemini-4-neon',
          recovery_action: { kind: 'switch_backend' as const, session_id: 's1' },
          backends: [agyBackend],
        },
        category: 'backend_transient',
        primary: 'retry_last_turn',
        secondary: 'switch_backend',
      },
    ]

    for (const c of cases) {
      const model = parseStructuredChatError(c.input)
      expect(model.category).toBe(c.category)
      expect(model.title).not.toMatch(/BackendUnavailable|PolicyHardRefusal|Tier 1|relay/i)
      expect(model.reason).not.toMatch(/Tier 1|Tier 2|relay/i)

      const onAction = vi.fn()
      const onRetry = vi.fn()
      const el = await mountNode(
        <StructuredErrorCard model={model} canRetryTurn onAction={onAction} onRetryTurn={onRetry} />,
      )
      const card = el.querySelector<HTMLElement>('[data-structured-error-card="true"]')!
      expect(card.getAttribute('data-error-category')).toBe(c.category)
      expect(card.querySelector('[data-error-primary-action]')?.getAttribute('data-error-primary-action')).toBe(c.primary)
      if (c.secondary) {
        expect(card.querySelector('[data-error-secondary-action]')?.getAttribute('data-error-secondary-action')).toBe(c.secondary)
      }
      // Raw code hidden until Technical details expanded
      expect(card.querySelector('[data-structured-error-details]')).toBeNull()
      await act(async () => {
        card.querySelector<HTMLButtonElement>('[data-structured-error-details-trigger]')!.click()
      })
      expect(card.querySelector('[data-inline-error-code]')?.textContent).toContain(c.input.code)
    }

    // B2: Historical/unsafe system_notice safety guard vs trailing unanswered backend_transient notice
    const st = useAppStore.getState()
    const baseSess = st.sessions[0]!
    const sid = baseSess.session_id
    const botId = st.bots[0]!.bot_id
    const now = Date.now()

    const renderNotice = (entry: TimelineEntry, targetSid: string) =>
      mountNode(
        <ChatMessageItem
          entry={entry}
          sessionId={targetSid}
          isGroupChat={false}
          isGroupedContinuation={false}
          spacingClass=""
          spacingKind="first"
          retryPrompt={null}
          liveTurnActive={false}
          switched={false}
          bots={useAppStore.getState().bots}
          resolveBotAvatar={() => undefined}
          backendDisplayName={(id) => id}
          forcedExpandedCalls={{}}
          highlightedCallId={null}
          resolvingToolApprovalId={null}
          onReply={() => {}}
        />,
      )

    const userEntry: TimelineEntry = {
      seq: 1,
      session_id: sid,
      timestamp_ms: now - 3000,
      kind: { kind: 'user_message', text: 'hello', attachments: [], mentions: [] },
    }
    const transientNotice: TimelineEntry = {
      seq: 2,
      session_id: sid,
      timestamp_ms: now - 2000,
      kind: { kind: 'system_notice', code: 'backend_unavailable', message: 'BackendUnavailable', severity: 'alert' },
    }
    const answerEntry: TimelineEntry = {
      seq: 3,
      session_id: sid,
      timestamp_ms: now - 1000,
      kind: {
        kind: 'assistant_message',
        turn_id: 'turn-ans-1',
        attempt_epoch: 1,
        bot_id: botId,
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        text: 'Answered!',
        tool_receipts: [],
      },
    }

    // 1. Trailing unanswered backend_transient notice on active unarchived session (no sessionErrors) -> renders retry button & zero bare enum
    await act(async () => {
      useAppStore.setState({
        sessions: [{ ...baseSess, archived: false }],
        sessionErrors: {},
        snapshots: {
          ...st.snapshots,
          [sid]: {
            ...st.snapshots[sid]!,
            summary: { ...baseSess, archived: false },
            entries: [userEntry, transientNotice],
          },
        },
      })
    })
    const activeTrailingEl = await renderNotice(transientNotice, sid)
    const activeTitle = activeTrailingEl.querySelector<HTMLElement>('[data-structured-error-title]')!
    expect(activeTitle).not.toBeNull()
    expect(activeTitle.textContent).not.toContain('BackendUnavailable')
    expect(activeTrailingEl.querySelectorAll('[data-retry-last-turn-btn]').length).toBe(1)

    // 2. Historical notice prior to an answered turn -> 0 retry buttons
    await act(async () => {
      useAppStore.setState((s) => ({
        snapshots: {
          ...s.snapshots,
          [sid]: { ...s.snapshots[sid]!, entries: [userEntry, transientNotice, answerEntry] },
        },
      }))
    })
    const historicalEl = await renderNotice(transientNotice, sid)
    expect(historicalEl.querySelectorAll('[data-retry-last-turn-btn]').length).toBe(0)

    // 3. Archived session -> 0 retry buttons even on trailing unanswered notice
    await act(async () => {
      useAppStore.setState((s) => ({
        sessions: [{ ...baseSess, archived: true }],
        snapshots: {
          ...s.snapshots,
          [sid]: { ...s.snapshots[sid]!, summary: { ...baseSess, archived: true }, entries: [userEntry, transientNotice] },
        },
      }))
    })
    const archivedEl = await renderNotice(transientNotice, sid)
    expect(archivedEl.querySelectorAll('[data-retry-last-turn-btn]').length).toBe(0)

    // 4. Forbidden codes (unknown_side_effect_in_flight & conflict) -> 0 retry buttons even on active unarchived session
    await act(async () => {
      useAppStore.setState((s) => ({
        sessions: [{ ...baseSess, archived: false }],
        snapshots: {
          ...s.snapshots,
          [sid]: { ...s.snapshots[sid]!, summary: { ...baseSess, archived: false }, entries: [userEntry, transientNotice] },
        },
      }))
    })
    for (const forbiddenCode of ['unknown_side_effect_in_flight', 'conflict'] as const) {
      const forbiddenEntry: TimelineEntry = {
        seq: 2,
        session_id: sid,
        timestamp_ms: now - 2000,
        kind: { kind: 'system_notice', code: forbiddenCode, message: forbiddenCode, severity: 'alert' },
      }
      await act(async () => {
        useAppStore.setState((s) => ({
          snapshots: {
            ...s.snapshots,
            [sid]: { ...s.snapshots[sid]!, entries: [userEntry, forbiddenEntry] },
          },
        }))
      })
      const forbiddenEl = await renderNotice(forbiddenEntry, sid)
      expect(forbiddenEl.querySelectorAll('[data-retry-last-turn-btn]').length).toBe(0)
    }
  })
})

describe('D58-8: 7-locale key parity & zero CJK leakage in en/es/fr/pt', () => {
  it('verifies identical flattened keys across all 7 locales and zero CJK characters in en/es/fr/pt', () => {
    const flatten = (obj: Record<string, unknown>, prefix = ''): Record<string, string> => {
      const out: Record<string, string> = {}
      for (const [k, v] of Object.entries(obj)) {
        const key = prefix ? `${prefix}.${k}` : k
        if (v && typeof v === 'object' && !Array.isArray(v)) {
          Object.assign(out, flatten(v as Record<string, unknown>, key))
        } else {
          out[key] = String(v)
        }
      }
      return out
    }

    const all = {
      en: flatten(enLocale),
      'zh-CN': flatten(zhCnLocale),
      'zh-TW': flatten(zhTwLocale),
      ja: flatten(jaLocale),
      es: flatten(esLocale),
      fr: flatten(frLocale),
      pt: flatten(ptLocale),
    }

    const enKeys = Object.keys(all.en).sort()
    for (const [loc, flat] of Object.entries(all)) {
      expect(Object.keys(flat).sort(), `locale ${loc} key parity`).toEqual(enKeys)
    }

    const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/
    for (const loc of ['en', 'es', 'fr', 'pt'] as const) {
      const leaks = Object.entries(all[loc]).filter(([, v]) => CJK_RE.test(v))
      expect(leaks, `CJK leaks in ${loc}`).toEqual([])
    }
  })
})

describe('V42-C7: Unbound pure-chat honest cwd-only & real HOME isolation disclosures', () => {
  it('renders non-interactive cwd-only and real HOME disclosure in ChatWelcomeState and ChatWorkspacePopover only when unbound', async () => {
    await setupDemoStore('en')
    const st = useAppStore.getState()
    const sid = st.activeSessionId!
    const boundWs = st.boundWorkspaces[0]!

    // 1. Unbound ChatWelcomeState renders honest disclosure with zero interactive controls inside it
    const unboundWelcome = await mountNode(
      <ChatWelcomeState
        workspaceBound={false}
        starters={['Draft a spec']}
        onPickStarter={() => {}}
      />,
    )
    const welcomeNotice = unboundWelcome.querySelector<HTMLElement>('[data-slot="unbound-isolation-notice"]')!
    expect(welcomeNotice).not.toBeNull()
    expect(welcomeNotice.textContent).toContain('real local account')
    expect(welcomeNotice.textContent).toContain('temporary workspace')
    expect(welcomeNotice.textContent).toContain('working folder')
    expect(welcomeNotice.textContent).toContain('unmodified official CLI')
    expect(welcomeNotice.textContent).not.toMatch(/\b(0700|cwd|HOME)\b/)
    expect(
      welcomeNotice.querySelectorAll('button, input, a, [role="radio"], [role="switch"]'),
    ).toHaveLength(0)

    // Bound ChatWelcomeState hides the unbound-only disclosure
    const boundWelcome = await mountNode(
      <ChatWelcomeState
        workspaceBound={true}
        starters={['Inspect repo']}
        onPickStarter={() => {}}
      />,
    )
    expect(boundWelcome.querySelector('[data-slot="unbound-isolation-notice"]')).toBeNull()

    // 2. Unbound ChatWorkspacePopover renders honest disclosure in popover with zero interactive controls inside it
    await mountNode(
      <ChatWorkspacePopover
        open
        sessionId={sid}
        workspace={{ kind: 'unbound' }}
        trustedWorkspaces={[boundWs]}
        isTauriMode={false}
        onOpenChange={() => {}}
        onCloseAutoFocus={() => {}}
      />,
    )
    const popoverNotice = document.querySelector<HTMLElement>('[data-slot="workspace-unbound-isolation-notice"]')!
    expect(popoverNotice).not.toBeNull()
    expect(popoverNotice.textContent).toContain('real local account')
    expect(popoverNotice.textContent).toContain('temporary workspace')
    expect(popoverNotice.textContent).toContain('working folder')
    expect(popoverNotice.textContent).not.toMatch(/\b(0700|cwd|HOME)\b/)
    expect(
      popoverNotice.querySelectorAll('button, input, a, [role="radio"], [role="switch"]'),
    ).toHaveLength(0)

    // Bound ChatWorkspacePopover hides the unbound isolation notice
    await mountNode(
      <ChatWorkspacePopover
        open
        sessionId={sid}
        workspace={boundWs}
        trustedWorkspaces={[boundWs]}
        isTauriMode={false}
        onOpenChange={() => {}}
        onCloseAutoFocus={() => {}}
      />,
    )
    expect(document.querySelector('[data-slot="workspace-unbound-isolation-notice"]')).toBeNull()

    // 3. zh-CN rendering also discloses working-folder-only isolation and real local account honestly without jargon
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const zhWelcome = await mountNode(
      <ChatWelcomeState
        workspaceBound={false}
        starters={['起草方案']}
        onPickStarter={() => {}}
      />,
    )
    const zhNotice = zhWelcome.querySelector<HTMLElement>('[data-slot="unbound-isolation-notice"]')!
    expect(zhNotice).not.toBeNull()
    expect(zhNotice.textContent).toContain('私密临时工作目录')
    expect(zhNotice.textContent).toContain('当前工作文件夹')
    expect(zhNotice.textContent).toContain('个人账号主目录')
    expect(zhNotice.textContent).toContain('不隔离个人账号主目录')
    expect(zhNotice.textContent).not.toMatch(/\b(0700|cwd|HOME)\b/)
  })
})

describe('D60-UI: Clean native prompt — zero placeholder Soul persisted on Bot creation', () => {
  const PLACEHOLDER_FRAGMENT = "Describe this Bot's responsibilities and boundaries."

  const setTextControlValue = (el: HTMLInputElement | HTMLTextAreaElement, value: string) => {
    const proto =
      el instanceof HTMLTextAreaElement
        ? window.HTMLTextAreaElement.prototype
        : window.HTMLInputElement.prototype
    const setter = Object.getOwnPropertyDescriptor(proto, 'value')!.set!
    setter.call(el, value)
    el.dispatchEvent(new Event('input', { bubbles: true }))
  }

  it('store.createManualBot dispatches upsert_bot with empty soul_markdown and never writes placeholder copy', async () => {
    await setupDemoStore('en')
    const cmdSpy = vi.spyOn(demo, 'command')
    let created: Awaited<ReturnType<ReturnType<typeof useAppStore.getState>['createManualBot']>> = null
    await act(async () => {
      created = await useAppStore.getState().createManualBot('手动建 Bot')
    })

    const upsertCall = cmdSpy.mock.calls.filter(([req]) => req.op === 'upsert_bot').pop()?.[0]
    expect(upsertCall).toBeDefined()
    expect(upsertCall?.op === 'upsert_bot' ? upsertCall.soul_markdown : null).toBe('')
    expect(upsertCall?.op === 'upsert_bot' ? upsertCall.soul_markdown : '').not.toContain(PLACEHOLDER_FRAGMENT)
    expect(created).not.toBeNull()
    expect(created!.soul.markdown).toBe('')
    expect(created!.soul.markdown).not.toContain(PLACEHOLDER_FRAGMENT)
    cmdSpy.mockRestore()
  })

  it('CreateBotForGroupDialog sends empty soul_markdown when blank and preserves explicit user Soul verbatim', async () => {
    await setupDemoStore('en')
    const group = useAppStore.getState().groups[0]!
    const cmdSpy = vi.spyOn(demo, 'command')

    // 1. Blank / whitespace-only Soul: placeholder guidance intact, submit enabled, dispatches soul_markdown: ''
    const onOpenChangeBlank = vi.fn()
    await mountNode(<CreateBotForGroupDialog open group={group} onOpenChange={onOpenChangeBlank} />)

    const soulAreaBlank = document.querySelector<HTMLTextAreaElement>('[data-create-group-bot-soul]')!
    const submitBtnBlank = document.querySelector<HTMLButtonElement>('[data-create-group-bot-submit]')!
    expect(soulAreaBlank).not.toBeNull()
    expect(soulAreaBlank.placeholder.trim().length).toBeGreaterThan(0)
    expect(submitBtnBlank.disabled).toBe(false)

    await act(async () => {
      setTextControlValue(soulAreaBlank, '   \n  ')
    })
    await act(async () => {
      submitBtnBlank.click()
    })

    const blankUpsert = cmdSpy.mock.calls.filter(([req]) => req.op === 'upsert_bot').pop()?.[0]
    expect(blankUpsert).toBeDefined()
    expect(blankUpsert?.op === 'upsert_bot' ? blankUpsert.soul_markdown : null).toBe('')
    expect(blankUpsert?.op === 'upsert_bot' ? blankUpsert.soul_markdown : '').not.toContain(PLACEHOLDER_FRAGMENT)
    expect(onOpenChangeBlank).toHaveBeenCalledWith(false)

    // 2. Explicit custom Soul text: preserved verbatim
    const updatedGroup = useAppStore.getState().groups.find((g) => g.group_id === group.group_id) ?? group
    const onOpenChangeCustom = vi.fn()
    await mountNode(<CreateBotForGroupDialog open group={updatedGroup} onOpenChange={onOpenChangeCustom} />)

    const soulAreaCustom = document.querySelector<HTMLTextAreaElement>('[data-create-group-bot-soul]')!
    const submitBtnCustom = document.querySelector<HTMLButtonElement>('[data-create-group-bot-submit]')!
    await act(async () => {
      setTextControlValue(soulAreaCustom, '请用简短中文回答')
    })
    await act(async () => {
      submitBtnCustom.click()
    })

    const customUpsert = cmdSpy.mock.calls.filter(([req]) => req.op === 'upsert_bot').pop()?.[0]
    expect(customUpsert).toBeDefined()
    expect(customUpsert?.op === 'upsert_bot' ? customUpsert.soul_markdown : null).toBe('请用简短中文回答')
    expect(onOpenChangeCustom).toHaveBeenCalledWith(false)
    cmdSpy.mockRestore()
  })

  it('ComposeAssembleBar creates default member with empty soul_markdown and preserves explicit user-edited Soul verbatim', async () => {
    await setupDemoStore('en')
    const baseBackend = useAppStore.getState().backends[0]!
    const baseModel = baseBackend.available_models[0] ?? 'default'
    const makeDraft = (draftId: string) => ({
      draft_id: draftId,
      kind: 'bot' as const,
      rationale: 'D60 clean soul test',
      ready_backend_count: 1,
      complete: true,
      group: null,
      bots: [
        {
          temp_id: 'tmp-bot-1',
          display_name: 'Primary Bot',
          color_token: 'c1',
          soul_markdown: 'Existing explicit soul',
          tool_permissions: { kind: 'standard_workspace' as const },
          recommended_slots: [
            {
              backend_id: baseBackend.backend_id,
              model_id: baseModel,
              effort: null,
              permission_profile: null,
              health: { kind: 'ready' as const },
            },
          ],
        },
      ],
    })

    const cmdSpy = vi.spyOn(demo, 'command')

    // 1. Default added member keeps empty soul_markdown on draft & persisted bot
    await act(async () => {
      useAppStore.setState({ composeDraft: makeDraft('draft-d60-empty') })
    })
    const el1 = await mountNode(<ComposeAssembleBar />)
    await act(async () => {
      el1.querySelector<HTMLButtonElement>('[data-compose-add-member]')!.click()
    })

    const addedDraft = useAppStore.getState().composeDraft?.bots[1]
    expect(addedDraft).toBeDefined()
    expect(addedDraft!.soul_markdown).toBe('')
    expect(addedDraft!.soul_markdown).not.toContain(PLACEHOLDER_FRAGMENT)
    expect(addedDraft!.soul_markdown).not.toContain("Describe this specialist's focus")

    const draftSoulInput1 = el1.querySelector<HTMLTextAreaElement>('[data-compose-draft-soul]')!
    expect(draftSoulInput1.value).toBe('')
    expect(draftSoulInput1.placeholder.trim().length).toBeGreaterThan(0)

    await act(async () => {
      el1.querySelector<HTMLButtonElement>('[data-compose-confirm]')!.click()
    })

    const confirmEmpty = cmdSpy.mock.calls.filter(([req]) => req.op === 'confirm_compose_draft').pop()?.[0]
    expect(confirmEmpty).toBeDefined()
    if (confirmEmpty?.op === 'confirm_compose_draft') {
      expect(confirmEmpty.request.edited_draft.bots[1].soul_markdown).toBe('')
    }
    const createdEmptyBot = useAppStore
      .getState()
      .bots.find((b) => b.display_name === addedDraft!.display_name)
    expect(createdEmptyBot).toBeDefined()
    expect(createdEmptyBot!.soul.markdown).toBe('')

    // 2. Explicit user-edited Soul on added member is preserved verbatim
    await act(async () => {
      useAppStore.setState({ composeDraft: makeDraft('draft-d60-custom') })
    })
    const el2 = await mountNode(<ComposeAssembleBar />)
    await act(async () => {
      el2.querySelector<HTMLButtonElement>('[data-compose-add-member]')!.click()
    })
    const draftSoulInput2 = el2.querySelector<HTMLTextAreaElement>('[data-compose-draft-soul]')!
    await act(async () => {
      setTextControlValue(draftSoulInput2, '请用简短中文回答')
    })
    expect(useAppStore.getState().composeDraft?.bots[1]?.soul_markdown).toBe('请用简短中文回答')

    await act(async () => {
      el2.querySelector<HTMLButtonElement>('[data-compose-confirm]')!.click()
    })

    const confirmCustom = cmdSpy.mock.calls.filter(([req]) => req.op === 'confirm_compose_draft').pop()?.[0]
    expect(confirmCustom).toBeDefined()
    if (confirmCustom?.op === 'confirm_compose_draft') {
      expect(confirmCustom.request.edited_draft.bots[1].soul_markdown).toBe('请用简短中文回答')
    }
    const createdCustomBot = useAppStore
      .getState()
      .bots.filter((b) => b.soul.markdown === '请用简短中文回答')
    expect(createdCustomBot.length).toBeGreaterThanOrEqual(1)

    await act(async () => {
      useAppStore.setState({ composeDraft: null })
    })
    cmdSpy.mockRestore()
  })
})
