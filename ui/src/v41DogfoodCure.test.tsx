// V41-CURE-UI Regression Suite (INV-V41-05..12 · 0 act() warnings · strictly typed).
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  Bot,
  CommandRequest,
  DiffFileEntry,
  DoctorReport,
  LspLocation,
  SkillBindingSummary,
  SkillManifestSummary,
  WorkspaceScope,
} from '@hexagon/protocol-ts'
import i18n from './i18n'
import { useAppStore } from './store'
import { bindingFor, isIdeWorkbenchSearchFocus, isMac, matches } from './keymap'
import { formatProtocolErrorMessage, parseStructuredChatError } from './lib/formatProtocolError'
import { DRAFT_DEBOUNCE_MS } from './stores/draftPersistence'
import { DemoTransport } from './transport/demoTransport'
import { ProtocolErrorException, type HexClient } from './transport/client'
import { TooltipProvider } from './components/ui/tooltip'
import { SidebarProjectsSection } from './components/shell/SidebarProjectsSection'
import { CommandPalette } from './components/shell/CommandPalette'
import { GlobalSettingsDialog } from './components/shell/GlobalSettingsDialog'
import { ProjectsView } from './components/views/ProjectsView'
import { WorkspaceSetPanel } from './components/views/WorkspaceSetPanel'
import { DoctorModal } from './components/views/DoctorModal'
import IdeEditorPane from './components/views/IdeEditorPane'
import { IdeDiffSurface } from './components/views/ide/IdeDiffSurface'
import { HiringDrawer } from './components/hiring/HiringDrawer'
import { BotCapabilitiesTab } from './components/bots/BotCapabilitiesTab'
import { RepoMapDrawer } from './components/ide/RepoMapDrawer'
import { LspSymbolHoverPopover } from './components/ide/LspSymbolHoverPopover'
import { ChatHeader } from './components/chat/ChatHeader'
import { Tier0CliManifestSection } from './components/engines/Tier0CliManifestSection'
import { UserHooksSection } from './components/settings/UserHooksSection'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

let activeRoot: Root | null = null
let activeContainer: HTMLDivElement | null = null

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  const container = document.createElement('div')
  document.body.appendChild(container)
  activeContainer = container
  const root = createRoot(container)
  activeRoot = root
  await act(async () => {
    root.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

async function unmountNode(): Promise<void> {
  if (activeRoot) {
    const r = activeRoot
    activeRoot = null
    await act(async () => {
      r.unmount()
    })
  }
  if (activeContainer) {
    activeContainer.remove()
    activeContainer = null
  }
}

async function flushMicrotasks(ticks = 6): Promise<void> {
  for (let i = 0; i < ticks; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

function setInputValue(el: HTMLInputElement, value: string): void {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(el, value)
  el.dispatchEvent(new Event('input', { bubbles: true }))
  el.dispatchEvent(new Event('change', { bubbles: true }))
}

function createLiveProxy(backing: DemoTransport): HexClient {
  return {
    mode: 'tauri',
    query: (r) => backing.query(r),
    command: (r) => backing.command(r),
    nativeCommand: (r) => backing.command(r),
    pickComposerAttachments: (sid) => backing.pickComposerAttachments(sid),
    pasteComposerImage: (sid) => backing.pasteComposerImage(sid),
    pickAvatarImage: () => backing.pickAvatarImage(),
    cancelMediaBatch: (id) => backing.cancelMediaBatch(id),
    revealInFinder: (a) => backing.revealInFinder(a),
    openWith: (a) => backing.openWith(a),
    setNotificationContext: (c) => backing.setNotificationContext(c),
    getSystemPermissionsStatus: () => backing.getSystemPermissionsStatus(),
    requestSystemPermission: (k) => backing.requestSystemPermission(k),
    openSystemPermissionSettings: (k) => backing.openSystemPermissionSettings(k),
    getShellPathStatus: () => backing.getShellPathStatus(),
    pickAndBindWorkspace: () => backing.pickAndBindWorkspace(),
    subscribe: (t, h, o) => backing.subscribe(t, h, o),
    unsubscribe: (id) => backing.unsubscribe(id),
    setResyncHandler: (h) => backing.setResyncHandler(h),
    setHostErrorHandler: (h) => backing.setHostErrorHandler(h),
    setHostCommandAckHandler: (h) => backing.setHostCommandAckHandler(h),
    setWorkspaceBoundHandler: (h) => backing.setWorkspaceBoundHandler(h),
    setNavigateHandler: (h) => backing.setNavigateHandler(h),
    setAttachmentsHandler: (h) => backing.setAttachmentsHandler(h),
    setMediaBatchStartedHandler: (h) => backing.setMediaBatchStartedHandler(h),
    getDaemonInstanceEpoch: () => backing.getDaemonInstanceEpoch(),
    dispose: () => backing.dispose(),
  }
}

async function setupDemo(): Promise<DemoTransport> {
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  return demo
}

beforeEach(async () => {
  vi.useRealTimers()
  localStorage.clear()
  await i18n.changeLanguage('en')
})

afterEach(async () => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  await unmountNode()
  await act(async () => {
    await useAppStore.getState().unsubscribeWorkspaceDiagnostics()
    await useAppStore.getState().disposeTransport()
  })
})

describe('V41-P1-3 (INV-V41-05): Add Project never rebinds active session', () => {
  it('registers picked workspaces via registerOnly without mutating activeSessionId workspace binding', async () => {
    const demo = await setupDemo()
    const stBefore = useAppStore.getState()
    const activeSid = stBefore.activeSessionId!
    const origWorkspace = stBefore.snapshots[activeSid]?.summary.workspace

    const newScope: Extract<WorkspaceScope, { kind: 'git_repo' }> = {
      kind: 'git_repo',
      scope_id: 'ws-v41-register-only',
      common_dir_hash: 'c'.repeat(64),
      display_name: 'ecotown-studio',
      branch: 'main',
      dirty_count: 0,
    }
    vi.spyOn(demo, 'pickAndBindWorkspace').mockResolvedValue({ status: 'bound', scope: newScope })
    const cmdSpy = vi.spyOn(demo, 'command')

    // 1. Direct store call with registerOnly: true
    await act(async () => {
      await useAppStore.getState().pickAndBindWorkspace(null, { registerOnly: true })
    })
    expect(useAppStore.getState().boundWorkspaces.some((w) => w.scope_id === newScope.scope_id)).toBe(true)
    expect(useAppStore.getState().snapshots[activeSid]?.summary.workspace).toEqual(origWorkspace)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'bind_workspace')).toBe(false)

    // 2. SidebarProjectsSection Add Project button
    const sidebarEl = await mountNode(<SidebarProjectsSection />)
    await act(async () => {
      sidebarEl.querySelector<HTMLButtonElement>('[data-sidebar-add-project-btn]')!.click()
    })
    await flushMicrotasks()
    expect(useAppStore.getState().snapshots[activeSid]?.summary.workspace).toEqual(origWorkspace)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'bind_workspace')).toBe(false)

    // 3. ProjectsView Add Project button
    await unmountNode()
    const projectsEl = await mountNode(<ProjectsView />)
    await act(async () => {
      projectsEl.querySelector<HTMLButtonElement>('[data-projects-add-btn]')!.click()
    })
    await flushMicrotasks()
    expect(useAppStore.getState().snapshots[activeSid]?.summary.workspace).toEqual(origWorkspace)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'bind_workspace')).toBe(false)
  })
})

describe('V41-P1-4 (INV-V41-06): Skills Library open/close preserves workspace bot checkmarks', () => {
  it('keeps workspace skill checkmarks when bot.default_workspace_id is null across Settings open/close and refreshSkills(null, botId)', async () => {
    const demo = await setupDemo()
    const baseBot = useAppStore.getState().bots[0]!
    const bot: Bot = { ...baseBot, default_workspace_id: null }
    const activeWs: WorkspaceScope = {
      kind: 'git_repo',
      scope_id: 'ws-ecotown-engine',
      common_dir_hash: 'd'.repeat(64),
      display_name: 'ecotown-engine',
      branch: 'main',
      dirty_count: 0,
    }
    const digest = 'b2'.repeat(32)
    const wsManifest: SkillManifestSummary = {
      name: 'pond-teller',
      trigger_description: 'Pond storyteller skill',
      scope: { kind: 'workspace', workspace_scope_id: 'ws-ecotown-engine' },
      content_digest: digest,
      revision: 1,
      lifecycle_hook: null,
    }
    const binding: SkillBindingSummary = {
      skill_name: 'pond-teller',
      target: { kind: 'bot', bot_id: bot.bot_id },
      content_digest: digest,
      enabled: true,
    }

    const origQuery = demo.query.bind(demo)
    const listCalls: Array<{ ws: string | null; bot: string | null }> = []
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'list_skills') {
        listCalls.push({ ws: req.workspace_scope_id ?? null, bot: req.bot_id ?? null })
        return Promise.resolve({
          op: 'skill_catalog',
          manifests: [wsManifest],
          bindings: req.workspace_scope_id === 'ws-ecotown-engine' && req.bot_id === bot.bot_id ? [binding] : [],
        })
      }
      return origQuery(req)
    })

    const el = await mountNode(<BotCapabilitiesTab bot={bot} activeWorkspaceScope={activeWs} />)
    await flushMicrotasks()
    expect(el.querySelector('[data-bot-skill="pond-teller"]')?.getAttribute('data-skill-bound')).toBe('true')
    expect(listCalls.at(-1)).toEqual({ ws: 'ws-ecotown-engine', bot: bot.bot_id })

    // Even if refreshSkills(null, bot.bot_id) runs and returns empty bindings, workspace binding stays merged
    await act(async () => {
      await useAppStore.getState().refreshSkills(null, bot.bot_id)
    })
    await flushMicrotasks()
    expect(el.querySelector('[data-bot-skill="pond-teller"]')?.getAttribute('data-skill-bound')).toBe('true')

    // Open and close Settings -> Skills Library
    await act(async () => {
      useAppStore.setState({ settingsOpen: true })
      await useAppStore.getState().refreshSkills(null, null)
    })
    await act(async () => {
      useAppStore.setState({ settingsOpen: false })
    })
    await flushMicrotasks()
    expect(el.querySelector('[data-bot-skill="pond-teller"]')?.getAttribute('data-skill-bound')).toBe('true')
    expect(listCalls.at(-1)?.ws).toBe('ws-ecotown-engine')
  })
})

describe('V41-P1-1: gitSearchSlice surfaces GetGitWorkingStatus errors', () => {
  it('stores formatted error in gitStatusError and pushes toast instead of swallowing errors', async () => {
    const demo = await setupDemo()
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'get_git_working_status') {
        return Promise.reject(
          new ProtocolErrorException({
            code: 'unauthorized',
            message: 'Unauthorized',
            retryable: false,
            recovery_action: { kind: 'none' },
          }),
        )
      }
      return origQuery(req)
    })

    await act(async () => {
      const res = await useAppStore.getState().refreshGitWorkingStatus('ws-demo-1')
      expect(res).toBeNull()
    })

    const bucket = useAppStore.getState().gitSearchByScope['ws-demo-1']
    expect(bucket?.gitStatusError).toBeTruthy()
    expect(bucket?.gitStatusError).not.toBe('Unauthorized')
    expect(useAppStore.getState().toasts.some((t) => t.tone === 'err' && t.text === bucket?.gitStatusError)).toBe(true)
  })
})

describe('V41-P1-5 (INV-V41-07): UserHooksSection & Tier0CliManifestSection', () => {
  it('UserHooksSection uses StyledSelect for workspace scope (0 native select elements) and formats errors via formatProtocolErrorMessage', async () => {
    await setupDemo()
    const el = await mountNode(<UserHooksSection />)
    await flushMicrotasks()

    await act(async () => {
      useAppStore.setState({
        userHooksError: {
          code: 'unauthorized',
          message: 'Unauthorized',
          retryable: false,
          recovery_action: { kind: 'none' },
        },
      })
    })

    // Error alert formats bare Unauthorized into human-readable copy
    const errText = el.querySelector('[data-user-hooks-error]')?.textContent ?? ''
    expect(errText).toBeTruthy()
    expect(errText).not.toBe('Unauthorized')
    expect(errText).toBe(
      formatProtocolErrorMessage({
        code: 'unauthorized',
        message: 'Unauthorized',
        retryable: false,
        recovery_action: { kind: 'none' },
      }),
    )

    // Open Add Hook form -> zero native select elements
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-user-hook-add-btn]')!.click()
    })
    expect(el.querySelectorAll('select').length).toBe(0)
  })

  it('Tier0CliManifestSection exposes optional bin_sha256 field with validation and formats store errors', async () => {
    await setupDemo()
    const el = await mountNode(<Tier0CliManifestSection />)
    await flushMicrotasks()

    await act(async () => {
      useAppStore.setState({
        cliAdapterManifestsError: {
          code: 'validation_failed',
          message: 'ValidationFailed',
          retryable: false,
          recovery_action: { kind: 'none' },
        },
      })
    })

    const errBanner = el.querySelector('[data-slot="tier0-manifest-error"]')
    expect(errBanner).not.toBeNull()
    expect(errBanner?.textContent).toBeTruthy()
    expect(errBanner?.textContent).not.toContain('ValidationFailed')

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-tier0-add-btn]')!.click()
    })
    const dialog = document.querySelector<HTMLElement>('[data-slot="cli-manifest-dialog"]')!
    const shaInput = dialog.querySelector<HTMLInputElement>('[data-tier0-input-bin-sha256]')!
    expect(shaInput).not.toBeNull()

    // Invalid sha256 rejected client-side
    await act(async () => {
      setInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-id]')!, 'v41-cli')
      setInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-name]')!, 'V41 CLI')
      setInputValue(dialog.querySelector<HTMLInputElement>('[data-tier0-input-bin-path]')!, '/usr/bin/true')
      setInputValue(shaInput, 'not-a-valid-sha256')
    })
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-tier0-save-btn]')!.click()
    })
    expect(dialog.querySelector('[data-slot="cli-manifest-form-error"]')).not.toBeNull()

    // Clearing sha256 passes validation and saves cleanly
    await act(async () => {
      setInputValue(shaInput, '')
    })
    await act(async () => {
      dialog.querySelector<HTMLButtonElement>('[data-tier0-save-btn]')!.click()
    })
    await flushMicrotasks()
    expect(document.querySelector('[data-slot="cli-manifest-dialog"]')).toBeNull()
    expect(useAppStore.getState().cliAdapterManifests.some((m) => m.manifest_id === 'v41-cli')).toBe(true)
  })
})

describe('V41-P1-7 (INV-V41-09): RepoMap clean parsing + LSP auto-jump, L0 fallback & F12/Cmd+Click', () => {
  it('RepoMapDrawer strips fence lines, parses path:line: sig, and renders GetRepoMap errors', async () => {
    const demo = await setupDemo()
    const origQuery = demo.query.bind(demo)
    let failRepoMap = false
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'get_repo_map') {
        if (failRepoMap) {
          return Promise.reject(
            new ProtocolErrorException({
              code: 'unauthorized',
              message: 'Unauthorized',
              retryable: false,
              recovery_action: { kind: 'none' },
            }),
          )
        }
        return Promise.resolve({
          op: 'repo_map_snapshot',
          snapshot: {
            workspace_scope_id: 'ws-demo-1',
            head_oid: '0'.repeat(40),
            tracked_tree_digest: 'a'.repeat(64),
            static_segment: {
              kind: 'static_l1',
              content: [
                '## Memory',
                '<<<REPO_MAP>>>',
                'src/game.mjs:14: function spawnVillager(name)',
                '>>>END',
              ].join('\n'),
              estimated_tokens: 80,
              file_count: 1,
            },
            dynamic_segment: {
              kind: 'dynamic_l3',
              content: 'src/world.mjs:27: class EcoTown',
              estimated_tokens: 40,
              file_count: 1,
            },
            total_estimated_tokens: 120,
            used_warm_lsp: false,
            generated_at_ms: Date.now(),
          },
        })
      }
      return origQuery(req)
    })

    const onOpenPath = vi.fn()
    await act(async () => {
      useAppStore.getState().setRepoMapDrawerOpen(true)
    })
    const el = await mountNode(<RepoMapDrawer workspaceScopeId="ws-demo-1" onOpenPath={onOpenPath} />)
    await flushMicrotasks()

    const entries = el.querySelectorAll<HTMLButtonElement>('[data-repomap-entry]')
    expect(entries.length).toBe(2)
    expect(el.textContent).not.toContain('## Memory')
    expect(el.textContent).not.toContain('<<<')

    await act(async () => {
      entries[0].click()
    })
    expect(onOpenPath).toHaveBeenCalledWith('src/game.mjs', 14)

    // Failure surfaces formatted error instead of silent empty drawer
    failRepoMap = true
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-repomap-refresh-btn]')!.click()
    })
    await flushMicrotasks()
    const errEl = el.querySelector('[data-repomap-error]')
    expect(errEl).not.toBeNull()
    expect(errEl?.textContent).not.toBe('Unauthorized')
  })

  it('LspSymbolHoverPopover auto-jumps on single definition, refreshes host status, and shows honest L0 fallback when dormant', async () => {
    const demo = await setupDemo()
    const origQuery = demo.query.bind(demo)
    let statusChecks = 0
    const singleDef: LspLocation = {
      rel_path: 'src/pond.mjs',
      range: { start: { line: 9, character: 0 }, end: { line: 9, character: 12 } },
      preview: 'function tellPondStory()',
    }
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'get_lsp_host_status') {
        statusChecks += 1
        return Promise.resolve({
          op: 'lsp_host_status',
          status: {
            max_live_lsps: 2,
            active_count: 0,
            instances: [
              {
                workspace_scope_id: 'ws-demo-1',
                language_id: 'java_script',
                state: 'dormant',
                rss_bytes: 0,
                effective_ttl_ms: 300_000,
                last_used_at_ms: null,
              },
            ],
          },
        })
      }
      if (req.op === 'lsp_goto_definition') {
        return Promise.resolve({
          op: 'lsp_locations',
          workspace_scope_id: 'ws-demo-1',
          locations: [singleDef],
          truncated: false,
        })
      }
      if (req.op === 'lsp_hover') {
        return Promise.resolve({
          op: 'lsp_hover_result',
          workspace_scope_id: 'ws-demo-1',
          result: {
            rel_path: 'src/main.mjs',
            position: { line: 2, character: 4 },
            contents_markdown: '`function tellPondStory()`',
          },
        })
      }
      return origQuery(req)
    })

    const onNavigate = vi.fn()
    const el = await mountNode(
      <LspSymbolHoverPopover
        open
        workspaceScopeId="ws-demo-1"
        relPath="src/main.mjs"
        position={{ line: 2, character: 4 }}
        onClose={() => {}}
        onNavigateLocation={onNavigate}
      />,
    )
    await flushMicrotasks()

    // Dormant host MUST show L0 lexical fallback honestly (not fake L1 LSP)
    expect(el.querySelector('[data-slot="lsp-symbol-hover-popover"]')?.getAttribute('data-lsp-source-tier')).toBe('l0_lexer')
    expect(el.querySelector('[data-lsp-l0-fallback-notice]')).not.toBeNull()

    const beforeStatusChecks = statusChecks
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-lsp-goto-def-btn]')!.click()
    })
    await flushMicrotasks()

    expect(onNavigate).toHaveBeenCalledWith('src/pond.mjs', 10, 1)
    expect(statusChecks).toBeGreaterThan(beforeStatusChecks)
  })

  it('IdeEditorPane wires F12 in Cm6CodeSurface to LSP gotoDefinition auto-jump', async () => {
    const demo = await setupDemo()
    demo.upsertDemoWorkspaceFileForTest('src/caller.ts', 'const x = helperFn()\n')
    demo.upsertDemoWorkspaceFileForTest('src/helper.ts', 'export function helperFn() { return 1 }\n')

    const st = useAppStore.getState()
    const gitSess = st.sessions.find((s) => s.workspace.kind === 'git_repo')!
    await act(async () => {
      await useAppStore.getState().selectSession(gitSess.session_id)
      await useAppStore.getState().openWorkspaceFile(gitSess.session_id, gitSess.workspace.kind !== 'unbound' ? gitSess.workspace.scope_id : 'ws-demo-1', 'src/caller.ts')
    })

    const origQuery = demo.query.bind(demo)
    let gotoCalled = false
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'lsp_goto_definition') {
        gotoCalled = true
        return Promise.resolve({
          op: 'lsp_locations',
          workspace_scope_id: req.workspace_scope_id,
          locations: [
            {
              rel_path: 'src/helper.ts',
              range: { start: { line: 0, character: 16 }, end: { line: 0, character: 24 } },
              preview: 'export function helperFn()',
            },
          ],
          truncated: false,
        })
      }
      return origQuery(req)
    })

    const el = await mountNode(<IdeEditorPane />)
    // Wait for lazy Cm6CodeSurface to mount
    for (let i = 0; i < 25; i += 1) {
      if (el.querySelector('.cm-content')) break
      await act(async () => {
        await new Promise((r) => setTimeout(r, 20))
      })
    }
    const cmContent = el.querySelector<HTMLElement>('.cm-content')!
    expect(cmContent).not.toBeNull()

    await act(async () => {
      cmContent.dispatchEvent(new KeyboardEvent('keydown', { key: 'F12', bubbles: true, cancelable: true }))
    })
    await flushMicrotasks(10)

    expect(gotoCalled).toBe(true)
    expect(useAppStore.getState().ideActivePath).toBe('src/helper.ts')
  })
})

describe('V41-P1-8 (INV-V41-10): WorkspaceSetPanel sequential add & CommandPalette quick entry', () => {
  it('adds up to 8 linked repos sequentially without rebinding activeSessionId and exposes CommandPalette entry', async () => {
    const demo = await setupDemo()
    const activeSid = useAppStore.getState().activeSessionId!
    const origWorkspace = useAppStore.getState().snapshots[activeSid]?.summary.workspace
    const cmdSpy = vi.spyOn(demo, 'command')

    let pickIdx = 0
    vi.spyOn(demo, 'pickAndBindWorkspace').mockImplementation(async () => {
      pickIdx += 1
      return {
        status: 'bound',
        scope: {
          kind: 'git_repo',
          scope_id: `ws-linked-${pickIdx}`,
          common_dir_hash: `${pickIdx}`.padStart(64, 'e'),
          display_name: `Linked Repo ${pickIdx}`,
          branch: 'main',
          dirty_count: 0,
        },
      }
    })

    const el = await mountNode(<WorkspaceSetPanel />)
    await flushMicrotasks()

    const pickBtn = el.querySelector<HTMLButtonElement>('[data-ws-set-pick-linked-btn]')!
    expect(pickBtn).not.toBeNull()

    for (let i = 0; i < 8; i += 1) {
      await act(async () => {
        pickBtn.click()
      })
      await flushMicrotasks(4)
    }

    expect(el.querySelectorAll('[data-ws-set-draft-root]').length).toBe(8)
    expect(pickBtn.getAttribute('aria-disabled')).toBe('true')
    expect(useAppStore.getState().snapshots[activeSid]?.summary.workspace).toEqual(origWorkspace)
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'bind_workspace')).toBe(false)

    // Toggle RO -> RW on first linked root
    const firstSwitch = el.querySelector<HTMLButtonElement>('[data-ws-set-toggle-ro="linked-repo-1"]')!
    expect(firstSwitch.getAttribute('data-state')).toBe('checked')
    await act(async () => {
      firstSwitch.click()
    })
    expect(firstSwitch.getAttribute('data-state')).toBe('unchecked')

    // CommandPalette exposes Workspace Sets quick entry
    await unmountNode()
    await act(async () => {
      useAppStore.setState({ commandPaletteOpen: true, activeView: 'chat' })
    })
    await mountNode(<CommandPalette />)
    await flushMicrotasks()
    const wsSetsItem = document.querySelector<HTMLElement>('[data-cmd-workspace-sets]')!
    expect(wsSetsItem).not.toBeNull()
    await act(async () => {
      wsSetsItem.click()
    })
    expect(useAppStore.getState().activeView).toBe('projects')
  })
})

describe('V41-P1-9 (INV-V41-11 & INV-V41-12): i18n, Draft CAS, Approvals, ⇧⌘F, Hiring & Layout', () => {
  it('DoctorModal localizes all doctor.*, doctor.detail.*, and fix summaries in en & zh-CN with zero raw keys or proxy strings', async () => {
    const demo = await setupDemo()
    const fullReport: DoctorReport = {
      generated_at_ms: Date.now(),
      ai_guidance_markdown: null,
      checks: [
        {
          check_id: 'runtime',
          domain: 'runtime_and_sandbox',
          severity: 'warning',
          plain_cause_i18n_key: 'doctor.appUnavailable',
          impact_i18n_key: 'doctor.cannotStart',
          suggested_fix_id: 'reset_stale_socket',
          detail_redacted: 'The app needs to restart.',
        },
        {
          check_id: 'repository',
          domain: 'git_ssh_auth',
          severity: 'warning',
          plain_cause_i18n_key: 'doctor.signInNeeded',
          impact_i18n_key: 'doctor.cannotSync',
          suggested_fix_id: 'open_cli_login_escape_hatch',
          detail_redacted: 'Sign in to sync changes.',
        },
        {
          check_id: 'tools',
          domain: 'cli_acp_engines',
          severity: 'warning',
          plain_cause_i18n_key: 'doctor.toolMissing',
          impact_i18n_key: 'doctor.cannotRunTasks',
          suggested_fix_id: 'refresh_probe_cache',
          detail_redacted: 'Check the installed coding tool and sign in.',
        },
        {
          check_id: 'credentials',
          domain: 'keychain_and_secrets',
          severity: 'warning',
          plain_cause_i18n_key: 'doctor.accessLocked',
          impact_i18n_key: 'doctor.cannotSignIn',
          suggested_fix_id: 'open_keychain_access_guide',
          detail_redacted: 'Unlock saved passwords.',
        },
        {
          check_id: 'space',
          domain: 'disk_and_build_cache',
          severity: 'warning',
          plain_cause_i18n_key: 'doctor.spaceLow',
          impact_i18n_key: 'doctor.cannotSave',
          suggested_fix_id: 'prune_diag_cache',
          detail_redacted: 'Free up space before building.',
        },
        {
          check_id: 'connection',
          domain: 'network_connectivity',
          severity: 'ok',
          plain_cause_i18n_key: 'doctor.ready',
          impact_i18n_key: 'doctor.noImpact',
          suggested_fix_id: null,
          detail_redacted: 'Check your connection.',
        },
      ],
    }

    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation((req) => {
      if (req.op === 'run_doctor_checks') {
        return Promise.resolve({ op: 'doctor_report', report: fullReport })
      }
      return origQuery(req)
    })

    await i18n.changeLanguage('zh-CN')
    await act(async () => {
      useAppStore.setState({ doctorModalOpen: true, doctorLastFixSummary: 'Probe cache refreshed.' })
    })
    await mountNode(<DoctorModal />)
    await flushMicrotasks()

    const modalText = document.querySelector('[data-slot="doctor-modal"]')?.textContent ?? ''
    expect(modalText).not.toContain('doctor.')
    expect(modalText).not.toContain('toolMissing')
    expect(modalText).not.toContain('Check the installed coding tool')
    expect(modalText).toContain('未检测到已登录的本地编程引擎')
    expect(modalText).toContain('已刷新引擎状态缓存')
    expect(modalText.toLowerCase()).not.toContain('proxy')
  })

  it('draftPersistence suppresses onBlur during conflict, self-heals empty rev-0 conflict, awaits inFlightSave on keep_local, and keeps genuine 2-window conflicts', async () => {
    vi.useFakeTimers()
    const backing = new DemoTransport({ streamDelayMs: 0 })
    const live = createLiveProxy(backing)

    let releaseFirstSave: (() => void) | null = null
    let holdSave = false
    const origCmd = live.command.bind(live)
    const cmdSpy = vi.spyOn(live, 'command').mockImplementation(async (req) => {
      if (req.op === 'save_session_draft' && holdSave) {
        holdSave = false
        await new Promise<void>((r) => {
          releaseFirstSave = r
        })
      }
      return origCmd(req)
    })

    await act(async () => {
      await useAppStore.getState().setClient(live)
      await useAppStore.getState().bootstrap()
    })
    const sid = useAppStore.getState().activeSessionId!

    // 1. Initial save -> rev 1
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'First local draft')
      vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS)
    })
    await flushMicrotasks()
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(1)

    // 2. Genuine 2-window concurrent edit -> triggers conflict banner (P0-VETO-05 preserved)
    const otherWin = '0194f000-0000-7000-8000-00000000beef'
    backing.p2c.simulateExternalWindowDraftUpdate(sid, 'Window B text', otherWin)
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'Window A text')
      vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS)
    })
    await flushMicrotasks()
    expect(useAppStore.getState().draftConflictBySession[sid]?.server_revision).toBe(2)

    // 3. onBlur while conflict is active MUST NOT fire a stale save
    cmdSpy.mockClear()
    await act(async () => {
      useAppStore.getState().onSessionDraftMutated(sid, 'blur')
    })
    await flushMicrotasks()
    expect(cmdSpy.mock.calls.some(([c]) => c.op === 'save_session_draft')).toBe(false)

    // 4. Hold an in-flight save while calling resolveDraftConflict('keep_local') -> awaits inFlightSave and clears banner on first click
    holdSave = true
    await act(async () => {
      void useAppStore.getState().flushPendingDraftSave(sid)
    })
    await flushMicrotasks(2)
    expect(releaseFirstSave).not.toBeNull()

    let resolveDone = false
    const resolvePromise = useAppStore.getState().resolveDraftConflict(sid, 'keep_local').then(() => {
      resolveDone = true
    })
    await flushMicrotasks(2)
    expect(resolveDone).toBe(false)

    await act(async () => {
      releaseFirstSave?.()
      releaseFirstSave = null
      await resolvePromise
    })
    await flushMicrotasks()
    expect(resolveDone).toBe(true)
    expect(useAppStore.getState().draftConflictBySession[sid]).toBeNull()
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(3)

    // 5. Monotonic revision ordering ignores stale out-of-order session_draft_updated (rev 1 < rev 3)
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'session_draft_updated',
        session_id: sid,
        revision: 1,
        writer_window_id: otherWin,
        updated_at_ms: Date.now(),
        cleared: true,
        seq: 500,
      })
    })
    expect(useAppStore.getState().draftRevisionBySession[sid]).toBe(3)
    expect(useAppStore.getState().draftsBySession[sid]).toBe('Window A text')

    // 6. Empty server_revision === 0 conflict self-heals silently by rebasing to 0 and retrying
    const origSaveMock = cmdSpy.getMockImplementation()!
    let emitEmptyRevZero = true
    cmdSpy.mockImplementation(async (req: CommandRequest) => {
      if (req.op === 'save_session_draft' && emitEmptyRevZero) {
        emitEmptyRevZero = false
        return {
          op: 'session_draft_conflict',
          conflict: {
            session_id: sid,
            server_revision: 0,
            server_text: '',
            server_stashed_text: null,
            server_writer_window_id: '',
            server_updated_at_ms: Date.now(),
          },
        }
      }
      if (req.op === 'save_session_draft' && req.base_revision === 0) {
        return { op: 'session_draft_saved', session_id: sid, updated_at_ms: Date.now(), attachment_count: 0, revision: 1, cleared: false }
      }
      return origSaveMock(req)
    })
    await act(async () => {
      useAppStore.getState().setSessionDraft(sid, 'Self healed text')
      vi.advanceTimersByTime(DRAFT_DEBOUNCE_MS)
    })
    await flushMicrotasks(10)
    expect(useAppStore.getState().draftConflictBySession[sid]).toBeNull()
    expect(releaseFirstSave).toBeNull()
  })

  it('settles liveTurns tool_receipts immediately on tool_approval_resolved and enriches turn_failed copy with model & committed tools', async () => {
    const demo = await setupDemo()
    const sid = useAppStore.getState().activeSessionId!

    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_started',
        session_id: sid,
        turn_id: 'turn-v41-1',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        backend_id: 'codex',
        model_id: 'gpt-5.3-codex',
        seq: 10,
        timestamp_ms: Date.now(),
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'tool_event',
        session_id: sid,
        turn_id: 'turn-v41-1',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 11,
        receipt: {
          call_id: 'call-write-1',
          tool_name: 'write_file',
          tier: 'write_or_command_card',
          status: 'committed',
          summary: 'Wrote index.html',
        },
      })
      useAppStore.getState().applyStreamDelta({
        kind: 'tool_event',
        session_id: sid,
        turn_id: 'turn-v41-1',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 12,
        receipt: {
          call_id: 'call-appr-1',
          tool_name: 'shell',
          tier: 'write_or_command_card',
          status: 'running',
          summary: 'Run npm test',
          payload: {
            kind: 'approval',
            approval_id: 'appr-v41-1',
            tool_name: 'shell',
            target: 'npm test',
            tier: 'l2',
            requires_host_approval_receipt: false,
            resolution: null,
          },
        },
      })
    })

    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation((req) => {
      if (req.op === 'resolve_tool_approval') {
        return Promise.resolve({
          op: 'tool_approval_resolved',
          session_id: sid,
          approval_id: 'appr-v41-1',
          resolution: req.resolution,
          resolved_at_ms: Date.now(),
        })
      }
      return origCmd(req)
    })

    await act(async () => {
      const outcome = await useAppStore.getState().resolveToolApproval({
        sessionId: sid,
        approvalId: 'appr-v41-1',
        resolution: 'approved_once',
        requiresHostReceipt: false,
      })
      expect(outcome).toBe('resolved')
    })

    const settledReceipt = useAppStore
      .getState()
      .liveTurns[sid]?.tool_receipts.find((r) => r.call_id === 'call-appr-1')
    expect(settledReceipt?.status).toBe('running')
    expect(settledReceipt?.payload?.kind === 'approval' && settledReceipt.payload.resolution).toBe('approved_once')

    // Now emit turn_failed with backend_unavailable -> model & committed tool count preserved cleanly
    await act(async () => {
      useAppStore.getState().applyStreamDelta({
        kind: 'turn_failed',
        session_id: sid,
        turn_id: 'turn-v41-1',
        bot_id: 'bot-architect',
        attempt_epoch: 1,
        seq: 13,
        failure: 'chain_exhausted',
        error: {
          code: 'backend_unavailable',
          message: 'BackendUnavailable',
          retryable: true,
          recovery_action: { kind: 'switch_backend', session_id: sid },
        },
        per_slot_reasons: [],
      })
    })

    const inlineErr = useAppStore.getState().sessionErrors[sid]!
    const parsed = parseStructuredChatError({
      code: inlineErr.error.code,
      message: inlineErr.error.message,
      details: inlineErr.error.details,
      recovery_action: inlineErr.error.recovery_action,
      backends: useAppStore.getState().backends,
    })
    expect(parsed.title).toContain('gpt-5.3-codex')
    expect(parsed.reason).toContain('1')
  })

  it('routes ⇧⌘F to IDE workspace search when IDE is active and focus is on document.body, but yields to composer', () => {
    const ideCtx = { sidecarOpen: true, activeWorkbenchTabKind: 'ide', hasWorkspaceScope: true }
    expect(isIdeWorkbenchSearchFocus(document.body, false, ideCtx)).toBe(true)
    expect(isIdeWorkbenchSearchFocus(document.body, true, ideCtx)).toBe(false)

    const composer = document.createElement('textarea')
    composer.setAttribute('data-composer-input', '')
    document.body.appendChild(composer)
    try {
      expect(isIdeWorkbenchSearchFocus(composer, false, ideCtx)).toBe(false)
    } finally {
      composer.remove()
    }

    // Verify ⇧⌘F matches searchHistory binding
    const ev = new KeyboardEvent('keydown', {
      key: 'f',
      shiftKey: true,
      metaKey: isMac,
      ctrlKey: !isMac,
    })
    expect(matches(ev, bindingFor('searchHistory'), isMac)).toBe(true)
  })

  it('HiringDrawer clears hiringLastOfferedBot via Continue Hiring button and on unmount', async () => {
    await setupDemo()
    const offeredBot = useAppStore.getState().bots[0]!

    await act(async () => {
      useAppStore.setState({ hiringSession: null, hiringLastOfferedBot: offeredBot })
    })
    const el = await mountNode(<HiringDrawer />)
    await flushMicrotasks()
    expect(el.querySelector('[data-slot="hiring-offered-card"]')).not.toBeNull()

    // Click Continue hiring button
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-hiring-continue-btn]')!.click()
    })
    expect(useAppStore.getState().hiringLastOfferedBot).toBeNull()

    // Set again and unmount -> clears automatically for next re-entry
    await act(async () => {
      useAppStore.setState({ hiringSession: null, hiringLastOfferedBot: offeredBot })
    })
    await unmountNode()
    expect(useAppStore.getState().hiringLastOfferedBot).toBeNull()
  })

  it('verifies ChatHeader min-w-[72px] & split keys, IdeDiffSurface nowrap/overflow-x-auto, and GlobalSettingsDialog width', async () => {
    await setupDemo()
    const st = useAppStore.getState()
    const sid = st.activeSessionId!
    const bot = st.bots[0]!

    // 1. ChatHeader title min-w-[72px] and localized split options
    const headerEl = await mountNode(
      <ChatHeader
        sessionId={sid}
        sessionTitle="Long Session Title"
        isColdStart={false}
        isStreaming={false}
        target={{ kind: 'direct_bot', bot_id: bot.bot_id }}
        targetName={bot.display_name}
        activeBot={bot}
        activeGroup={null}
        activeGroupMembers={[]}
        workspace={{ kind: 'unbound' }}
        trustedWorkspaces={[]}
        isTauriMode={false}
        openPopover={null}
        onOpenPopoverChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        onPickTarget={() => {}}
      />,
    )
    expect(headerEl.querySelector('[data-chat-title-btn]')?.className).toContain('min-w-[72px]')
    await act(async () => {
      headerEl.querySelector<HTMLButtonElement>('[data-split-pane-btn]')!.click()
    })
    const splitMenuText = document.querySelector('[data-slot="split-layout-menu"]')?.textContent ?? ''
    expect(splitMenuText).not.toContain('chat.split1x1')
    expect(splitMenuText).toContain('1×1')
    expect(splitMenuText).toContain('2×2')

    // 2. IdeDiffSurface toolbar overflow-x-auto and whitespace-nowrap shrink-0 buttons
    await unmountNode()
    const diffEntry: DiffFileEntry = {
      relative_path: 'src/app.ts',
      binary: false,
      added_lines: 1,
      removed_lines: 0,
      hunks: [
        {
          hunk_id: 'h1',
          header: '@@ -1,1 +1,2 @@',
          lines: [
            { kind: 'context', text: 'const a = 1', old_line: 1, new_line: 1 },
            { kind: 'added', text: 'const b = 2', old_line: null, new_line: 2 },
          ],
        },
      ],
    }
    const diffEl = await mountNode(
      <IdeDiffSurface
        relPath="src/app.ts"
        modifiedContent={'const a = 1\nconst b = 2'}
        gitDiffEntry={diffEntry}
        checkpointDiffEntry={null}
        onAskAiReview={() => {}}
        onClose={() => {}}
      />,
    )
    const gitBtn = diffEl.querySelector<HTMLButtonElement>('[data-ide-diff-source-btn="git"]')!
    expect(gitBtn.className).toContain('whitespace-nowrap')
    expect(gitBtn.className).toContain('shrink-0')
    expect(diffEl.querySelector('.overflow-x-auto')).not.toBeNull()

    // 3. GlobalSettingsDialog widened to 900px and 224px nav column
    await unmountNode()
    await act(async () => {
      useAppStore.setState({ settingsOpen: true })
    })
    await mountNode(<GlobalSettingsDialog />)
    const settingsDialog = document.querySelector<HTMLElement>('[data-slot="global-settings-dialog"]')!
    expect(settingsDialog.className).toContain('w-[min(900px,calc(100vw-32px))]')
    expect(settingsDialog.innerHTML).toContain('sm:grid-cols-[224px_1fr]')
  })
})
