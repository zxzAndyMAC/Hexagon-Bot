// W34B-V35-FIX-UI Regression Suite (Defects 1, 2/W351-UI-IDE-REBIND-UX, 3, 4 + D46):
// 1. RightWorkbench fixed non-shrinking action bar & AppShell narrow-window shrink safety
// 2. IdeEditorPane friendly 7-locale re-authorize guidance & 1-click pick_and_bind_workspace recovery
// 3. ChatHeader / view-header-bar / SplitChatPane container-query isolation & zero overlap
// 4. Unified official HexagonLogo single source of truth across Welcome/CLI/About + D46 zero sidebar logo
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { App } from '@/App'
import { ChatHeader } from '@/components/chat/ChatHeader'
import { ChatWelcomeState } from '@/components/chat/ChatWelcomeState'
import { SplitChatPane } from '@/components/chat/SplitChatPane'
import { HexCliStatusCard } from '@/components/engines/HexCliStatusCard'
import { AboutLicensesPanel } from '@/components/settings/AboutLicensesPanel'
import { RightWorkbench } from '@/components/shell/RightWorkbench'
import { HexagonLogo, OFFICIAL_HEXAGON_ICON_PATH } from '@/components/ui/HexagonLogo'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ToastHost } from '@/components/ToastHost'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { DemoTransport } from '@/transport/demoTransport'
import { ProtocolErrorException } from '@/transport/client'
import { useAppStore } from '@/store'
import '@/i18n'
import i18n from '@/i18n'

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
    sidecarOpen: false,
    sidecarFullWidth: false,
    sidebarCollapsed: false,
    activeView: 'chat',
    splitLayout: '1x1',
    workspaceFilesErrorByKey: {},
    ideOpenTabs: [],
    ideActivePath: null,
  })
})

describe('Defect 1: RightWorkbench close button stays fixed in narrow containers & multi-tab mode', () => {
  it('separates horizontally scrollable tab strip from shrink-0 right action bar and closes cleanly', async () => {
    await setupDemoStore('en')
    await act(async () => {
      useAppStore.setState({
        sidecarOpen: true,
        workbenchTabs: [
          { id: 't1', kind: 'browser', title: 'Browser Preview 1' },
          { id: 't2', kind: 'ide', title: 'IDE Workspace Editor' },
          { id: 't3', kind: 'diff', title: 'Turn Diff Viewer' },
          { id: 't4', kind: 'worktree', title: 'Git Worktrees' },
          { id: 't5', kind: 'terminal', title: 'Terminal PTY' },
          { id: 't6', kind: 'launcher', title: 'New Launcher Tab' },
        ],
        activeWorkbenchTabId: 't6',
      })
    })

    for (const clearMac of [false, true]) {
      const el = await mountNode(
        <div style={{ width: '240px' }}>
          <RightWorkbench clearMacTrafficLights={clearMac} />
        </div>,
      )

      const header = el.querySelector<HTMLElement>('[data-slot="right-workbench-header"]')!
      const rail = el.querySelector<HTMLElement>('[data-slot="right-workbench-rail"]')!
      const tabs = el.querySelector<HTMLElement>('[data-slot="right-workbench-tabs"]')!
      const actions = el.querySelector<HTMLElement>('[data-slot="right-workbench-actions"]')!
      const addBtn = rail.querySelector<HTMLButtonElement>('[data-workbench-add-tab]')!
      const collapseBtn = actions.querySelector<HTMLButtonElement>('[data-workbench-collapse-btn]')!

      expect(header.className).toContain('overflow-hidden')
      if (clearMac) {
        expect(header.className).toContain('pl-[24px]')
      }
      expect(rail.className).toContain('min-w-0')
      expect(rail.className).toContain('flex-1')
      expect(tabs.className).toContain('min-w-0')
      expect(tabs.className).toContain('flex-nowrap')
      expect(tabs.className).toContain('overflow-x-auto')
      expect(tabs.querySelectorAll('[data-workbench-tab]').length).toBe(6)
      expect(tabs.contains(collapseBtn)).toBe(false)
      expect(tabs.contains(addBtn)).toBe(false)
      expect(actions.querySelector('[data-workbench-close-btn]')).toBeNull()

      expect(actions.className).toContain('shrink-0')
      expect(actions.className).toContain('border-l')
      expect(actions.className).toContain('bg-page')
      expect(addBtn).not.toBeNull()
      expect(collapseBtn).not.toBeNull()
      expect(actions.querySelector('[data-workbench-fullwidth-btn]')).not.toBeNull()

      await act(async () => {
        useAppStore.setState({ sidecarOpen: true })
        collapseBtn.click()
      })
      expect(useAppStore.getState().sidecarOpen).toBe(false)
    }
  })

  it('allows AppShell main workspace and sidecar pane to shrink gracefully without clipping close button', async () => {
    await setupDemoStore('en')
    await act(async () => {
      useAppStore.setState({ sidecarOpen: true, sidecarFullWidth: false })
    })

    const el = await mountNode(<App autoBootstrap={false} macOverride={false} />)
    const main = el.querySelector<HTMLElement>('[data-slot="main-workspace"]')!
    const pane = el.querySelector<HTMLElement>('[data-slot="right-workbench-pane"]')!

    expect(main.className).toContain('min-w-[320px]')
    expect(main.className).not.toContain('min-w-[480px]')
    expect(pane.className).toContain('shrink')
    expect(pane.className).not.toContain('shrink-0')
    expect(pane.className).toContain('overflow-hidden')
    expect(pane.querySelector('[data-workbench-collapse-btn]')).not.toBeNull()
  })
})

describe('Defect 2 (W351-UI-IDE-REBIND-UX): IdeEditorPane friendly re-authorize guidance & auto-refresh', () => {
  it('shows 7-locale re-authorize card without raw Unauthorized toast, handles cancel silently, and auto-refreshes files after pick_and_bind_workspace', async () => {
    await setupDemoStore('zh-CN')
    const st = useAppStore.getState()
    const boundSession = st.sessions.find((s) => !s.archived && s.workspace.kind !== 'unbound')!
    const scope = boundSession.workspace
    expect(scope.kind).not.toBe('unbound')
    const scopeId = scope.kind !== 'unbound' ? scope.scope_id : ''

    await act(async () => {
      await useAppStore.getState().selectSession(boundSession.session_id)
      useAppStore.setState({ toasts: [], workspaceFilesByKey: {}, workspaceFilesErrorByKey: {} })
    })

    let unauthorized = true
    const origQuery = demo.query.bind(demo)
    const querySpy = vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_workspace_files' && unauthorized) {
        throw new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Unauthorized',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origQuery(req)
    })

    const el = await mountNode(<IdeEditorPane />)

    // Must render friendly localized guidance card and NEVER push raw "Unauthorized" toast.
    const reauthCard = el.querySelector<HTMLElement>('[data-slot="ide-reauthorize-card"]')!
    expect(reauthCard).not.toBeNull()
    expect(reauthCard.getAttribute('data-ide-error-code')).toBe('unauthorized')
    expect(reauthCard.textContent).toContain('需要重新确认工作区授权')
    expect(reauthCard.textContent).not.toContain('Unauthorized')
    expect(useAppStore.getState().toasts.length).toBe(0)

    // Cancel flow 1: picker returns { status: 'cancelled' } -> silent no-op, zero error toast.
    const pickSpy = vi.spyOn(demo, 'pickAndBindWorkspace').mockResolvedValueOnce({ status: 'cancelled' })
    const reauthBtn = el.querySelector<HTMLButtonElement>('[data-ide-reauthorize-btn]')!
    await act(async () => {
      reauthBtn.click()
    })
    expect(pickSpy).toHaveBeenCalledTimes(1)
    expect(useAppStore.getState().toasts.length).toBe(0)
    expect(el.querySelector('[data-slot="ide-reauthorize-card"]')).not.toBeNull()

    // Cancel flow 2: picker throws user_cancelled -> silent no-op, zero error toast.
    pickSpy.mockRejectedValueOnce(
      new ProtocolErrorException({
        code: 'user_cancelled',
        message: 'Cancelled',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-reauthorize-btn]')!.click()
    })
    expect(pickSpy).toHaveBeenCalledTimes(2)
    expect(useAppStore.getState().toasts.length).toBe(0)

    // Re-authorize success: picker returns authorized scope -> daemon allows ListWorkspaceFiles -> tree refreshes!
    unauthorized = false
    pickSpy.mockResolvedValueOnce({ status: 'bound', scope })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-reauthorize-btn]')!.click()
    })

    expect(pickSpy).toHaveBeenCalledTimes(3)
    expect(
      querySpy.mock.calls.filter(([req]) => req.op === 'list_workspace_files').length,
    ).toBeGreaterThanOrEqual(2)
    expect(el.querySelector('[data-slot="ide-reauthorize-card"]')).toBeNull()
    expect(useAppStore.getState().workspaceFilesErrorByKey[`${scopeId}:`]).toBeNull()
    expect((useAppStore.getState().workspaceFilesByKey[`${scopeId}:`] ?? []).length).toBeGreaterThan(0)
    expect(el.querySelectorAll('[data-ide-tree-item]').length).toBeGreaterThan(0)
  })

  it('guards against cross-session race during async pick_and_bind_workspace re-authorization', async () => {
    await setupDemoStore('en')
    const st = useAppStore.getState()
    const boundSession = st.sessions.find((s) => !s.archived && s.workspace.kind !== 'unbound')!
    const scope = boundSession.workspace
    expect(scope.kind).not.toBe('unbound')

    await act(async () => {
      await useAppStore.getState().selectSession(boundSession.session_id)
      useAppStore.setState({ toasts: [], workspaceFilesByKey: {}, workspaceFilesErrorByKey: {} })
    })

    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_workspace_files') {
        throw new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Unauthorized',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origQuery(req)
    })

    const el = await mountNode(<IdeEditorPane />)
    expect(el.querySelector('[data-slot="ide-reauthorize-card"]')).not.toBeNull()

    let resolvePick!: (val: { status: 'bound'; scope: typeof scope }) => void
    const deferredPick = new Promise<{ status: 'bound'; scope: typeof scope }>((resolve) => {
      resolvePick = resolve
    })
    const loadSpy = vi.fn().mockResolvedValue([])
    const origPick = useAppStore.getState().pickAndBindWorkspace
    const origLoad = useAppStore.getState().loadWorkspaceFiles
    try {
      await act(async () => {
        useAppStore.setState({
          pickAndBindWorkspace: vi.fn(() => deferredPick),
          loadWorkspaceFiles: loadSpy,
        })
      })
      loadSpy.mockClear()

      await act(async () => {
        el.querySelector<HTMLButtonElement>('[data-ide-reauthorize-btn]')!.click()
      })

      // User switches to another session before the native picker resolves
      await act(async () => {
        useAppStore.setState({ activeSessionId: 'sess-switched-away' })
        resolvePick({ status: 'bound', scope })
        await deferredPick
      })

      expect(loadSpy).not.toHaveBeenCalled()
    } finally {
      await act(async () => {
        useAppStore.setState({
          pickAndBindWorkspace: origPick,
          loadWorkspaceFiles: origLoad,
        })
      })
    }
  })

  it('propagates subdirectory unauthorized to root re-auth card with 0 toasts and clears all scope unauthorized errors on recovery', async () => {
    await setupDemoStore('en')
    const st = useAppStore.getState()
    const boundSession = st.sessions.find((s) => !s.archived && s.workspace.kind !== 'unbound')!
    const scope = boundSession.workspace
    expect(scope.kind).not.toBe('unbound')
    const scopeId = scope.kind !== 'unbound' ? scope.scope_id : ''

    await act(async () => {
      await useAppStore.getState().selectSession(boundSession.session_id)
      useAppStore.setState({ toasts: [], workspaceFilesByKey: {}, workspaceFilesErrorByKey: {} })
    })

    let failSubdir = true
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_workspace_files' && req.rel_dir === 'src' && failSubdir) {
        throw new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Unauthorized',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origQuery(req)
    })

    const el = await mountNode(<IdeEditorPane />)
    expect(el.querySelector('[data-slot="ide-reauthorize-card"]')).toBeNull()

    await act(async () => {
      await useAppStore.getState().loadWorkspaceFiles(boundSession.session_id, scopeId, 'src')
    })

    expect(useAppStore.getState().workspaceFilesErrorByKey[`${scopeId}:src`]?.code).toBe('unauthorized')
    expect(useAppStore.getState().workspaceFilesErrorByKey[`${scopeId}:`]?.code).toBe('unauthorized')
    expect(useAppStore.getState().toasts.length).toBe(0)
    expect(el.querySelector('[data-slot="ide-reauthorize-card"]')).not.toBeNull()

    // Subsequent successful reload clears BOTH root and subdirectory unauthorized errors for this scope
    failSubdir = false
    await act(async () => {
      await useAppStore.getState().loadWorkspaceFiles(boundSession.session_id, scopeId, null)
    })

    expect(useAppStore.getState().workspaceFilesErrorByKey[`${scopeId}:`]).toBeNull()
    expect(useAppStore.getState().workspaceFilesErrorByKey[`${scopeId}:src`]).toBeNull()
    expect(el.querySelector('[data-slot="ide-reauthorize-card"]')).toBeNull()
  })

  it('prevents an older slow unauthorized loadWorkspaceFiles response from overwriting a newer successful load', async () => {
    await setupDemoStore('en')
    const st = useAppStore.getState()
    const boundSession = st.sessions.find((s) => !s.archived && s.workspace.kind !== 'unbound')!
    const scope = boundSession.workspace
    expect(scope.kind).not.toBe('unbound')
    const scopeId = scope.kind !== 'unbound' ? scope.scope_id : ''

    await act(async () => {
      await useAppStore.getState().selectSession(boundSession.session_id)
      useAppStore.setState({ toasts: [], workspaceFilesByKey: {}, workspaceFilesErrorByKey: {} })
    })

    let rejectSlow!: (err: unknown) => void
    const slowDeferred = new Promise<never>((_, reject) => {
      rejectSlow = reject
    })
    let callCount = 0
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_workspace_files' && req.rel_dir === null) {
        callCount += 1
        if (callCount === 1) {
          return slowDeferred
        }
      }
      return origQuery(req)
    })

    let slowPromise!: Promise<unknown>
    await act(async () => {
      slowPromise = useAppStore.getState().loadWorkspaceFiles(boundSession.session_id, scopeId, null)
      const fastEntries = await useAppStore.getState().loadWorkspaceFiles(boundSession.session_id, scopeId, null)
      expect(fastEntries.length).toBeGreaterThan(0)
    })

    expect(useAppStore.getState().workspaceFilesErrorByKey[`${scopeId}:`]).toBeNull()

    await act(async () => {
      rejectSlow(
        new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Unauthorized',
          retryable: false,
          recovery_action: { kind: 'none' },
        }),
      )
      await slowPromise
    })

    expect(useAppStore.getState().workspaceFilesErrorByKey[`${scopeId}:`]).toBeNull()
    expect(useAppStore.getState().toasts.length).toBe(0)
  })

  it('suppresses raw toast on openWorkspaceFile unauthorized, resets ideLoadingPath, and wakes IdeEditorPane re-auth card', async () => {
    await setupDemoStore('en')
    const st = useAppStore.getState()
    const boundSession = st.sessions.find((s) => !s.archived && s.workspace.kind !== 'unbound')!
    const scope = boundSession.workspace
    expect(scope.kind).not.toBe('unbound')
    const scopeId = scope.kind !== 'unbound' ? scope.scope_id : ''

    await act(async () => {
      await useAppStore.getState().selectSession(boundSession.session_id)
      useAppStore.setState({ toasts: [], workspaceFilesByKey: {}, workspaceFilesErrorByKey: {} })
    })

    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'read_workspace_file') {
        throw new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Unauthorized',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origQuery(req)
    })

    const el = await mountNode(<IdeEditorPane />)
    expect(el.querySelector('[data-slot="ide-reauthorize-card"]')).toBeNull()

    let opened = true
    await act(async () => {
      opened = await useAppStore.getState().openWorkspaceFile(boundSession.session_id, scopeId, 'README.md')
    })

    expect(opened).toBe(false)
    expect(useAppStore.getState().toasts.length).toBe(0)
    expect(useAppStore.getState().ideLoadingPath).toBeNull()
    expect(useAppStore.getState().workspaceFilesErrorByKey[`${scopeId}:`]?.code).toBe('unauthorized')
    expect(el.querySelector('[data-slot="ide-reauthorize-card"]')).not.toBeNull()
  })
})

describe('Defect 3: ChatHeader & shared top bars prevent overlap in narrow/split viewports', () => {
  it('enforces @container, min-w-0 flex-1 overflow-hidden leading area, and shrink-0 right actions on ChatHeader', async () => {
    await setupDemoStore('en')
    const st = useAppStore.getState()
    const bot = st.bots[0]!
    const ws = st.boundWorkspaces[0]!
    const sid = st.activeSessionId!

    const el = await mountNode(
      <div style={{ width: '360px' }}>
        <ChatHeader
          sessionId={sid}
          sessionTitle="A very long session title that would overflow a narrow split pane header"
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
        />
      </div>,
    )

    const header = el.querySelector<HTMLElement>('[data-slot="chat-header"]')!
    const leading = el.querySelector<HTMLElement>('[data-slot="chat-header-leading"]')!
    const actions = el.querySelector<HTMLElement>('[data-slot="chat-header-actions"]')!
    const titleBtn = el.querySelector<HTMLButtonElement>('[data-chat-title-btn]')!
    const targetCapsule = el.querySelector<HTMLButtonElement>('[data-target-capsule]')!
    const workspaceCapsule = el.querySelector<HTMLButtonElement>('[data-workspace-capsule]')!

    expect(header.className).toContain('@container')
    expect(header.className).toContain('min-w-0')
    expect(leading.className).toContain('min-w-0')
    expect(leading.className).toContain('flex-1')
    expect(leading.className).toContain('overflow-hidden')

    expect(titleBtn.className).toContain('min-w-0')
    expect(titleBtn.className).toContain('shrink')
    expect(targetCapsule.className).toContain('min-w-0')
    expect(workspaceCapsule.className).toContain('min-w-0')

    expect(actions.className).toContain('ml-2')
    expect(actions.className).toContain('shrink-0')
    expect(actions.querySelector('[data-chat-export-markdown-btn]')).not.toBeNull()
    expect(actions.querySelector('[data-split-pane-btn]')).not.toBeNull()
    expect(actions.querySelector('[data-workbench-toggle-btn]')).not.toBeNull()
    expect(leading.contains(actions)).toBe(false)
  })

  it('enforces @container & overflow isolation on shared view-header-bar and SplitChatPane header', async () => {
    await setupDemoStore('en')
    await act(async () => {
      useAppStore.setState({ activeView: 'projects' })
    })
    const appEl = await mountNode(<App autoBootstrap={false} macOverride={false} />)
    const viewBar = appEl.querySelector<HTMLElement>('[data-slot="view-header-bar"]')!
    const viewLeading = appEl.querySelector<HTMLElement>('[data-slot="view-header-leading"]')!
    const viewActions = appEl.querySelector<HTMLElement>('[data-slot="view-header-actions"]')!

    expect(viewBar.className).toContain('@container')
    expect(viewBar.className).toContain('overflow-hidden')
    expect(viewLeading.className).toContain('min-w-0')
    expect(viewLeading.className).toContain('flex-1')
    expect(viewLeading.className).toContain('overflow-hidden')
    expect(viewActions.className).toContain('ml-2')
    expect(viewActions.className).toContain('shrink-0')

    const sid = useAppStore.getState().activeSessionId
    const splitEl = await mountNode(
      <SplitChatPane
        paneIndex={1}
        sessionId={sid}
        focused={false}
        onFocus={() => {}}
        onSelectSession={() => {}}
        onPromotePrimary={() => {}}
        onClose={() => {}}
      />,
    )
    const splitHeader = splitEl.querySelector<HTMLElement>('[data-slot="split-pane-header"]')!
    const splitActions = splitEl.querySelector<HTMLElement>('[data-slot="split-pane-actions"]')!
    expect(splitHeader.className).toContain('@container')
    expect(splitHeader.className).toContain('overflow-hidden')
    expect(splitActions.className).toContain('ml-2')
    expect(splitActions.className).toContain('shrink-0')
  })
})

describe('Defect 4: Unified official HexagonLogo across app + strict D46 zero sidebar logo', () => {
  it('matches crates/hex-desktop/icons/icon-source.svg geometry and unifies Welcome, HexCliStatusCard, and AboutLicensesPanel', async () => {
    await setupDemoStore('en')
    const el = await mountNode(
      <div>
        <div data-test-welcome>
          <ChatWelcomeState workspaceBound={false} starters={['Starter 1']} onPickStarter={() => {}} />
        </div>
        <div data-test-cli>
          <HexCliStatusCard modeOverride="installed" />
        </div>
        <div data-test-about>
          <AboutLicensesPanel />
        </div>
        <div data-test-direct>
          <HexagonLogo size={32} />
        </div>
      </div>,
    )

    for (const sel of ['[data-test-welcome]', '[data-test-cli]', '[data-test-about]', '[data-test-direct]']) {
      const svg = el.querySelector<SVGSVGElement>(`${sel} [data-slot="hexagon-logo"]`)!
      expect(svg).not.toBeNull()
      expect(svg.getAttribute('data-logo-source')).toBe('official-app-icon')
      expect(svg.getAttribute('viewBox')).toBe('0 0 824 824')
      const rect = svg.querySelector('rect')!
      expect(rect.getAttribute('rx')).toBe('185.4')
      expect(rect.getAttribute('fill')).toBe('var(--ink)')
      const paths = svg.querySelectorAll('path')
      expect(paths.length).toBe(1)
      expect(paths[0]!.getAttribute('d')).toBe(OFFICIAL_HEXAGON_ICON_PATH)
    }
  })

  it('strictly preserves D46 with zero HexagonLogo in sidebar or macOS titlebar (expanded and collapsed)', async () => {
    await setupDemoStore('en')
    const el = await mountNode(<App autoBootstrap={false} macOverride={true} />)
    const sidebar = el.querySelector<HTMLElement>('[data-slot="sidebar"]')!
    expect(sidebar.querySelector('[data-slot="hexagon-logo"]')).toBeNull()

    await act(async () => {
      useAppStore.getState().setSidebarCollapsed(true)
    })
    expect(sidebar.querySelector('[data-slot="hexagon-logo"]')).toBeNull()
    expect(el.querySelector('[data-slot="chat-header"] [data-slot="hexagon-logo"]')).toBeNull()
  })
})
