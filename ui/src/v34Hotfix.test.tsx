// W34-V34-HOTFIX-UI Deterministic Regression Suite (<= 450 lines, 0 React act warnings):
// 1. macOS Overlay titlebar single-row alignment (expanded / collapsed / non-macOS) & logo removal
// 2. Official SVG brand icon resolution for daemon UUIDv7 backends & common CLI/ACP/Catalog engines
// 3. Left Sidebar Projects section & unified bound workspace management (D28-2 + D39-4 + #232)
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import type { AgentBackendStatus, QuotaWindow } from '@hexagon/protocol-ts'
import { App } from '@/App'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ToastHost } from '@/components/ToastHost'
import { EnginesCatalogTab } from '@/components/engines/EnginesCatalogTab'
import { UsageAnalyticsTab } from '@/components/engines/UsageAnalyticsTab'
import { DemoTransport } from '@/transport/demoTransport'
import { useAppStore } from '@/store'
import { iconKeyForBackendStatus, providerIconAsset } from '@/providerIcons'
import { buildUnifiedProjectItems } from '@/lib/projectsModel'
import { makeDemoWorkspaceFromPath, type BoundWorkspaceScope } from '@/lib/workspaceScope'
import '@/i18n'
import i18n from '@/i18n'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

let root: Root | null = null
let host: HTMLElement | null = null
let demo: DemoTransport

function cloneBackend(
  base: AgentBackendStatus,
  patch: Partial<AgentBackendStatus> & Pick<AgentBackendStatus, 'backend_id' | 'display_name' | 'kind'>,
): AgentBackendStatus {
  return { ...base, ...patch }
}

async function setupDemoStore() {
  await i18n.changeLanguage('en')
  demo = new DemoTransport({ streamDelayMs: 0 })
  await useAppStore.getState().setClient(demo)
  await useAppStore.getState().bootstrap()
}

async function mountNode(node: ReactNode) {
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

beforeEach(() => {
  localStorage.clear()
})

afterEach(async () => {
  await act(async () => {
    useAppStore.setState({
      settingsOpen: false,
      commandPaletteOpen: false,
      sidebarProjectFilterScopeId: null,
      editingProjectId: null,
    })
  })
  if (root) {
    await act(async () => root?.unmount())
    root = null
  }
  host?.remove()
  host = null
  document.body.innerHTML = ''
  document.body.style.pointerEvents = ''
  await useAppStore.getState().disposeTransport()
  useAppStore.setState({
    toasts: [],
    sidecarOpen: false,
    sidecarFullWidth: false,
    sidebarCollapsed: false,
    activeView: 'chat',
    sidebarProjectFilterScopeId: null,
    editingProjectId: null,
    projectsActiveTab: 'saved',
    projectsTabUserSelected: false,
  })
})

describe('Defect 1: macOS Overlay titlebar single-row alignment & logo removal', () => {
  it('aligns expanded & collapsed macOS Tauri titlebar with traffic lights across Chat and non-Chat views and omits logo', async () => {
    const win = window as unknown as Record<string, unknown>
    const prevTauri = win.__TAURI_INTERNALS__
    win.__TAURI_INTERNALS__ = {}
    try {
      await setupDemoStore()
      const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
      const sidebar = el.querySelector<HTMLElement>('[data-slot="sidebar"]')!

      const brandRow = sidebar.querySelector<HTMLElement>('[data-slot="sidebar-brand-row"]')!
      expect(sidebar.firstElementChild).toBe(brandRow)
      expect(brandRow.hasAttribute('data-tauri-drag-region')).toBe(true)
      expect(brandRow.getAttribute('data-mac-traffic-lights')).toBe('true')
      expect(brandRow.className).toContain('pl-[78px]')
      expect(brandRow.className).toContain('h-9')
      expect(sidebar.querySelector('[data-slot="macos-titlebar-safe-area"]')).toBeNull()
      expect(sidebar.querySelector('[data-slot="hexagon-logo"]')).toBeNull()
      const updateBtn = brandRow.querySelector<HTMLButtonElement>('[data-updates-badge-btn]')!
      expect(updateBtn.className).toContain('size-6')
      expect(updateBtn.hasAttribute('data-tauri-drag-region')).toBe(false)

      await act(async () => {
        useAppStore.getState().setSidebarCollapsed(true)
      })
      const safeArea = sidebar.querySelector<HTMLElement>('[data-slot="macos-titlebar-safe-area"]')!
      expect(sidebar.firstElementChild).toBe(safeArea)
      expect(safeArea.querySelectorAll('button').length).toBe(0)
      expect(sidebar.querySelector('[data-slot="sidebar-brand-row"]')).toBeNull()

      const chatHeader = el.querySelector<HTMLElement>('[data-slot="chat-header"]')!
      expect(chatHeader.hasAttribute('data-tauri-drag-region')).toBe(true)
      const chatControls = chatHeader.querySelector<HTMLElement>(
        '[data-slot="sidebar-brand-row"][data-collapsed-titlebar-controls="true"]',
      )!
      expect(chatControls.className).toContain('pl-[24px]')
      expect(chatControls.querySelector('[data-updates-badge-btn]')).not.toBeNull()

      await act(async () => {
        useAppStore.getState().setActiveView('projects')
      })
      const viewBar = el.querySelector<HTMLElement>('[data-slot="view-header-bar"]')!
      expect(viewBar.hasAttribute('data-tauri-drag-region')).toBe(true)
      const viewControls = viewBar.querySelector<HTMLElement>(
        '[data-slot="sidebar-brand-row"][data-collapsed-titlebar-controls="true"]',
      )!
      expect(viewControls.className).toContain('pl-[24px]')

      await act(async () => {
        useAppStore.setState({ sidecarOpen: true, sidecarFullWidth: true })
      })
      expect(el.querySelector('main')).toBeNull()
      expect(
        sidebar.querySelector('[data-slot="sidebar-brand-row"][data-collapsed-titlebar-controls="true"]'),
      ).not.toBeNull()
      const wbHeader = el.querySelector<HTMLElement>('[data-slot="right-workbench-header"]')!
      expect(wbHeader).not.toBeNull()
      expect(wbHeader.className).toContain('pl-[24px]')
      expect(wbHeader.hasAttribute('data-tauri-drag-region')).toBe(true)
      for (const btn of wbHeader.querySelectorAll('button')) {
        expect(btn.hasAttribute('data-tauri-drag-region')).toBe(false)
      }
    } finally {
      if (prevTauri === undefined) delete win.__TAURI_INTERNALS__
      else win.__TAURI_INTERNALS__ = prevTauri
    }
  })

  it('renders clean single-row non-macOS titlebar without pl-[78px] or HexagonLogo in expanded and collapsed states', async () => {
    await setupDemoStore()
    const el = await mountNode(<App autoBootstrap={false} macOverride={false} />)
    const sidebar = el.querySelector<HTMLElement>('[data-slot="sidebar"]')!
    const expandedRow = sidebar.querySelector<HTMLElement>('[data-slot="sidebar-brand-row"]')!
    expect(expandedRow.className).not.toContain('pl-[78px]')
    expect(expandedRow.getAttribute('data-mac-traffic-lights')).toBeNull()
    expect(sidebar.querySelector('[data-slot="hexagon-logo"]')).toBeNull()

    await act(async () => {
      useAppStore.getState().setSidebarCollapsed(true)
    })
    expect(sidebar.querySelector('[data-slot="sidebar-brand-row"]')).not.toBeNull()
    expect(sidebar.querySelector('[data-slot="macos-titlebar-safe-area"]')).toBeNull()
    expect(sidebar.querySelector('[data-slot="hexagon-logo"]')).toBeNull()
  })
})

describe('Defect 2: Official SVG brand icons for daemon UUIDv7 & CLI/ACP engines', () => {
  const DAEMON_SPECS: Array<{
    uuid: string
    name: string
    kind: AgentBackendStatus['kind']
    product: string
    brand: string
    expected: string
  }> = [
    { uuid: '0195a001-0000-7000-8000-000000000001', name: 'Codex CLI', kind: 'cli', product: 'codex', brand: 'openai', expected: 'codex' },
    { uuid: '0195a001-0000-7000-8000-000000000002', name: 'Claude Code', kind: 'cli', product: 'claude', brand: 'anthropic', expected: 'claude-code' },
    { uuid: '0195a001-0000-7000-8000-000000000003', name: 'OpenCode', kind: 'acp', product: 'opencode', brand: 'opencode', expected: 'opencode' },
    { uuid: '0195a001-0000-7000-8000-000000000004', name: 'Devin', kind: 'acp', product: 'devin', brand: 'devin', expected: 'devin' },
    { uuid: '0195a001-0000-7000-8000-000000000005', name: 'Antigravity', kind: 'acp', product: 'agy', brand: 'google', expected: 'antigravity' },
    { uuid: '0195a001-0000-7000-8000-000000000006', name: 'Gemini CLI', kind: 'cli', product: 'gemini', brand: 'google', expected: 'gemini-cli' },
  ]

  it('resolves all 6 daemon UUIDv7 backends and common CLI/ACP catalog IDs to authentic SVG URLs while keeping neutral honest', () => {
    for (const s of DAEMON_SPECS) {
      const key = iconKeyForBackendStatus({
        backend_id: s.uuid,
        display_name: s.name,
        kind: s.kind,
        product_icon_key: s.product,
        brand_key: s.brand,
      })
      expect(key).toBe(s.expected)
      expect(providerIconAsset(key)?.light.length).toBeGreaterThan(0)
    }

    expect(
      iconKeyForBackendStatus({ backend_id: '0195a001-0000-7000-8000-000000000007', kind: 'direct_llm', product_icon_key: 'claude', brand_key: 'anthropic' }),
    ).toBe('claude')
    expect(
      iconKeyForBackendStatus({ backend_id: '0195a001-0000-7000-8000-000000000008', kind: 'direct_llm', product_icon_key: 'gemini', brand_key: 'google' }),
    ).toBe('gemini')

    for (const id of ['claude-code', 'codex-acp', 'gemini-cli', 'opencode-cli', 'antigravity', 'cursor', 'devin', 'deepseek', 'qwen-code', 'github-copilot']) {
      const key = iconKeyForBackendStatus({ backend_id: id })
      expect(key).not.toBe('')
      expect(providerIconAsset(key)).not.toBeNull()
    }

    expect(
      iconKeyForBackendStatus({
        backend_id: 'offline-backup-0195',
        display_name: 'Offline Backup Claude Stub',
        kind: 'direct_llm',
        product_icon_key: 'neutral',
        brand_key: 'neutral',
      }),
    ).toBe('')
  })

  it('mounts EnginesCatalogTab and UsageAnalyticsTab with UUIDv7 backends and renders authentic <img> SVGs with 0 neutral icons', async () => {
    await setupDemoStore()
    const base = useAppStore.getState().backends[0]!
    const uuidBackends: AgentBackendStatus[] = DAEMON_SPECS.map((s) =>
      cloneBackend(base, {
        backend_id: s.uuid,
        display_name: s.name,
        kind: s.kind,
        product_icon_key: s.product,
        brand_key: s.brand,
      }),
    )
    const windows: QuotaWindow[] = uuidBackends.map((b, idx) => ({
      backend_id: b.backend_id,
      pool_ref: `pool-${idx}`,
      metric: 'requests',
      window_id: '5h',
      duration_s: 18000,
      remaining_bps: 7500,
      reset_at_ms: Date.now() + 3600_000,
      observed_at_ms: Date.now(),
      valid_until_ms: null,
      source: 'header',
      trust_tier: 'authoritative',
      enforcement: 'hard_stop',
      burn_rate_eta_s: null,
    }))

    await act(async () => {
      useAppStore.setState({ backends: uuidBackends, quotaWindows: windows })
    })

    const el = await mountNode(
      <>
        <EnginesCatalogTab filteredBackends={uuidBackends} onOpenGuide={() => {}} />
        <UsageAnalyticsTab />
      </>,
    )

    expect(el.querySelectorAll('[data-slot="engines-catalog-tab"] [data-slot="backend-grid"] [data-provider-icon]').length).toBe(6)
    expect(el.querySelectorAll('[data-slot="engines-catalog-tab"] [data-slot="backend-grid"] [data-provider-icon="neutral"]').length).toBe(0)
    expect(
      el.querySelectorAll(
        '[data-slot="engines-catalog-tab"] [data-slot="backend-grid"] [data-provider-icon] :is(img[src], [data-render-mode="mask"])',
      ).length,
    ).toBeGreaterThanOrEqual(6)

    expect(el.querySelectorAll('[data-slot="subscription-quota-cards"] [data-provider-icon]').length).toBe(6)
    expect(el.querySelectorAll('[data-slot="subscription-quota-cards"] [data-provider-icon="neutral"]').length).toBe(0)
    expect(
      el.querySelectorAll(
        '[data-slot="subscription-quota-cards"] [data-provider-icon] :is(img[src], [data-render-mode="mask"])',
      ).length,
    ).toBeGreaterThanOrEqual(6)
  })
})

describe('Defect 3: Sidebar Projects section & unified bound workspace management', () => {
  it('merges projects + unsaved bound workspaces, supports add/filter/new-chat/edit/remove (#232) and ProjectsView save/unbind', async () => {
    await setupDemoStore()
    const st = useAppStore.getState()
    const savedScopeIds = new Set(
      st.projects.map((p) => (p.workspace.kind !== 'unbound' ? p.workspace.scope_id : '')),
    )
    const unsavedWs = st.boundWorkspaces.find((ws) => !savedScopeIds.has(ws.scope_id))!
    expect(unsavedWs).toBeDefined()
    const pickedWs = makeDemoWorkspaceFromPath('/Users/demo/new-repo') as BoundWorkspaceScope

    const unified = buildUnifiedProjectItems(st.projects, st.boundWorkspaces, st.sessions, st.worktreesByScope, 'Workspace')
    expect(unified.some((u) => u.source === 'project')).toBe(true)
    expect(unified.some((u) => u.source === 'bound_workspace' && u.scopeId === unsavedWs.scope_id)).toBe(true)
    for (const item of unified) {
      expect(item.displayName).not.toMatch(/^(git|dir)-[0-9a-f]{8,}$/i)
    }

    const commandSpy = vi.spyOn(demo, 'command')
    const pickSpy = vi.spyOn(demo, 'pickAndBindWorkspace').mockResolvedValueOnce({ status: 'bound', scope: pickedWs })

    const el = await mountNode(<App autoBootstrap={false} macOverride={false} />)
    const section = el.querySelector<HTMLElement>('[data-slot="sidebar-projects-section"]')!
    expect(section.querySelector(`[data-sidebar-project-row="${unsavedWs.scope_id}"]`)).not.toBeNull()

    await act(async () => {
      section.querySelector<HTMLButtonElement>('[data-sidebar-add-project-btn]')!.click()
    })
    expect(pickSpy).toHaveBeenCalledTimes(1)
    expect(commandSpy.mock.calls.some(([req]) => req.op === 'add_project')).toBe(true)
    expect(
      useAppStore.getState().projects.some((p) => p.workspace.kind !== 'unbound' && p.workspace.scope_id === pickedWs.scope_id),
    ).toBe(true)

    const firstProj = useAppStore.getState().projects[0]!
    const firstScopeId = firstProj.workspace.kind !== 'unbound' ? firstProj.workspace.scope_id : ''
    await act(async () => {
      section.querySelector<HTMLButtonElement>(`[data-sidebar-project-select="${firstScopeId}"]`)!.click()
    })
    const filterBar = el.querySelector<HTMLElement>('[data-slot="sidebar-project-filter-bar"]')!
    expect(filterBar.getAttribute('data-filter-scope-id')).toBe(firstScopeId)

    await act(async () => {
      filterBar.querySelector<HTMLButtonElement>('[data-project-filter-clear]')!.click()
    })
    expect(el.querySelector('[data-slot="sidebar-project-filter-bar"]')).toBeNull()

    await act(async () => {
      section.querySelector<HTMLButtonElement>(`[data-sidebar-project-new-chat="${firstScopeId}"]`)!.click()
    })
    expect(useAppStore.getState().activeView).toBe('chat')
    const activeSess = useAppStore.getState().sessions.find((s) => s.session_id === useAppStore.getState().activeSessionId)
    expect(activeSess?.workspace.kind !== 'unbound' && activeSess?.workspace.scope_id).toBe(firstScopeId)

    // Sidebar Edit navigates to ProjectsView & opens inline edit form, consuming editingProjectId;
    // cancelling and clicking Edit on the SAME project a second time reopens the form cleanly.
    const editBtn = section.querySelector<HTMLButtonElement>(`[data-sidebar-project-edit="${firstProj.project_id}"]`)!
    await act(async () => {
      editBtn.click()
    })
    expect(useAppStore.getState().activeView).toBe('projects')
    expect(useAppStore.getState().editingProjectId).toBeNull()
    const cardSel = `[data-project-card="${firstProj.project_id}"]`
    expect(el.querySelector(`${cardSel} textarea`)).not.toBeNull()
    const cancelBtn = Array.from(el.querySelectorAll<HTMLButtonElement>(`${cardSel} button`)).find(
      (b) => b.textContent?.trim() === 'Cancel',
    )!
    await act(async () => {
      cancelBtn.click()
    })
    expect(el.querySelector(`${cardSel} textarea`)).toBeNull()
    await act(async () => {
      section.querySelector<HTMLButtonElement>(`[data-sidebar-project-edit="${firstProj.project_id}"]`)!.click()
    })
    expect(el.querySelector(`${cardSel} textarea`)).not.toBeNull()

    // Removing project sends ONLY remove_project and NEVER unbind_workspace (#232)
    commandSpy.mockClear()
    await act(async () => {
      section.querySelector<HTMLButtonElement>(`[data-sidebar-project-remove="${firstProj.project_id}"]`)!.click()
    })
    expect(commandSpy.mock.calls.some(([req]) => req.op === 'remove_project')).toBe(true)
    expect(commandSpy.mock.calls.some(([req]) => req.op === 'unbind_workspace')).toBe(false)

    // ProjectsView displays unsaved bound workspaces under Bound tab with real Save as Project & Unbind actions
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-projects-tab="bound"]')!.click()
    })
    const boundSec = el.querySelector<HTMLElement>('[data-slot="bound-workspaces-section"]')!
    expect(boundSec).not.toBeNull()
    await act(async () => {
      boundSec.querySelector<HTMLButtonElement>(`[data-bound-workspace-save="${unsavedWs.scope_id}"]`)!.click()
    })
    expect(
      useAppStore.getState().projects.some((p) => p.workspace.kind !== 'unbound' && p.workspace.scope_id === unsavedWs.scope_id),
    ).toBe(true)

    // First project's workspace remained bound after remove_project (#232); setting sidebar filter on it and unbinding clears filter (N3)
    await act(async () => {
      useAppStore.getState().setSidebarProjectFilterScopeId(firstScopeId)
    })
    expect(useAppStore.getState().sidebarProjectFilterScopeId).toBe(firstScopeId)
    commandSpy.mockClear()
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-projects-tab="bound"]')!.click()
    })
    const unbindBtn = el.querySelector<HTMLButtonElement>(`[data-bound-workspace-unbind="${firstScopeId}"]`)!
    expect(unbindBtn).not.toBeNull()
    await act(async () => {
      unbindBtn.click()
    })
    expect(commandSpy.mock.calls.some(([req]) => req.op === 'unbind_workspace')).toBe(true)
    expect(useAppStore.getState().boundWorkspaces.some((w) => w.scope_id === firstScopeId)).toBe(false)
    expect(useAppStore.getState().sidebarProjectFilterScopeId).toBeNull()
  })

  it('keeps Projects (0) collapsible header in empty sidebar and avoids empty-state contradiction when unsaved bound workspaces exist', async () => {
    await setupDemoStore()
    vi.spyOn(useAppStore.getState(), 'refreshProjects').mockResolvedValue(undefined)
    const ws = useAppStore.getState().boundWorkspaces[0]!
    await act(async () => {
      useAppStore.setState({ projects: [], boundWorkspaces: [], activeView: 'projects' })
    })

    const el = await mountNode(<App autoBootstrap={false} macOverride={false} />)
    const section = el.querySelector<HTMLElement>('[data-slot="sidebar-projects-section"]')!
    const toggle = section.querySelector<HTMLButtonElement>('[data-sidebar-projects-toggle]')!
    expect(toggle.textContent).toContain('Projects (0)')
    expect(section.querySelector('[data-sidebar-add-project-btn]')).not.toBeNull()
    expect(section.querySelector('[data-sidebar-empty-add-project-btn]')).not.toBeNull()
    expect(el.querySelector('[data-slot="projects-view"] [data-slot="empty"]')).not.toBeNull()

    // When projects is empty but boundWorkspaces is non-empty, show bound-workspaces-section without <Empty />
    await act(async () => {
      useAppStore.setState({ projects: [], boundWorkspaces: [ws] })
    })
    expect(el.querySelector('[data-slot="projects-view"] [data-slot="empty"]')).toBeNull()
    const boundSec = el.querySelector<HTMLElement>('[data-slot="bound-workspaces-section"]')!
    expect(boundSec).not.toBeNull()
    expect(boundSec.className).not.toContain('border-t')
  })
})
