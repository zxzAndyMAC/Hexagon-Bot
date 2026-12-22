// D58-UI Comprehensive Regression Suite (Demo v3.7.1 Stage 2B · All 7 Deliverables + 7-Locale Parity)
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { AgentBackendStatus, TimelineEntry } from '@hexagon/protocol-ts'
import { GlobalSettingsDialog } from '@/components/shell/GlobalSettingsDialog'
import { SidebarFooterDock } from '@/components/shell/SidebarFooterDock'
import { RightWorkbench } from '@/components/shell/RightWorkbench'
import { ChatHeader } from '@/components/chat/ChatHeader'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { StructuredErrorCard } from '@/components/chat/StructuredErrorCard'
import { ChatView } from '@/components/views/ChatView'
import { EnginesToolbarAndUpdates } from '@/components/views/EnginesToolbarAndUpdates'
import { EnginesUsageView } from '@/components/views/EnginesUsageView'
import { EnginesCatalogTab } from '@/components/engines/EnginesCatalogTab'
import { NativeExecutionModeCard } from '@/components/settings/NativeExecutionModeCard'
import { Dialog, DialogContent, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { IconButton } from '@/components/ui/icon-button'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ToastHost } from '@/components/ToastHost'
import { RouteTargetCascader } from '@/components/ui/RouteTargetCascader'
import { computeCascaderPortalStyle, isBackendReady } from '@/components/ui/routeCascaderHelpers'
import { resolveVendorReasoning, toDaemonWireEffort } from '@/lib/vendorReasoning'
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
    expect(dialog.querySelector('[data-slot="native-execution-mode-section"]')).not.toBeNull()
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

describe('D58-5: NativeExecutionMode routing, toolbar capsule & honest engine readiness dots', () => {
  it('enforces fail-closed Tier1->Tier2 native routing and 1-click Tier2->Tier1 downgrade', () => {
    expect(
      shouldRouteAppSettingsNative(
        { native_execution_mode: 'tier1_zero_net_relay' },
        { native_execution_mode: 'tier2_local_login_direct' },
      ),
    ).toBe(true)
    expect(
      shouldRouteAppSettingsNative(null, { native_execution_mode: 'tier2_local_login_direct' }),
    ).toBe(true)
    expect(
      shouldRouteAppSettingsNative(
        { native_execution_mode: 'tier2_local_login_direct' },
        { native_execution_mode: 'tier1_zero_net_relay' },
      ),
    ).toBe(false)
  })

  it('renders NativeExecutionModeCard, toolbar mode capsule -> permissions tab, and hollow gray ring (NO green dot) for needs_direct_or_relay', async () => {
    await setupDemoStore('en')
    const el = await mountNode(<NativeExecutionModeCard />)
    expect(el.querySelector('[data-slot="native-mode-tier2-notice"]')).toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-native-mode-card="tier2_local_login_direct"]')!.click()
    })
    expect(useAppStore.getState().appSettings.native_execution_mode).toBe('tier2_local_login_direct')
    expect(el.querySelector('[data-slot="native-mode-tier2-notice"]')).not.toBeNull()

    const relayBackend = makeBackend({
      backend_id: 'agy-cli',
      display_name: 'Agy CLI',
      kind: 'acp',
      dispatch_readiness: 'needs_direct_or_relay',
    })
    const directBackend = makeBackend({
      backend_id: 'codex-cli',
      display_name: 'Codex CLI',
      kind: 'acp',
      dispatch_readiness: 'ready_direct',
    })

    const toolbarEl = await mountNode(
      <>
        <EnginesToolbarAndUpdates backends={[relayBackend, directBackend]} searchQuery="" onSearchChange={() => {}} />
        <EnginesCatalogTab filteredBackends={[relayBackend, directBackend]} onOpenGuide={() => {}} />
      </>,
    )
    const capsule = toolbarEl.querySelector<HTMLButtonElement>('[data-engines-native-mode-capsule]')!
    expect(capsule).not.toBeNull()
    await act(async () => {
      capsule.click()
    })
    expect(useAppStore.getState().settingsOpen).toBe(true)
    expect(useAppStore.getState().settingsActiveTab).toBe('permissions')

    const relayCard = toolbarEl.querySelector<HTMLElement>('[data-backend-card="agy-cli"]')!
    expect(relayCard.querySelector('[data-readiness-dot="hollow"]')).not.toBeNull()
    expect(relayCard.querySelector('[data-tone="on"]')).toBeNull()

    const directCard = toolbarEl.querySelector<HTMLElement>('[data-backend-card="codex-cli"]')!
    expect(directCard.querySelector('[data-tone="on"]')).not.toBeNull()
    expect(directCard.querySelector('[data-engine-mode-badge="ready_direct"]')).not.toBeNull()

    // EnginesUsageView ready/action_needed filtering agrees 100% with dispatch_readiness === 'needs_direct_or_relay'
    await act(async () => {
      useAppStore.setState({
        backends: [relayBackend, directBackend],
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
        permission_profile: 'standard_workspace',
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
      expect(cmdCalls[0].slots?.length).toBeLessThanOrEqual(32)
      expect(cmdCalls[0].slots?.[0]).toMatchObject({
        backend_id: 'agy',
        model_id: 'gemini-4-neon',
        effort: 'max',
      })
      expect(cmdCalls[1].bot_id).toBe(botA.bot_id)
      expect(cmdCalls[2].effort).toBe('max')
      // Peer Bot B still points to the untouched original shared chain
      const stateAfter = useAppStore.getState()
      const updatedBotA = stateAfter.bots.find((b) => b.bot_id === botA.bot_id)!
      const peerBotB = stateAfter.bots.find((b) => b.bot_id === botB.bot_id)!
      const origSharedAfter = stateAfter.fallbackChains.find((c) => c.chain_id === sharedChainId)!
      expect(updatedBotA.fallback_chain_id).not.toBe(sharedChainId)
      expect(peerBotB.fallback_chain_id).toBe(sharedChainId)
      expect(origSharedAfter.shared).toBe(true)
      expect(origSharedAfter.slots[0].backend_id).toBe('offline-demo')
      spy.mockRestore()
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
          code: 'policy_hard_refusal',
          message: 'tier1_native_blocked:agy',
          recovery_action: { kind: 'open_permissions_settings' as const },
          backends: [agyBackend],
        },
        category: 'tier1_native_blocked',
        primary: 'open_permissions_settings',
        secondary: 'open_providers_settings',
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
      expect(model.title).not.toMatch(/BackendUnavailable|PolicyHardRefusal/)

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
