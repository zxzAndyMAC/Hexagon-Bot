// @vitest-environment happy-dom
// V414 UI Cure Regression Suite — Part 2 (Groups 6–10):
// - INV-V413-SEC11-01..05: Workspace unbind cascade, ProjectsView mount sync, removeProject/updateProject not_found/conflict self-heal, detachWorkspace & #232 isolation
// - INV-V413-SEC12A-01..03: Modified-workspace error card two-step revert + open_turn_diff, DiffWorkbenchPane two-step confirm + refresh, IdeDiffSurface per-hunk CAS revert
// - INV-V413-SEC12B-01..02: ChatComposer Tab slash completion (0 RPC) + /clear clean & /clear memory
// - INV-V413-SEC12C-01..03: Narrow ChatHeader overflow, AppShell min-w-[320px], flex-nowrap composer, WorkspacePolicy localized error
// - INV-V413-SEC12E-02..03 & 4.14.0 Governance: Hiring source suggestion auto-dismiss, native-CLI-only notice, 4.14.0 & 7-locale 3,205-key parity
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  AgentBackendStatus,
  DiffFileEntry,
  ProjectEntry,
  TurnDiffSnapshot,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import uiPackageJson from '../package.json'
import { APP_VERSION, DEFAULT_APP_VERSION } from '@/lib/appVersion'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException } from '@/transport'
import { cascadeDemoWorkspaceUnbind } from '@/transport/demoW3Services'
import { TooltipProvider } from '@/components/ui/tooltip'
import { ProjectsView } from '@/components/views/ProjectsView'
import { StructuredErrorCard } from '@/components/chat/StructuredErrorCard'
import { DiffWorkbenchPane } from '@/components/views/DiffWorkbenchPane'
import { IdeDiffSurface } from '@/components/views/ide/IdeDiffSurface'
import { DiffHunkBlock } from '@/components/views/DiffHunkBlock'
import { ChatComposer } from '@/components/chat/ChatComposer'
import { ChatHeader } from '@/components/chat/ChatHeader'
import { AppShell } from '@/components/shell/AppShell'
import { WorkspacePolicySection } from '@/components/chat/WorkspacePolicySection'
import { HiringDrawer } from '@/components/hiring/HiringDrawer'
import { parseStructuredChatError } from '@/lib/formatProtocolError'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

const ALL_LOCALES = {
  en: enLocale,
  es: esLocale,
  fr: frLocale,
  ja: jaLocale,
  pt: ptLocale,
  'zh-CN': zhCnLocale,
  'zh-TW': zhTwLocale,
} as const
const LATIN_LOCALES = ['en', 'es', 'fr', 'pt'] as const
const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized|SharedCheckout|QuotaReserveGate)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

function flattenKeys(obj: unknown, prefix = ''): Record<string, string> {
  const out: Record<string, string> = {}
  if (!obj || typeof obj !== 'object') return out
  for (const [k, v] of Object.entries(obj as Record<string, unknown>)) {
    const next = prefix ? `${prefix}.${k}` : k
    if (typeof v === 'string') out[next] = v
    else if (v && typeof v === 'object') Object.assign(out, flattenKeys(v, next))
  }
  return out
}

async function readSrcRelative(relPath: string): Promise<string> {
  const fsSpecifier = 'node:fs'
  const fsMod = (await import(/* @vite-ignore */ fsSpecifier)) as {
    readFileSync: (p: URL, enc: string) => string
  }
  return fsMod.readFileSync(new URL(relPath, import.meta.url), 'utf8')
}

let container: HTMLDivElement | null = null
let root: Root | null = null
let demo: DemoTransport

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = document.createElement('div')
  document.body.appendChild(container)
  root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider delayDuration={0}>{node}</TooltipProvider>)
  })
  return container
}

beforeEach(async () => {
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
  })
  demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
})

afterEach(async () => {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  container?.remove()
  container = null
  vi.restoreAllMocks()
})

describe('V414 Group 6 (V413 §11): Workspace unbind sync, ProjectsView mount refresh & remove/update self-heal', () => {
  it('INV-V413-SEC11-01, SEC11-04, SEC11-05: unbindWorkspace cascades through clearIdeScopeBucket -> onWorkspaceUnbound without breaking detachWorkspace or #232', async () => {
    const st = useAppStore.getState()
    const ws = st.boundWorkspaces[0]!
    const scopeId = ws.scope_id
    const bot0 = st.bots[0]!

    const proj: ProjectEntry = {
      project_id: 'proj-ghost-1',
      workspace: ws,
      kind: 'git_repo',
      display_name: 'Ghost Repo',
      default_bot_id: bot0.bot_id,
      rules_markdown: '',
      pinned: false,
      archived: false,
      rev: 1,
      created_at_ms: 1000,
      updated_at_ms: 1000,
    }
    await act(async () => {
      useAppStore.setState((s) => ({
        projects: [proj],
        bots: s.bots.map((b, i) => (i === 0 ? { ...b, default_workspace_id: scopeId } : b)),
        sidebarProjectFilterScopeId: scopeId,
        editingProjectId: proj.project_id,
        lookAroundSuggestions: [
          {
            suggestion_id: 'sugg-1',
            bot_id: bot0.bot_id,
            workspace_scope_id: scopeId,
            title: 'Patrol',
            evidence_summary: 'check',
            status: 'pending',
            created_at_ms: 1000,
          },
        ],
        worktreesByScope: { [scopeId]: [] },
      }))
    })

    // detachWorkspace must NOT prune state.projects or boundWorkspaces
    const sid = useAppStore.getState().activeSessionId!
    await act(async () => {
      await useAppStore.getState().detachWorkspace(sid)
    })
    expect(useAppStore.getState().projects.some((p) => p.project_id === proj.project_id)).toBe(true)

    const refreshProjectsSpy = vi.spyOn(useAppStore.getState(), 'refreshProjects').mockResolvedValue(undefined)
    const refreshNeedsYouSpy = vi.spyOn(useAppStore.getState(), 'refreshNeedsYou').mockResolvedValue(undefined)

    // unbindWorkspace -> clearIdeScopeBucket -> onWorkspaceUnbound prunes all matching state
    await act(async () => {
      await useAppStore.getState().unbindWorkspace(scopeId)
    })
    const after = useAppStore.getState()
    expect(after.projects.some((p) => p.project_id === proj.project_id)).toBe(false)
    expect(after.bots.find((b) => b.bot_id === bot0.bot_id)?.default_workspace_id).toBeNull()
    expect(after.lookAroundSuggestions).toHaveLength(0)
    expect(after.sidebarProjectFilterScopeId).toBeNull()
    expect(after.editingProjectId).toBeNull()
    expect(after.worktreesByScope[scopeId]).toBeUndefined()
    expect(refreshProjectsSpy).toHaveBeenCalled()
    expect(refreshNeedsYouSpy).toHaveBeenCalledWith(null)

    // Demo helper mirrors daemon cascade
    const mockCtx = {
      projects: [proj],
      bots: [{ ...bot0, default_workspace_id: scopeId }],
      lookAroundSuggestions: [
        {
          suggestion_id: 'sugg-2',
          bot_id: bot0.bot_id,
          workspace_scope_id: scopeId,
          title: 'Patrol',
          evidence_summary: 'check',
          status: 'pending' as const,
          created_at_ms: 1000,
        },
      ],
    }
    cascadeDemoWorkspaceUnbind(mockCtx, scopeId)
    expect(mockCtx.projects).toHaveLength(0)
    expect(mockCtx.bots[0].default_workspace_id).toBeNull()
    expect(mockCtx.lookAroundSuggestions).toHaveLength(0)
  })

  it('INV-V413-SEC11-02 & SEC11-03: ProjectsView refreshes projects & workspaceSets on mount, and removeProject/updateProject self-heal on not_found & conflict', async () => {
    const refreshProjectsSpy = vi.spyOn(useAppStore.getState(), 'refreshProjects').mockResolvedValue(undefined)
    const refreshSetsSpy = vi.spyOn(useAppStore.getState(), 'refreshWorkspaceSets').mockResolvedValue([])
    await mountNode(<ProjectsView />)
    expect(refreshProjectsSpy).toHaveBeenCalled()
    expect(refreshSetsSpy).toHaveBeenCalled()

    const ws = useAppStore.getState().boundWorkspaces[0]!
    const ghost: ProjectEntry = {
      project_id: 'proj-missing-404',
      workspace: ws,
      kind: 'git_repo',
      display_name: 'Missing',
      default_bot_id: null,
      rules_markdown: '',
      pinned: false,
      archived: false,
      rev: 1,
      created_at_ms: 1000,
      updated_at_ms: 1000,
    }
    await act(async () => {
      useAppStore.setState({ projects: [ghost], editingProjectId: ghost.project_id })
    })

    // DemoTransport now rejects missing project with not_found -> removeProject prunes locally + refreshes
    refreshProjectsSpy.mockClear()
    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      const ok = await useAppStore.getState().removeProject(ghost.project_id, 1)
      expect(ok).toBe(false)
    })
    expect(useAppStore.getState().projects.some((p) => p.project_id === ghost.project_id)).toBe(false)
    expect(useAppStore.getState().editingProjectId).toBeNull()
    expect(refreshProjectsSpy).toHaveBeenCalledTimes(1)
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'unbind_workspace')).toBe(false)

    // Conflict on updateProject triggers refreshProjects for fresh rev
    await act(async () => {
      const added = await useAppStore.getState().addProject(ws, { display_name: 'RealProj' })
      expect(added).not.toBeNull()
      refreshProjectsSpy.mockClear()
      const updated = await useAppStore.getState().updateProject(added!.project_id, 999, {
        display_name: 'StaleRev',
      })
      expect(updated).toBeNull()
    })
    expect(refreshProjectsSpy).toHaveBeenCalledTimes(1)
  })
})

describe('V414 Group 7 (V413 §12A): Turn diff two-step revert & IDE Diff per-hunk CAS revert', () => {
  it('INV-V413-SEC12A-01: modified-workspace StructuredErrorCard shows View Changes + two-step alertdialog Revert Turn (0 RPC on 1st click / Esc, 0 blind retry)', async () => {
    const model = parseStructuredChatError({
      code: 'secret_redaction_blocked',
      message: 'Turn failed after modifying workspace files (2): red.txt, blue.txt',
      details: 'Turn failed after modifying workspace files (2): red.txt, blue.txt',
      workspaceBound: true,
    })
    expect(model.primaryAction?.kind).toBe('open_turn_diff')

    const onAction = vi.fn()
    const onRevert = vi.fn().mockResolvedValue(true)
    const el = await mountNode(
      <StructuredErrorCard
        model={model}
        canRetryTurn={false}
        canRevertTurnCheckpoint
        onAction={onAction}
        onRevertTurnCheckpoint={onRevert}
      />,
    )
    expect(el.querySelector('[data-retry-last-turn-btn]')).toBeNull()
    const viewBtn = el.querySelector<HTMLButtonElement>('[data-error-primary-action="open_turn_diff"]')!
    expect(viewBtn).not.toBeNull()
    await act(async () => {
      viewBtn.click()
    })
    expect(onAction).toHaveBeenCalledWith('open_turn_diff', undefined)

    // First click opens inline alertdialog with 0 RPC
    const revertBtn = el.querySelector<HTMLButtonElement>('[data-revert-turn-checkpoint-btn]')!
    await act(async () => {
      revertBtn.click()
    })
    const dialog = el.querySelector<HTMLElement>('[data-slot="revert-turn-confirm-dialog"]')!
    expect(dialog).not.toBeNull()
    expect(dialog.getAttribute('role')).toBe('alertdialog')
    expect(onRevert).not.toHaveBeenCalled()

    // Escape closes dialog with 0 RPC
    await act(async () => {
      dialog.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }))
    })
    expect(el.querySelector('[data-slot="revert-turn-confirm-dialog"]')).toBeNull()
    expect(onRevert).not.toHaveBeenCalled()

    // Re-open and confirm -> invokes revert RPC once
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-revert-turn-checkpoint-btn]')!.click()
    })
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-revert-turn-confirm-btn]')!.click()
    })
    expect(onRevert).toHaveBeenCalledTimes(1)
  })

  it('INV-V413-SEC12A-02 & SEC12A-03: DiffWorkbenchPane uses two-step confirm + refreshes diff on revert, and IdeDiffSurface + DiffHunkBlock expose aria-labeled CAS hunk revert buttons', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const fileEntry: DiffFileEntry = {
      relative_path: '分块.txt',
      binary: false,
      added_lines: 2,
      removed_lines: 0,
      current_sha256: 'c'.repeat(64),
      hunks: [
        {
          hunk_id: 'h1',
          header: '@@ -1,1 +1,2 @@',
          lines: [{ kind: 'added', old_line: null, new_line: 2, text: 'line A' }],
        },
        {
          hunk_id: 'h2',
          header: '@@ -10,1 +11,2 @@',
          lines: [{ kind: 'added', old_line: null, new_line: 12, text: 'line B' }],
        },
      ],
    }
    const turnDiff: TurnDiffSnapshot = {
      session_id: sid,
      turn_id: 'turn-hunks-2',
      checkpoint_available: true,
      total_added_lines: 2,
      total_removed_lines: 0,
      files: [fileEntry],
      generated_at_ms: Date.now(),
    }

    // 1. IdeDiffSurface renders 2 CAS hunk revert buttons with aria-label
    const onRevertHunk = vi.fn()
    const ideDiffEl = await mountNode(
      <IdeDiffSurface
        relPath="分块.txt"
        modifiedContent={'line 1\nline A\n'}
        gitDiffEntry={null}
        checkpointDiffEntry={fileEntry}
        turnId="turn-hunks-2"
        checkpointAvailable
        onRevertHunk={onRevertHunk}
        onAskAiReview={() => {}}
        onClose={() => {}}
      />,
    )
    const hunkBtns = ideDiffEl.querySelectorAll<HTMLButtonElement>('[data-revert-hunk-btn]')
    expect(hunkBtns).toHaveLength(2)
    expect(hunkBtns[0].getAttribute('aria-label')).toContain('分块.txt')
    await act(async () => {
      hunkBtns[1].click()
    })
    expect(onRevertHunk).toHaveBeenCalledWith('分块.txt', 1, 'c'.repeat(64))

    // 2. DiffHunkBlock button has aria-label
    const blockEl = await mountNode(
      <DiffHunkBlock
        relPath="分块.txt"
        hunk={fileEntry.hunks[0]}
        hunkIndex={0}
        turnId="turn-hunks-2"
        checkpointAvailable
        currentSha256={'c'.repeat(64)}
        isLiveTurnRunning={false}
        revertingHunkKey={null}
        pendingAnnotations={[]}
        totalPendingCount={0}
        onRevertHunk={onRevertHunk}
        onAddAnnotation={() => ({ ok: true })}
      />,
    )
    const blockBtn = blockEl.querySelector<HTMLButtonElement>('[data-revert-hunk-btn="分块.txt:0"]')!
    expect(blockBtn.getAttribute('aria-label')).toBeTruthy()

    // 3. DiffWorkbenchPane two-step alertdialog + revertTurnCheckpoint refreshes loadTurnDiff
    const loadTurnDiffSpy = vi.spyOn(useAppStore.getState(), 'loadTurnDiff').mockResolvedValue(turnDiff)
    await act(async () => {
      useAppStore.setState({ turnDiffBySession: { [sid]: turnDiff } })
    })
    const paneEl = await mountNode(<DiffWorkbenchPane />)
    loadTurnDiffSpy.mockClear()

    const cmdSpy = vi.spyOn(demo, 'command')
    await act(async () => {
      paneEl.querySelector<HTMLButtonElement>('[data-revert-turn-checkpoint-btn]')!.click()
    })
    expect(paneEl.querySelector('[role="alertdialog"]')).not.toBeNull()
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'revert_turn_checkpoint')).toBe(false)

    await act(async () => {
      paneEl.querySelector<HTMLButtonElement>('[data-revert-turn-confirm-btn]')!.click()
    })
    expect(cmdSpy.mock.calls.some(([r]) => r.op === 'revert_turn_checkpoint')).toBe(true)
    expect(loadTurnDiffSpy).toHaveBeenCalledWith(sid, 'turn-hunks-2', { silent: true })
  })
})

describe('V414 Group 8 (V413 §12B): Slash Tab completion & /clear clean|memory', () => {
  it('INV-V413-SEC12B-01 & SEC12B-02: Tab completes /clear with 0 RPC, Enter runs /clear clean & /clear memory, extra text clears draft only', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const rotateSpy = vi.spyOn(useAppStore.getState(), 'rotateContextEpoch').mockResolvedValue(null)
    const cmdSpy = vi.spyOn(demo, 'command')
    const textareaRef = { current: null as HTMLTextAreaElement | null }

    const renderComposer = () => (
      <ChatComposer
        sessionId={sid}
        mac
        isTauriMode={false}
        isColdStart={false}
        liveTurnActive={false}
        workspace={{ kind: 'unbound' }}
        observedWorkspacePaths={[]}
        activeGroup={null}
        activeGroupMembers={[]}
        activeBackend={useAppStore.getState().backends[0] ?? null}
        activeModel="gpt-5"
        contextUsage={null}
        backendPopoverOpen={false}
        onBackendPopoverOpenChange={() => {}}
        onPopoverCloseAutoFocus={() => {}}
        onBackendSelect={async () => {}}
        onOpenFilePicker={() => {}}
        onIngestCandidates={async () => {}}
        onSend={async () => {}}
        textareaRef={textareaRef}
      />
    )

    const el = await mountNode(renderComposer())
    const ta = el.querySelector<HTMLTextAreaElement>('textarea')!
    const setValueAndChange = async (val: string) => {
      await act(async () => {
        const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value')?.set
        setter?.call(ta, val)
        ta.selectionStart = val.length
        ta.selectionEnd = val.length
        ta.dispatchEvent(new Event('input', { bubbles: true }))
      })
    }

    // Type "/cle" -> Tab completes to "/clear " with 0 RPC / 0 rotation
    await setValueAndChange('/cle')
    await act(async () => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', bubbles: true }))
    })
    expect(useAppStore.getState().draftsBySession[sid]).toBe('/clear ')
    expect(rotateSpy).not.toHaveBeenCalled()
    expect(cmdSpy).not.toHaveBeenCalled()

    // Type "/clear clean" + Enter -> clean_slate
    await setValueAndChange('/clear clean')
    await act(async () => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    expect(rotateSpy).toHaveBeenCalledWith(
      expect.objectContaining({ sessionId: sid, inheritMode: 'clean_slate' }),
    )

    // Type "/clear memory" + Enter -> memory_only
    rotateSpy.mockClear()
    await setValueAndChange('/clear memory')
    await act(async () => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    expect(rotateSpy).toHaveBeenCalledWith(
      expect.objectContaining({ sessionId: sid, inheritMode: 'memory_only' }),
    )

    // Type "/clear extra unknown words" + Enter -> clears draft only (0 rotation)
    rotateSpy.mockClear()
    await setValueAndChange('/clear extra unknown words')
    await act(async () => {
      ta.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
    })
    expect(rotateSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().draftsBySession[sid]).toBe('')
  })
})

describe('V414 Group 9 (V413 §12C): Narrow header overflow, single-row composer & localized workspace policy error', () => {
  it('INV-V413-SEC12C-01 & SEC12C-02: ChatHeader overflow menu & AppShell min-w-[320px] & flex-nowrap composer', async () => {
    const sid = useAppStore.getState().activeSessionId!
    const ws = useAppStore.getState().boundWorkspaces[0]!
    const el = await mountNode(
      <AppShell macOverride={false}>
        <ChatHeader
          sessionId={sid}
          sessionTitle="超长对话标题测试"
          isColdStart={false}
          isStreaming={false}
          target={{ kind: 'direct_bot', bot_id: 'bot-architect' }}
          targetName="Architect"
          activeBot={useAppStore.getState().bots[0] ?? null}
          activeGroup={null}
          activeGroupMembers={[]}
          workspace={ws}
          trustedWorkspaces={useAppStore.getState().boundWorkspaces}
          isTauriMode={false}
          openPopover={null}
          onOpenPopoverChange={() => {}}
          onPopoverCloseAutoFocus={() => {}}
          onPickTarget={() => {}}
        />
      </AppShell>,
    )
    const main = el.querySelector<HTMLElement>('[data-slot="main-workspace"]')!
    expect(main.className).toContain('min-w-[320px]')
    const header = el.querySelector<HTMLElement>('[data-slot="chat-header"]')!
    expect(header.className).toContain('overflow-hidden')
    const ideControls = el.querySelector<HTMLElement>('[data-slot="chat-header-ide-controls"]')!
    expect(ideControls.className).toContain('@lg:inline-flex')
    const overflowBtn = el.querySelector<HTMLButtonElement>('[data-chat-header-overflow-btn]')!
    expect(overflowBtn).not.toBeNull()
    await act(async () => {
      overflowBtn.click()
    })
    expect(document.querySelector('[data-slot="chat-header-overflow-menu"]')).not.toBeNull()
  })

  it('INV-V413-SEC12C-03: workspacePolicySlice formats Unauthorized in all locales and WorkspacePolicySection guards bare enums', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const sid = useAppStore.getState().activeSessionId!
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req) => {
      if (req.op === 'get_workspace_context_policy') {
        throw new ProtocolErrorException({
          code: 'unauthorized',
          message: 'Unauthorized',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      return origQuery(req)
    })
    await act(async () => {
      await useAppStore.getState().fetchWorkspaceContextPolicy(sid)
    })
    const storedErr = useAppStore.getState().workspacePolicyErrorBySession[sid]
    expect(storedErr).toBe(zhCnLocale.errors.unauthorized)
    expect(storedErr).not.toBe('Unauthorized')

    // Defensive fallback if raw enum is passed directly to WorkspacePolicySection
    const secEl = await mountNode(
      <WorkspacePolicySection policy={null} loading={false} error="Unauthorized" />,
    )
    expect(secEl.textContent).toBe(zhCnLocale.errors.unauthorized)
    expect(secEl.textContent).not.toContain('Unauthorized')
  })
})

describe('V414 Group 10 (V413 §12E & 4.14.0 Governance): Hiring auto-dismiss, native-CLI notice & version/i18n parity', () => {
  it('INV-V413-SEC12E-02 & SEC12E-03: HiringDrawer shows native-CLI-only notice, offer auto-dismisses source banner, cancel leaves it intact', async () => {
    await act(async () => {
      await i18n.changeLanguage('zh-CN')
    })
    const nativeOnlyBackends: AgentBackendStatus[] = [
      {
        ...useAppStore.getState().backends[0]!,
        backend_id: 'codex-cli',
        display_name: 'Codex CLI',
        kind: 'cli',
        ui_status: { primary: 'ready', sub_badges: [] },
      },
    ]
    await act(async () => {
      useAppStore.setState({ backends: nativeOnlyBackends, hiringSession: null })
    })
    const el = await mountNode(<HiringDrawer />)
    expect(el.querySelector('[data-slot="hiring-native-cli-only-notice"]')).not.toBeNull()
    expect(el.textContent).toContain(zhCnLocale.hiring.nativeCliOnlyNoticeTitle)

    // When an HTTP direct_llm provider is ready, native-CLI-only notice disappears
    const withHttp: AgentBackendStatus[] = [
      ...nativeOnlyBackends,
      {
        ...nativeOnlyBackends[0],
        backend_id: 'openai-http',
        display_name: 'OpenAI',
        kind: 'direct_llm',
        ui_status: { primary: 'ready', sub_badges: [] },
      },
    ]
    await act(async () => {
      useAppStore.setState({ backends: withHttp })
    })
    expect(el.querySelector('[data-slot="hiring-native-cli-only-notice"]')).toBeNull()

    // Passive suggestion -> cancel preserves banner; offer auto-dismisses it
    await act(async () => {
      useAppStore.getState().openHiringWithContext({
        roleIntent: '教画画的老师',
        sourceSessionId: 'sess-art-1',
        sourceSeq: 7,
        source: 'passive_suggestion',
      })
    })
    expect(useAppStore.getState().hiringSourceSuggestionKey).toBe('sess-art-1:7')
    await act(async () => {
      await useAppStore.getState().startHiringSession({ roleIntent: '教画画的老师' })
      await useAppStore.getState().cancelHiringSession('user_cancelled')
    })
    expect(useAppStore.getState().dismissedHiringSuggestionsBySession['sess-art-1:7']).toBeUndefined()

    await act(async () => {
      useAppStore.getState().openHiringWithContext({
        roleIntent: '教画画的老师',
        sourceSessionId: 'sess-art-1',
        sourceSeq: 7,
        source: 'passive_suggestion',
      })
      await useAppStore.getState().startHiringSession({ roleIntent: '教画画的老师' })
      const bot = await useAppStore.getState().extendHiringOffer({ displayName: '画画老师' })
      expect(bot).not.toBeNull()
    })
    expect(useAppStore.getState().dismissedHiringSuggestionsBySession['sess-art-1:7']).toBe(true)
    expect(useAppStore.getState().hiringSourceSuggestionKey).toBeNull()
  })

  it('enforces 4.17.0 version parity, 7-locale 3,233-key symmetry, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and store.ts === 4276 lines', async () => {
    expect(DEFAULT_APP_VERSION).toBe('4.17.0')
    expect(APP_VERSION).toBe('4.17.0')
    expect(uiPackageJson.version).toBe('4.17.0')

    const enFlat = flattenKeys(enLocale)
    const enKeys = Object.keys(enFlat).sort()
    expect(enKeys).toHaveLength(3233)

    const v414Keys = [
      'errors.policyDeniedWorkspaceBoundaryAuto',
      'errors.secretRedactionBlocked',
      'skills.createFormatHint',
      'ide.saveSecretRedactionBlocked',
      'toolCard.summaryUnverifiedEffect',
      'toolCard.summaryWorkspaceChanges',
      'toolCard.summaryProcessCleanupUnconfirmedUnbound',
      'toolCard.summaryReconciliationRequiredUnbound',
      'chat.toolOutcomeUnknownHintUnbound',
      'chat.systemNoticeAssignmentChanged',
      'chat.headerMoreActions',
      'errors.codexWorkspaceApprovalsUnverified',
      'errors.unknownSideEffectUnbound',
      'errors.skillDigestChangedTitle',
      'errors.skillDigestChangedHint',
      'errors.skillWorktreeDivergenceTitle',
      'errors.skillWorktreeDivergenceHint',
      'skills.reconfirmChangedBadge',
      'recovery.bannerUnknownProcessUnbound',
      'recovery.bannerUnknownProcessRestartUnbound',
      'needsYou.liveProcessCleanupReconciliationSummaryUnbound',
      'needsYou.unknownProcessCleanupWarnUnbound',
      'diff.viewChangesAction',
      'diff.revertTurnAction',
      'diff.revertTurnConfirmTitle',
      'diff.revertTurnConfirmDesc',
      'diff.revertTurnConfirmAction',
      'diff.revertHunkAria',
      'ide.diffCheckpointHunksTitle',
      'hiring.nativeCliOnlyNoticeTitle',
      'hiring.nativeCliOnlyNoticeDesc',
      'hiring.configureHttpProviderBtn',
    ] as const

    for (const [locale, data] of Object.entries(ALL_LOCALES)) {
      const flat = flattenKeys(data)
      const keys = Object.keys(flat).sort()
      expect(keys, `${locale} key count`).toHaveLength(3233)
      expect(keys, `${locale} exact key parity`).toEqual(enKeys)
      for (const k of v414Keys) {
        const v = flat[k]
        expect(v, `${locale}.${k} present`).toBeTruthy()
        expect(FORBIDDEN_RE.test(v), `${locale}.${k} FORBIDDEN_RE`).toBe(false)
      }
      if ((LATIN_LOCALES as readonly string[]).includes(locale)) {
        expect(CJK_RE.test(JSON.stringify(data)), `${locale} Latin CJK leak`).toBe(false)
      }
    }

    const storeLines = (await readSrcRelative('./store.ts')).split('\n').length - 1
    expect(storeLines).toBe(4276)
  })
})
