// V49-UI-FINAL (§7 U1-TAIL + Version 4.9.0) Regression Suite:
// - INV-V48-SEC7-01: DoctorModal error clearing, refresh_probe_cache backend sync, & dedicated doctorRefreshFailed copy
// - INV-V48-SEC7-02: IDE AI streaming busy guard (banner + tree/save guard) vs approval-wait-only 100% pass-through
// - INV-V48-SEC7-03: L0 lexical reference 1-based column navigation via openFileAtLocation (line 16 col 13, not EOL)
// - INV-V48-SEC7-04: Worktree branch switch optimistic & concurrent Git status/branches/log sync + cached workspace.branch backfill
// - INV-V48-SEC7-05: UnifiedThreadsView legacy "Offline demo" sanitization & backend display_name / unknownEngine (0 raw UUIDs)
// - INV-V48-SEC7-06: Zero English/UUID leaks across PtyDrawer/enginesD61Slice, RepoMapDrawer/LspSymbolHoverPopover, & RichToolReceiptCard
// - INV-V48-SEC7-07: D16.3 WebContent memory & idle CPU governance + D2.4 Interactive SVG Iron Red Line
// - 7-locale parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and 4.9.0 version parity
import { act, type ReactElement } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  ActiveRunEntry,
  AgentBackendStatus,
  CommandRequest,
  CommandResponse,
  DoctorReport,
  NeedsYouEntry,
  QueryRequest,
  QueryResponse,
  ToolReceiptSummary,
  UnifiedThreadRow,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import uiPackageJson from '../package.json'
import { APP_VERSION, DEFAULT_APP_VERSION } from '@/lib/appVersion'
import {
  extractToolExitCode,
  localizeToolReceiptSummary,
} from '@/lib/formatProtocolError'
import { useAppStore } from '@/store'
import { ARTIFACTS_LRU_CAP } from '@/stores/artifactsSlice'
import { deriveWorkspaceTurnActivityState } from '@/stores/workspaceWorkbenchSlice'
import { DemoTransport, ProtocolErrorException } from '@/transport'
import { TooltipProvider } from '@/components/ui/tooltip'
import { DoctorModal } from '@/components/views/DoctorModal'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { UnifiedThreadsView } from '@/components/views/UnifiedThreadsView'
import { LspSymbolHoverPopover } from '@/components/ide/LspSymbolHoverPopover'
import { RepoMapDrawer } from '@/components/ide/RepoMapDrawer'
import { PtyDrawer } from '@/components/shell/PtyDrawer'
import { RichToolReceiptCard } from '@/components/chat/RichToolReceiptCard'
import { ArtifactPreviewPane } from '@/components/artifacts/ArtifactPreviewPane'
import { ArtifactSandboxFrame } from '@/components/artifacts/ArtifactSandboxFrame'
import { InlineArtifactPreviewCard } from '@/components/artifacts/InlineArtifactPreviewCard'
import {
  INLINE_IDLE_HIBERNATE_MS,
  INLINE_OFFVIEWPORT_GRACE_MS,
  inlineArtifactPool,
  MAX_ACTIVE_INLINE_FRAMES,
  resetInlineArtifactPoolForTest,
} from '@/components/artifacts/inlineArtifactPool'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

let root: Root | null = null
let host: HTMLElement | null = null

async function mountNode(node: ReactElement): Promise<HTMLElement> {
  if (root) {
    await act(async () => {
      root!.unmount()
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

async function flushMicrotasks(rounds = 4): Promise<void> {
  for (let i = 0; i < rounds; i += 1) {
    await act(async () => {
      await Promise.resolve()
    })
  }
}

async function setupDemoStore(lang = 'zh-CN') {
  await i18n.changeLanguage(lang)
  const demo = new DemoTransport({ streamDelayMs: 0 })
  await act(async () => {
    await useAppStore.getState().setClient(demo)
    await useAppStore.getState().bootstrap()
  })
  return demo
}

beforeEach(() => {
  resetInlineArtifactPoolForTest()
})

afterEach(async () => {
  vi.useRealTimers()
  vi.restoreAllMocks()
  resetInlineArtifactPoolForTest()
  if (root) {
    await act(async () => {
      root!.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
  document.documentElement.dataset.theme = 'light'
})

describe('V49-UI-FINAL (§7 U1-TAIL + 4.9.0): INV-V48-SEC7-01..07', () => {
  it('INV-V48-SEC7-01: DoctorModal clears workbenchP2Error on open/close, refreshes backends on refresh_probe_cache success, and renders dedicated doctorRefreshFailed (never errors.internal)', async () => {
    const demo = await setupDemoStore('zh-CN')

    const doctorReport: DoctorReport = {
      generated_at_ms: Date.now(),
      checks: [
        {
          check_id: 'chk-engines',
          domain: 'cli_acp_engines',
          severity: 'warning',
          plain_cause_i18n_key: 'doctor.detail.engines',
          impact_i18n_key: 'doctor.detail.checkTool',
          detail_redacted: 'Check the installed coding tool and sign in.',
          suggested_fix_id: 'refresh_probe_cache',
        },
      ],
      ai_guidance_markdown: null,
    }

    const updatedBackend: AgentBackendStatus = {
      ...useAppStore.getState().backends[0],
      backend_id: '0195a1b2-c3d4-7000-8000-000000000777',
      display_name: 'Codex Refreshed 4.9',
    }

    let listBackendsCalls = 0
    let doctorCheckCalls = 0
    let failMode: 'none' | 'internal' | 'backend_unavailable' = 'none'

    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'run_doctor_checks') {
        doctorCheckCalls += 1
        return { op: 'doctor_report', report: doctorReport }
      }
      if (req.op === 'list_backends') {
        listBackendsCalls += 1
        return { op: 'backend_list', backends: [updatedBackend] }
      }
      return origQuery(req)
    })

    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'apply_doctor_fix' && req.fix_id === 'refresh_probe_cache') {
        if (failMode === 'internal') {
          throw new ProtocolErrorException({
            code: 'internal',
            message: 'Internal',
            retryable: true,
            recovery_action: { kind: 'none' },
          })
        }
        if (failMode === 'backend_unavailable') {
          throw new ProtocolErrorException({
            code: 'backend_unavailable',
            message: 'probe timed out',
            retryable: true,
            recovery_action: { kind: 'none' },
          })
        }
        return {
          op: 'doctor_fix_applied',
          fix_id: 'refresh_probe_cache',
          applied: true,
          summary: 'Probe cache refreshed.',
        }
      }
      return origCmd(req)
    })

    // Seed stale shared error before opening modal -> opening DoctorModal MUST clear it
    useAppStore.setState({
      workbenchP2Error: {
        code: 'internal',
        message: 'Stale error from another view',
        retryable: false,
        recovery_action: { kind: 'none' },
      },
      doctorModalOpen: false,
    })

    await mountNode(<DoctorModal />)
    await act(async () => {
      useAppStore.getState().setDoctorModalOpen(true)
    })
    await flushMicrotasks()

    expect(useAppStore.getState().workbenchP2Error).toBeNull()
    expect(document.querySelector('[data-doctor-error]')).toBeNull()

    // Click refresh_probe_cache -> succeeds, re-runs doctor checks AND refreshes backends
    const fixBtn = document.querySelector<HTMLButtonElement>('[data-doctor-fix-btn="refresh_probe_cache"]')!
    expect(fixBtn).not.toBeNull()
    const checksBefore = doctorCheckCalls
    const backendsBefore = listBackendsCalls
    await act(async () => {
      fixBtn.click()
    })
    await flushMicrotasks()

    expect(doctorCheckCalls).toBeGreaterThan(checksBefore)
    expect(listBackendsCalls).toBeGreaterThan(backendsBefore)
    expect(useAppStore.getState().backends.some((b) => b.display_name === 'Codex Refreshed 4.9')).toBe(true)

    // Inject internal error -> renders dedicated p2b.doctorRefreshFailed, NEVER generic errors.internal
    failMode = 'internal'
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-doctor-fix-btn="refresh_probe_cache"]')!.click()
    })
    await flushMicrotasks()
    const errInternal = document.querySelector<HTMLElement>('[data-doctor-error]')!
    expect(errInternal).not.toBeNull()
    expect(errInternal.textContent).toBe(zhCnLocale.p2b.doctorRefreshFailed)
    expect(errInternal.textContent).not.toContain(zhCnLocale.errors.internal)

    // Inject backend_unavailable error -> also renders dedicated p2b.doctorRefreshFailed
    failMode = 'backend_unavailable'
    await act(async () => {
      document.querySelector<HTMLButtonElement>('[data-doctor-fix-btn="refresh_probe_cache"]')!.click()
    })
    await flushMicrotasks()
    const errUnavail = document.querySelector<HTMLElement>('[data-doctor-error]')!
    expect(errUnavail).not.toBeNull()
    expect(errUnavail.textContent).toBe(zhCnLocale.p2b.doctorRefreshFailed)
    expect(errUnavail.textContent).not.toContain(zhCnLocale.errors.internal)

    // Closing DoctorModal clears workbenchP2Error
    await act(async () => {
      useAppStore.getState().setDoctorModalOpen(false)
    })
    await flushMicrotasks()
    expect(useAppStore.getState().workbenchP2Error).toBeNull()
  })

  it('INV-V48-SEC7-02: IdeEditorPane blocks Create/Rename/Save with D37 busy banner during AI streaming, allows 100% editing during approval-wait-only, and stays busy when mixed runs exist', async () => {
    const demo = await setupDemoStore('zh-CN')
    const st = useAppStore.getState()
    const gitSess = st.sessions.find((s) => s.workspace.kind === 'git_repo')!
    if (gitSess.workspace.kind !== 'git_repo') throw new Error('expected git_repo workspace')
    const scopeId = gitSess.workspace.scope_id
    demo.upsertDemoWorkspaceFileForTest('src/main.rs', 'fn main() {}\n')

    const writeSpy = vi.fn()
    const createSpy = vi.fn()
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'write_workspace_file') writeSpy(req)
      if (req.op === 'create_workspace_entry') createSpy(req)
      return origCmd(req)
    })

    await act(async () => {
      await useAppStore.getState().selectSession(gitSess.session_id)
      await useAppStore.getState().openWorkspaceFile(gitSess.session_id, scopeId, 'src/main.rs')
      useAppStore.getState().updateIdeDraft('src/main.rs', 'fn main() { /* edited */ }\n')
      useAppStore.getState().setIdeTreeCollapsed(false)
    })

    const streamingRun: ActiveRunEntry = {
      session_id: gitSess.session_id,
      turn_id: 'turn-stream-1',
      bot_id: 'bot-1',
      session_title: gitSess.title,
      phase: 'streaming',
      started_at_ms: Date.now(),
      updated_at_ms: Date.now(),
    }

    // 1. Active streaming turn -> banner visible, tree create disabled, Save guarded & preserves draft
    useAppStore.setState({
      activeRuns: [streamingRun],
      liveTurns: {},
      needsYouEntries: [],
      toasts: [],
    })

    const el = await mountNode(<IdeEditorPane />)
    await flushMicrotasks()

    const banner = el.querySelector<HTMLElement>('[data-ide-ai-busy-banner]')
    expect(banner).not.toBeNull()
    expect(banner!.className).toContain('border-l-[var(--orange)]')
    expect(banner!.textContent).toContain(zhCnLocale.ide.aiStreamingBusyBanner)

    const newFileBtn = el.querySelector<HTMLButtonElement>('[data-ide-tree-new-file]')!
    const newFolderBtn = el.querySelector<HTMLButtonElement>('[data-ide-tree-new-folder]')!
    expect(newFileBtn.getAttribute('aria-disabled')).toBe('true')
    expect(newFolderBtn.getAttribute('aria-disabled')).toBe('true')
    await act(async () => {
      newFileBtn.click()
    })
    expect(el.querySelector('[data-ide-inline-input="create_file"]')).toBeNull()

    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-save-btn]')!.click()
    })
    await flushMicrotasks()
    expect(writeSpy).not.toHaveBeenCalled()
    expect(useAppStore.getState().ideDraftsByPath['src/main.rs']).toBe('fn main() { /* edited */ }\n')
    expect(useAppStore.getState().toasts.some((toast) => toast.text === zhCnLocale.ide.aiStreamingBusySaveHint)).toBe(true)

    // 2. Approval-wait-only (activeRun phase = 'waiting_approval') -> NO banner, Create/Rename/Save 100% allowed!
    const waitingRun: ActiveRunEntry = {
      ...streamingRun,
      phase: 'waiting_approval',
    }
    await act(async () => {
      useAppStore.setState({ activeRuns: [waitingRun] })
    })
    await flushMicrotasks()

    expect(el.querySelector('[data-ide-ai-busy-banner]')).toBeNull()
    expect(el.querySelector<HTMLButtonElement>('[data-ide-tree-new-file]')!.getAttribute('aria-disabled')).not.toBe('true')
    expect(el.querySelector<HTMLButtonElement>('[data-ide-tree-new-folder]')!.getAttribute('aria-disabled')).not.toBe('true')

    // Verify Save works during approval-wait-only
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-save-btn]')!.click()
    })
    await flushMicrotasks()
    expect(writeSpy).toHaveBeenCalledTimes(1)

    // Verify Create entry works during approval-wait-only
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-ide-tree-new-file]')!.click()
    })
    const inlineInput = el.querySelector<HTMLInputElement>('[data-ide-inline-input="create_file"]')!
    expect(inlineInput).not.toBeNull()

    // 3. Pure state derivation matrix: pending approval in liveTurn or needsYou vs mixed concurrent runs
    const approvalReceipt: ToolReceiptSummary = {
      call_id: 'call-apr-1',
      tool_name: 'native_write',
      tier: 'write_or_command_card',
      status: 'running',
      summary: 'Native workspace edit',
      affected_target: 'a.txt',
      payload: {
        kind: 'approval',
        approval_id: 'apr-1',
        tool_name: 'native_write',
        target: 'a.txt',
        tier: 'l1',
        requires_host_approval_receipt: false,
        resolution: null,
      },
    }
    const needsYouApproval: NeedsYouEntry = {
      item_id: 'ny-apr-1',
      title: 'Approve write',
      summary: 'a.txt',
      severity: 'medium',
      workspace_scope_id: scopeId,
      detail: {
        kind: 'tool_approval',
        session_id: gitSess.session_id,
        turn_id: 'turn-live-apr',
        approval_id: 'apr-1',
        tool_name: 'native_write',
        target: 'a.txt',
        tier: 'l1',
        requires_host_approval_receipt: false,
      },
      requires_host_approval_receipt: false,
      rev: 1,
      created_at_ms: Date.now(),
    }

    // Live turn pending approval -> approval-wait-only
    const liveApprovalState = deriveWorkspaceTurnActivityState({
      scopeId,
      sessions: [gitSess],
      snapshots: {},
      liveTurns: {
        [gitSess.session_id]: { turn_id: 'turn-live-apr', tool_receipts: [approvalReceipt] },
      },
      activeRuns: [],
      needsYouEntries: [],
      worktreesByScope: {},
    })
    expect(liveApprovalState).toEqual({
      isActiveTurnRunning: true,
      isApprovalWaitOnly: true,
      isAiStreamingOutput: false,
      currentSessionWaitingApproval: false,
      siblingBusySessionNames: [],
      siblingBusySessionCount: 0,
    })

    // NeedsYou pending approval -> approval-wait-only
    const nyApprovalState = deriveWorkspaceTurnActivityState({
      scopeId,
      sessions: [{ ...gitSess, is_running: true }],
      snapshots: {},
      liveTurns: {},
      activeRuns: [],
      needsYouEntries: [needsYouApproval],
      worktreesByScope: {},
    })
    expect(nyApprovalState).toEqual({
      isActiveTurnRunning: true,
      isApprovalWaitOnly: true,
      isAiStreamingOutput: false,
      currentSessionWaitingApproval: false,
      siblingBusySessionNames: [],
      siblingBusySessionCount: 0,
    })

    // Mixed concurrent runs on same scope (one waiting approval + one streaming) -> MUST be streaming busy!
    const mixedState = deriveWorkspaceTurnActivityState({
      scopeId,
      sessions: [gitSess],
      snapshots: {},
      liveTurns: {},
      activeRuns: [
        waitingRun,
        { ...streamingRun, turn_id: 'turn-stream-2', phase: 'streaming' },
      ],
      needsYouEntries: [needsYouApproval],
      worktreesByScope: {},
    })
    expect(mixedState).toEqual({
      isActiveTurnRunning: true,
      isApprovalWaitOnly: false,
      isAiStreamingOutput: true,
      currentSessionWaitingApproval: false,
      siblingBusySessionNames: [],
      siblingBusySessionCount: 0,
    })
  })

  it('INV-V48-SEC7-03: LspSymbolHoverPopover passes 1-based column (character + 1) at all click sites and IdeEditorPane routes through openFileAtLocation to exact (line=16, col=13)', async () => {
    const demo = await setupDemoStore('en')
    const st = useAppStore.getState()
    const gitSess = st.sessions.find((s) => s.workspace.kind === 'git_repo')!
    if (gitSess.workspace.kind !== 'git_repo') throw new Error('expected git_repo workspace')
    const scopeId = gitSess.workspace.scope_id

    const orbitContent = [
      'const tau = 6.283185307179586;',
      ...Array.from({ length: 14 }, (_, i) => `const line${i + 2} = ${i + 2};`),
      'export const fullCircle = tau * 1.0000000000000000000;',
    ].join('\n')
    demo.upsertDemoWorkspaceFileForTest('orbit.js', orbitContent)

    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'lsp_find_references') {
        return {
          op: 'lsp_locations',
          workspace_scope_id: scopeId,
          locations: [
            {
              rel_path: 'orbit.js',
              range: {
                start: { line: 15, character: 12 },
                end: { line: 15, character: 15 },
              },
              preview: 'export const fullCircle = tau * 1.0;',
            },
          ],
          truncated: false,
        }
      }
      if (req.op === 'lsp_goto_definition') {
        return {
          op: 'lsp_locations',
          workspace_scope_id: scopeId,
          locations: [
            {
              rel_path: 'orbit.js',
              range: {
                start: { line: 0, character: 6 },
                end: { line: 0, character: 9 },
              },
              preview: 'const tau = 6.283185307179586;',
            },
          ],
          truncated: false,
        }
      }
      return origQuery(req)
    })

    // 1. Standalone popover click sites verify 1-based col = character + 1
    const onNav = vi.fn()
    const popEl = await mountNode(
      <LspSymbolHoverPopover
        open
        workspaceScopeId={scopeId}
        relPath="orbit.js"
        position={{ line: 0, character: 6 }}
        onClose={() => {}}
        onNavigateLocation={onNav}
      />,
    )
    await flushMicrotasks()

    await act(async () => {
      popEl.querySelector<HTMLButtonElement>('[data-lsp-find-refs-btn]')!.click()
    })
    await flushMicrotasks()
    await act(async () => {
      popEl.querySelector<HTMLButtonElement>('[data-lsp-ref-item]')!.click()
    })
    expect(onNav).toHaveBeenCalledWith('orbit.js', 16, 13)

    await act(async () => {
      popEl.querySelector<HTMLButtonElement>('[data-lsp-goto-def-btn]')!.click()
    })
    await flushMicrotasks()
    expect(onNav).toHaveBeenCalledWith('orbit.js', 1, 7)

    // 2. Inside IdeEditorPane: clicking reference calls openFileAtLocation and sets exact (line=16, col=13)
    const openAtLocSpy = vi.spyOn(useAppStore.getState(), 'openFileAtLocation')
    await act(async () => {
      await useAppStore.getState().selectSession(gitSess.session_id)
      await useAppStore.getState().openWorkspaceFile(gitSess.session_id, scopeId, 'orbit.js')
    })

    const ideEl = await mountNode(<IdeEditorPane />)
    await flushMicrotasks()

    await act(async () => {
      ideEl.querySelector<HTMLButtonElement>('[data-ide-lsp-hover-trigger]')!.click()
    })
    await flushMicrotasks()

    await act(async () => {
      ideEl.querySelector<HTMLButtonElement>('[data-lsp-find-refs-btn]')!.click()
    })
    await flushMicrotasks()

    await act(async () => {
      ideEl.querySelector<HTMLButtonElement>('[data-lsp-ref-item]')!.click()
    })
    await flushMicrotasks()

    expect(openAtLocSpy).toHaveBeenCalledWith(gitSess.session_id, scopeId, 'orbit.js', 16, 13)
    const after = useAppStore.getState()
    expect(after.ideJumpTarget).toMatchObject({ path: 'orbit.js', line: 16 })
    expect(after.ideJumpColTarget).toMatchObject({ path: 'orbit.js', line: 16, col: 13 })
    expect(after.ideJumpColTarget?.nonce).toBe(after.ideJumpTarget?.nonce)
  })

  it('INV-V48-SEC7-04: switchWorktreeBranch refreshes git status/branches/log and refreshGitWorkingStatus backfills cached workspace.branch across boundWorkspaces, sessions, and snapshots', async () => {
    const demo = await setupDemoStore('en')
    const st = useAppStore.getState()
    const gitSess = st.sessions.find((s) => s.workspace.kind === 'git_repo')!
    if (gitSess.workspace.kind !== 'git_repo') throw new Error('expected git_repo workspace')
    const scopeId = gitSess.workspace.scope_id

    const gitWs = gitSess.workspace
    await act(async () => {
      await useAppStore.getState().selectSession(gitSess.session_id)
      useAppStore.setState((s) => ({
        boundWorkspaces: [
          { ...gitWs, branch: 'qa-independent' },
          ...s.boundWorkspaces.filter((w) => w.scope_id !== scopeId),
        ],
        sessions: s.sessions.map((sess) =>
          sess.session_id === gitSess.session_id && sess.workspace.kind === 'git_repo'
            ? { ...sess, workspace: { ...sess.workspace, branch: 'qa-independent' } }
            : sess,
        ),
        snapshots: s.snapshots[gitSess.session_id]
          ? {
              ...s.snapshots,
              [gitSess.session_id]: {
                ...s.snapshots[gitSess.session_id],
                summary: {
                  ...s.snapshots[gitSess.session_id].summary,
                  workspace: { ...gitWs, branch: 'qa-independent' },
                },
              },
            }
          : s.snapshots,
      }))
    })

    const sharedWt: WorktreeSummary = {
      worktree_id: 'wt-shared-sec7',
      workspace_scope_id: scopeId,
      kind: 'shared_checkout',
      branch_name: 'qa-independent',
      display_label: 'qa-independent',
      lifecycle: { kind: 'active' },
      head_oid: '1111111111111111',
      active_turn_count: 0,
      destructive_git_blocked: false,
      active_leases: [],
    }
    useAppStore.setState((s) => ({
      worktreesByScope: { ...s.worktreesByScope, [scopeId]: [sharedWt] },
    }))

    const seenOps: string[] = []
    let commitLogLimit: number | null | undefined = null
    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      seenOps.push(req.op)
      if (req.op === 'get_git_working_status' && req.workspace_scope_id === scopeId) {
        return {
          op: 'git_working_status',
          status: {
            workspace_scope_id: scopeId,
            branch: 'qa-held',
            head_oid: '2222222222222222',
            ahead: 0,
            behind: 0,
            entries: [],
            truncated: false,
          },
        }
      }
      if (req.op === 'list_git_branches' && req.workspace_scope_id === scopeId) {
        return {
          op: 'git_branch_list',
          workspace_scope_id: scopeId,
          branches: [
            { name: 'qa-held', is_current: true, is_remote: false, head_oid: '2222222222222222' },
            { name: 'qa-independent', is_current: false, is_remote: false, head_oid: '1111111111111111' },
          ],
          truncated: false,
        }
      }
      if (req.op === 'get_git_commit_log' && req.workspace_scope_id === scopeId) {
        commitLogLimit = req.limit
        return {
          op: 'git_commit_log',
          workspace_scope_id: scopeId,
          commits: [],
          next_cursor: null,
          has_more: false,
        }
      }
      return origQuery(req)
    })

    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'switch_worktree_branch') {
        return {
          op: 'worktree_switched',
          worktree: {
            ...sharedWt,
            branch_name: req.branch_name,
            display_label: req.branch_name,
            head_oid: '2222222222222222',
          },
        }
      }
      return origCmd(req)
    })

    await act(async () => {
      await useAppStore.getState().switchWorktreeBranch('wt-shared-sec7', scopeId, 'qa-held')
    })

    expect(seenOps).toContain('get_git_working_status')
    expect(seenOps).toContain('list_git_branches')
    expect(seenOps).toContain('get_git_commit_log')
    expect(commitLogLimit).toBe(15)

    const after = useAppStore.getState()
    expect(after.gitSearchByScope[scopeId]?.gitStatus?.branch).toBe('qa-held')
    expect(after.ideGitStatusByScope[scopeId]?.branch).toBe('qa-held')
    const boundWs = after.boundWorkspaces.find((w) => w.scope_id === scopeId)
    expect(boundWs?.kind === 'git_repo' ? boundWs.branch : null).toBe('qa-held')
    const sessWs = after.sessions.find((s) => s.session_id === gitSess.session_id)?.workspace
    expect(sessWs?.kind === 'git_repo' ? sessWs.branch : null).toBe('qa-held')
    const snapWs = after.snapshots[gitSess.session_id]?.summary.workspace
    expect(snapWs?.kind === 'git_repo' ? snapWs.branch : null).toBe('qa-held')
  })

  it('INV-V48-SEC7-05: UnifiedThreadsView sanitizes legacy "Offline demo" title to sidebar.newChat and resolves backend display_name or unknownEngine with 0 raw UUIDs in text', async () => {
    const demo = await setupDemoStore('zh-CN')
    const codexUuid = '0195a1b2-c3d4-7000-8000-111122223333'
    const unknownUuid = '0195a1b2-c3d4-7000-8000-999988887777'

    const baseBackend = useAppStore.getState().backends[0]
    const realCodexBackend: AgentBackendStatus = {
      ...baseBackend,
      backend_id: codexUuid,
      display_name: 'Codex 真机引擎',
      kind: 'cli',
      ui_status: { ...baseBackend.ui_status, primary: 'ready' },
    }

    const rows: UnifiedThreadRow[] = [
      {
        session_id: 'sess-thr-codex',
        title: 'Offline demo',
        status_facet: 'idle',
        backend_id: codexUuid,
        workspace_label: 'practice',
        worktree_branch: 'main',
        active_epoch_no: 1,
        has_needs_you: false,
        has_verify_alert: false,
        updated_at_ms: Date.now(),
      },
      {
        session_id: 'sess-thr-unknown',
        title: 'Offline demo',
        status_facet: 'failed',
        backend_id: unknownUuid,
        workspace_label: 'practice',
        worktree_branch: null,
        active_epoch_no: 2,
        has_needs_you: false,
        has_verify_alert: false,
        updated_at_ms: Date.now() - 1000,
      },
    ]

    const origQuery = demo.query.bind(demo)
    vi.spyOn(demo, 'query').mockImplementation(async (req: QueryRequest): Promise<QueryResponse> => {
      if (req.op === 'list_unified_threads') {
        return { op: 'unified_thread_list', rows, next_cursor: null, has_more: false }
      }
      return origQuery(req)
    })

    useAppStore.setState({
      backends: [realCodexBackend],
      unifiedThreadsOpen: true,
    })

    await mountNode(<UnifiedThreadsView />)
    await flushMicrotasks()

    const dialog = document.querySelector<HTMLElement>('[data-slot="unified-threads-view"]')!
    expect(dialog).not.toBeNull()
    expect(dialog.textContent).not.toContain('Offline demo')
    expect(dialog.textContent).toContain(zhCnLocale.sidebar.newChat)
    expect(dialog.textContent).toContain('Codex 真机引擎')
    expect(dialog.textContent).toContain(zhCnLocale.p2b.unknownEngine)
    expect(dialog.textContent).not.toContain(codexUuid)
    expect(dialog.textContent).not.toContain(unknownUuid)

    const row1 = dialog.querySelector<HTMLElement>('[data-unified-thread-row="sess-thr-codex"]')!
    const row2 = dialog.querySelector<HTMLElement>('[data-unified-thread-row="sess-thr-unknown"]')!
    expect(row1.getAttribute('data-thread-backend-id')).toBe(codexUuid)
    expect(row2.getAttribute('data-thread-backend-id')).toBe(unknownUuid)
  })

  it('INV-V48-SEC7-06: Zero English/UUID leaks across PtyDrawer/enginesD61Slice, RepoMapDrawer/LspSymbolHoverPopover (zh-CN), and failed command RichToolReceiptCard', async () => {
    const demo = await setupDemoStore('zh-CN')
    const codexUuid = '0195a1b2-c3d4-7000-8000-abcdef123456'
    const unknownUuid = '0195a1b2-c3d4-7000-8000-fedcba654321'
    const sid = useAppStore.getState().activeSessionId!
    const baseBackend = useAppStore.getState().backends[0]
    const codexBackend: AgentBackendStatus = {
      ...baseBackend,
      backend_id: codexUuid,
      display_name: 'Codex CLI',
    }

    // 6a. enginesD61Slice.switchSessionToCliPty resolves backend_id -> display_name and PtyDrawer renders 0 raw UUIDs
    const origCmd = demo.command.bind(demo)
    vi.spyOn(demo, 'command').mockImplementation(async (req: CommandRequest): Promise<CommandResponse> => {
      if (req.op === 'switch_to_cli_pty') {
        return {
          op: 'cli_pty_switched',
          lease: {
            lease_id: 'lease-sec7-1',
            session_id: sid,
            bot_id: 'bot-1',
            backend_id: codexUuid,
            pty_session_id: 'pty-sec7-1',
            state: 'cli_pty_owner',
            handoff_mode: 'exclusive_lease_handoff',
            started_at_ms: Date.now(),
          },
        }
      }
      return origCmd(req)
    })

    useAppStore.setState({ backends: [codexBackend] })
    await act(async () => {
      await useAppStore.getState().switchSessionToCliPty(sid, 'bot-1')
    })

    // Also add an unresolved UUID tab title to verify fallback label
    useAppStore.setState((s) => ({
      ptyDrawerOpen: true,
      ptyTabs: [
        ...s.ptyTabs,
        {
          id: 'pty-unknown-tab',
          title: unknownUuid,
          session: {
            pty_session_id: 'pty-unknown-tab',
            session_id: sid,
            title: unknownUuid,
            state: 'running',
            dimensions: { cols: 80, rows: 24 },
            started_at_ms: Date.now(),
          },
          chunks: [],
          totalChunksReceived: 0,
          oscEvents: [],
          backpressure: null,
          exited: null,
        },
      ],
    }))

    const ptyEl = await mountNode(<PtyDrawer />)
    await flushMicrotasks()

    const leaseBar = ptyEl.querySelector<HTMLElement>('[data-slot="pty-d61-lease-bar"]')!
    expect(leaseBar).not.toBeNull()
    expect(leaseBar.textContent).toContain('Codex CLI')
    expect(leaseBar.textContent).not.toContain(codexUuid)
    expect(ptyEl.textContent).not.toContain(codexUuid)
    expect(ptyEl.textContent).not.toContain(unknownUuid)
    expect(ptyEl.textContent).toContain(zhCnLocale.p2b.unknownEngine)

    // 6b. RepoMapDrawer & LspSymbolHoverPopover in zh-CN: ZERO "L0" / "L1" / "L3" / "tok" / "LSP" leaks
    useAppStore.setState({
      repoMapDrawerOpen: true,
      repoMapByScope: {
        'ws-sec7': {
          workspace_scope_id: 'ws-sec7',
          used_warm_lsp: false,
          static_segment: {
            kind: 'static_l1',
            content: 'src/orbit.js:1: export const tau = 6.28',
            estimated_tokens: 120,
            file_count: 1,
          },
          dynamic_segment: {
            kind: 'dynamic_l3',
            content: 'src/orbit.js:16: export const fullCircle = tau',
            estimated_tokens: 45,
            file_count: 1,
          },
          total_estimated_tokens: 165,
        },
      },
    })

    const codeIntelEl = await mountNode(
      <div>
        <RepoMapDrawer workspaceScopeId="ws-sec7" sessionId={sid} onOpenPath={() => {}} />
        <LspSymbolHoverPopover
          open
          workspaceScopeId="ws-sec7"
          relPath="src/orbit.js"
          position={{ line: 0, character: 6 }}
          onClose={() => {}}
          onNavigateLocation={() => {}}
        />
      </div>,
    )
    await flushMicrotasks()

    const repoMapText = codeIntelEl.querySelector('[data-slot="repo-map-drawer"]')!.textContent ?? ''
    const lspTierText = codeIntelEl.querySelector('[data-lsp-tier-badge]')!.textContent ?? ''
    expect(repoMapText).toContain('词法索引')
    expect(repoMapText).toContain('静态核心符号')
    expect(repoMapText).toContain('当前上下文符号')
    expect(repoMapText).toContain('词元')
    expect(repoMapText).toContain('静态')
    expect(repoMapText).toContain('动态')
    expect(repoMapText).not.toMatch(/\b(?:L0|L1|L3|LSP|tok)\b/)
    expect(lspTierText === '语义索引' || lspTierText === '词法索引').toBe(true)
    expect(lspTierText).not.toMatch(/\b(?:L0|L1|L3|LSP|tok)\b/)

    // 6c. EXIT_CODE_RE formats + boilerplate stripping + RichToolReceiptCard deduplication
    expect(extractToolExitCode('exit_code=1')).toBe(1)
    expect(extractToolExitCode('exit-code 2')).toBe(2)
    expect(extractToolExitCode('exit code 3')).toBe(3)
    expect(extractToolExitCode('exited with code 4')).toBe(4)

    const nonApprovalClean = localizeToolReceiptSummary(
      'exit_code=1 Command . No output from the command.',
      { failed: true, approved: false },
    )
    expect(nonApprovalClean).toContain('执行失败（退出码 1）')
    expect(nonApprovalClean).toContain('命令未产生输出')
    expect(nonApprovalClean).not.toContain('exit_code=')
    expect(nonApprovalClean).not.toContain('Command .')
    expect(nonApprovalClean).not.toContain('No output from')

    const nativeFailedClean = localizeToolReceiptSummary(
      'Native command failed (exit_code=2): missing target',
      { failed: true },
    )
    expect(nativeFailedClean).toContain('执行失败（退出码 2）')
    expect(nativeFailedClean).toContain('missing target')
    expect(nativeFailedClean).not.toContain('Native command failed')
    expect(nativeFailedClean).not.toContain('exit_code=')

    // RichToolReceiptCard renders "执行失败（退出码 1）" EXACTLY ONCE (deduplicated between badge & summary)
    const failedCmdReceipt: ToolReceiptSummary = {
      call_id: 'call-fail-acp-empty',
      tool_name: 'native_command',
      tier: 'write_or_command_card',
      status: 'failed',
      summary: 'exit_code=1 Command . No output from the command.',
      affected_target: 'make test',
      payload: null,
    }
    const cardEl = await mountNode(
      <RichToolReceiptCard receipt={failedCmdReceipt} turnId="turn-fail-1" sessionId={sid} forcedExpanded />,
    )
    const cardText = cardEl.textContent ?? ''
    const occurrences = cardText.match(/执行失败（退出码 1）/g) ?? []
    expect(occurrences).toHaveLength(1)
    expect(cardText).toContain('命令未产生输出')
    expect(cardText).not.toContain('exit_code=')
    expect(cardText).not.toContain('Command .')
    expect(cardText).not.toContain('No output from')
  })

  it('INV-V48-SEC7-07: D16.3 memory/idle governance + unified sandboxed SVG routing (all inline SVG -> sandbox iframe + 0ms collapse revoke + 30s idle hibernate + 1-click resume, teardown about:blank, workbench hibernation, LRU=2 + tab-close clear)', async () => {
    const demo = await setupDemoStore('zh-CN')
    expect(MAX_ACTIVE_INLINE_FRAMES).toBe(2)
    expect(INLINE_OFFVIEWPORT_GRACE_MS).toBe(800)
    expect(INLINE_IDLE_HIBERNATE_MS).toBe(30_000)
    expect(ARTIFACTS_LRU_CAP).toBe(2)

    const staticSvg = '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="10"/></svg>'
    const onclickMoonSvg =
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" onclick="this.dataset.phase=\'full\'"><circle cx="50" cy="50" r="40"/></svg>'
    const scriptMoonSvg =
      '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><circle cx="50" cy="50" r="40"/><script>window.moon=1;</script></svg>'

    // Controlled IntersectionObserver that records rootMargin
    const recordedMargins: string[] = []
    const ioCallbacks = new Map<Element, IntersectionObserverCallback>()
    class MockIO implements IntersectionObserver {
      readonly root = null
      readonly rootMargin: string
      readonly scrollMargin = '0px'
      readonly thresholds = [0]
      private cb: IntersectionObserverCallback
      constructor(cb: IntersectionObserverCallback, opts?: IntersectionObserverInit) {
        this.cb = cb
        this.rootMargin = opts?.rootMargin ?? '0px'
        recordedMargins.push(this.rootMargin)
      }
      observe(el: Element) {
        ioCallbacks.set(el, this.cb)
      }
      unobserve(el: Element) {
        ioCallbacks.delete(el)
      }
      disconnect() {}
      takeRecords(): IntersectionObserverEntry[] {
        return []
      }
    }
    const origIO = globalThis.IntersectionObserver
    globalThis.IntersectionObserver = MockIO as unknown as typeof IntersectionObserver

    const triggerHit = (el: Element, isIntersecting: boolean) => {
      const cb = ioCallbacks.get(el)
      if (!cb) return
      cb(
        [{ isIntersecting, target: el } as unknown as IntersectionObserverEntry],
        {} as IntersectionObserver,
      )
    }

    const revokedBlobUrls: string[] = []
    let blobSeq = 0
    const createObjectUrlSpy = vi
      .spyOn(URL, 'createObjectURL')
      .mockImplementation(() => `blob:sec7-${++blobSeq}`)
    const revokeObjectUrlSpy = vi
      .spyOn(URL, 'revokeObjectURL')
      .mockImplementation((url: string) => {
        revokedBlobUrls.push(url)
      })

    const stageEvents: string[] = []
    const stagedDocs: string[] = []
    let stageSeq = 0
    const stageArtifactPreview = vi.fn(async (htmlDoc: string) => {
      const token = `sec7-tok-${++stageSeq}`
      stagedDocs.push(htmlDoc)
      stageEvents.push(`stage:${token}`)
      return { url: `hex-artifact://localhost/${token}`, token }
    })
    const revokeArtifactPreview = vi.fn(async (token: string) => {
      stageEvents.push(`revoke:${token}`)
    })

    const tauriLike = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
      mode: 'tauri' as const,
      stageArtifactPreview,
      revokeArtifactPreview,
    })
    await act(async () => {
      await useAppStore.getState().setClient(tauriLike)
    })

    try {
      // 1. Static SVG routes uniformly through sandboxed hex-artifact:// iframe in pool + immediate 0ms collapse unmount & revoke
      const staticEl = await mountNode(
        <InlineArtifactPreviewCard id="static-svg-1" kind="svg" content={staticSvg} title="Static Icon" />,
      )
      await flushMicrotasks()

      const staticCard = staticEl.querySelector('[data-slot="inline-artifact-card"]')!
      expect(staticCard.getAttribute('data-inline-artifact-mode')).toBe('sandbox_iframe')
      await act(async () => {
        triggerHit(staticCard, true)
      })
      await flushMicrotasks()

      expect(staticEl.querySelector('img')).toBeNull()
      expect(staticEl.querySelector('[data-slot="artifact-sandbox-iframe"]')).not.toBeNull()
      expect(stageArtifactPreview).toHaveBeenCalledTimes(1)
      expect(inlineArtifactPool.getActiveIds()).toEqual(['static-svg-1'])

      // Collapse static SVG -> body unmounts, iframe removed, pool released, and staged token revoked immediately
      await act(async () => {
        staticEl.querySelector<HTMLButtonElement>('[data-inline-artifact-collapse]')!.click()
      })
      await flushMicrotasks()
      expect(staticEl.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
      expect(staticEl.querySelector('[data-inline-artifact-body-wrap]')).toBeNull()
      expect(inlineArtifactPool.getActiveIds()).toHaveLength(0)
      expect(stageEvents).toContain('revoke:sec7-tok-1')

      // 2. Interactive SVGs (both onclick= and <script>) -> sandboxed hex-artifact:// iframe in pool + rootMargin 40px
      stageArtifactPreview.mockClear()
      stagedDocs.length = 0
      vi.useFakeTimers()
      const interEl = await mountNode(
        <div>
          <InlineArtifactPreviewCard id="moon-onclick" kind="svg" content={onclickMoonSvg} title="Moon Click" />
          <InlineArtifactPreviewCard id="moon-script" kind="svg" content={scriptMoonSvg} title="Moon Script" />
        </div>,
      )
      await flushMicrotasks()
      expect(recordedMargins).toContain('40px 0px')

      const moonCards = Array.from(interEl.querySelectorAll('[data-slot="inline-artifact-card"]'))
      await act(async () => {
        triggerHit(moonCards[0], true)
        triggerHit(moonCards[1], true)
      })
      await flushMicrotasks()

      expect(inlineArtifactPool.getActiveIds().sort()).toEqual(['moon-onclick', 'moon-script'])
      const interactiveIframes = Array.from(
        interEl.querySelectorAll<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]'),
      )
      expect(interactiveIframes).toHaveLength(2)
      expect(interEl.querySelector('img')).toBeNull()
      expect(stageArtifactPreview).toHaveBeenCalledTimes(2)
      // Verify auto-resize snippet disconnects on pagehide/unload and skips when document.hidden
      expect(stagedDocs[0]).toContain('document.hidden')
      expect(stagedDocs[0]).toContain('pagehide')
      expect(stagedDocs[0]).toContain('ro.disconnect()')

      // Mark frames as loaded so 8s load timeout does not fire during 30s idle governance check
      await act(async () => {
        for (const f of interactiveIframes) {
          f.dispatchEvent(new Event('load'))
        }
      })

      // Pointer hover pauses 30s idle hibernation
      await act(async () => {
        inlineArtifactPool.setHoveringActiveFrame('moon-onclick', true)
        vi.advanceTimersByTime(INLINE_IDLE_HIBERNATE_MS + 5_000)
      })
      expect(inlineArtifactPool.getActiveIds()).toHaveLength(2)

      // Leaving hover starts 30s idle timer; advancing 30s hibernates ALL live frames to 0 and shows localized resume button
      await act(async () => {
        inlineArtifactPool.setHoveringActiveFrame('moon-onclick', false)
        vi.advanceTimersByTime(INLINE_IDLE_HIBERNATE_MS + 50)
      })
      await flushMicrotasks()
      expect(inlineArtifactPool.getActiveIds()).toHaveLength(0)
      expect(interEl.querySelectorAll('[data-slot="artifact-sandbox-iframe"]')).toHaveLength(0)
      const resumeBtn = moonCards[0].querySelector<HTMLButtonElement>('[data-inline-artifact-resume]')!
      expect(resumeBtn).not.toBeNull()
      expect(resumeBtn.textContent).toContain(zhCnLocale.artifacts.inlineResume)

      // 1-click resume restores interactive SVG iframe
      await act(async () => {
        resumeBtn.click()
      })
      await flushMicrotasks()
      expect(inlineArtifactPool.getActiveIds()).toEqual(['moon-onclick'])
      expect(moonCards[0].querySelector('[data-slot="artifact-sandbox-iframe"]')).not.toBeNull()
      vi.useRealTimers()

      // 3. WKWebView teardown zeroing: iframe.src = 'about:blank' is set BEFORE revokeArtifactPreview
      if (root) {
        await act(async () => {
          root!.unmount()
          root = null
        })
      }
      const teardownOrder: string[] = []
      const orderRevoke = vi.fn(async (token: string) => {
        teardownOrder.push(`revoke:${token}`)
      })
      const orderClient = Object.assign(Object.create(Object.getPrototypeOf(demo)), demo, {
        mode: 'tauri' as const,
        stageArtifactPreview: vi.fn(async () => ({
          url: 'hex-artifact://localhost/teardown-tok',
          token: 'teardown-tok',
        })),
        revokeArtifactPreview: orderRevoke,
      })
      await act(async () => {
        await useAppStore.getState().setClient(orderClient)
      })
      const frameEl = await mountNode(
        <ArtifactSandboxFrame
          content="<p>Teardown check</p>"
          revision={1}
          title="Teardown"
          viewportMode="desktop"
          isResizing={false}
          onFallback={() => {}}
          onExportRequest={() => {}}
        />,
      )
      await flushMicrotasks()
      teardownOrder.length = 0
      const iframe = frameEl.querySelector<HTMLIFrameElement>('[data-slot="artifact-sandbox-iframe"]')!
      expect(iframe).not.toBeNull()
      const origDesc = Object.getOwnPropertyDescriptor(HTMLIFrameElement.prototype, 'src')
      Object.defineProperty(iframe, 'src', {
        configurable: true,
        get: () => origDesc?.get?.call(iframe) ?? '',
        set: (val: string) => {
          teardownOrder.push(`src:${val}`)
          origDesc?.set?.call(iframe, val)
        },
      })
      await act(async () => {
        root!.unmount()
        root = null
      })
      expect(teardownOrder.indexOf('src:about:blank')).toBeGreaterThanOrEqual(0)
      expect(teardownOrder.indexOf('revoke:teardown-tok')).toBeGreaterThan(
        teardownOrder.indexOf('src:about:blank'),
      )

      // 4. Right Workbench ArtifactPreviewPane hibernation (sidecar close, tab switch, document.hidden) & tab-close cache clear
      await act(async () => {
        await useAppStore.getState().setClient(demo)
        useAppStore.getState().openArtifactPreview({ id: 'wb-a1', title: 'One.html', kind: 'html', content: '<p>1</p>' })
        useAppStore.getState().openArtifactPreview({ id: 'wb-a2', title: 'Two.html', kind: 'html', content: '<p>2</p>' })
        useAppStore.getState().openArtifactPreview({ id: 'wb-a3', title: 'Three.html', kind: 'html', content: '<p>3</p>' })
      })
      // LRU cap = 2
      expect(useAppStore.getState().artifacts.map((a) => a.id)).toEqual(['wb-a2', 'wb-a3'])

      const wbEl = await mountNode(<ArtifactPreviewPane />)
      await flushMicrotasks()
      expect(wbEl.querySelector('[data-slot="artifact-sandbox-iframe"]')).not.toBeNull()

      // Closing right pane hibernates iframe
      await act(async () => {
        useAppStore.setState({ sidecarOpen: false })
      })
      expect(wbEl.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
      expect(wbEl.querySelector('[data-slot="artifact-workbench-hibernated"]')).not.toBeNull()

      // Reopening restores iframe; switching to another tab hibernates it
      await act(async () => {
        useAppStore.setState({ sidecarOpen: true })
      })
      await flushMicrotasks()
      expect(wbEl.querySelector('[data-slot="artifact-sandbox-iframe"]')).not.toBeNull()

      const browserTab = useAppStore.getState().workbenchTabs.find((tb) => tb.kind === 'browser')
      if (browserTab) {
        await act(async () => {
          useAppStore.getState().activateWorkbenchTab(browserTab.id)
        })
        expect(wbEl.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()
        const artTab = useAppStore.getState().workbenchTabs.find((tb) => tb.kind === 'artifact')!
        await act(async () => {
          useAppStore.getState().activateWorkbenchTab(artTab.id)
        })
        await flushMicrotasks()
        expect(wbEl.querySelector('[data-slot="artifact-sandbox-iframe"]')).not.toBeNull()
      }

      // document.hidden hibernates iframe, returning visible restores it
      Object.defineProperty(document, 'hidden', { configurable: true, value: true })
      await act(async () => {
        document.dispatchEvent(new Event('visibilitychange'))
      })
      expect(wbEl.querySelector('[data-slot="artifact-sandbox-iframe"]')).toBeNull()

      Object.defineProperty(document, 'hidden', { configurable: true, value: false })
      await act(async () => {
        document.dispatchEvent(new Event('visibilitychange'))
      })
      await flushMicrotasks()
      expect(wbEl.querySelector('[data-slot="artifact-sandbox-iframe"]')).not.toBeNull()

      // Closing the last 'artifact' workbench tab clears cached artifact bodies
      const artTabs = useAppStore.getState().workbenchTabs.filter((tb) => tb.kind === 'artifact')
      expect(artTabs.length).toBeGreaterThan(0)
      await act(async () => {
        for (const tb of artTabs) {
          useAppStore.getState().closeWorkbenchTab(tb.id)
        }
      })
      expect(useAppStore.getState().artifacts).toHaveLength(0)
      expect(useAppStore.getState().activeArtifactId).toBeNull()
    } finally {
      Object.defineProperty(document, 'hidden', { configurable: true, value: false })
      globalThis.IntersectionObserver = origIO
      createObjectUrlSpy.mockRestore()
      revokeObjectUrlSpy.mockRestore()
    }
  })

  it('7-locale parity, 0 FORBIDDEN_RE, 0 Latin CJK leaks, and 4.17.0 version parity across package.json & appVersion.ts', () => {
    expect(DEFAULT_APP_VERSION).toBe('4.17.0')
    expect(APP_VERSION).toBe('4.17.0')
    expect(uiPackageJson.version).toBe('4.17.0')

    const locales: Record<string, Record<string, Record<string, string>>> = {
      en: enLocale as unknown as Record<string, Record<string, string>>,
      es: esLocale as unknown as Record<string, Record<string, string>>,
      fr: frLocale as unknown as Record<string, Record<string, string>>,
      ja: jaLocale as unknown as Record<string, Record<string, string>>,
      pt: ptLocale as unknown as Record<string, Record<string, string>>,
      'zh-CN': zhCnLocale as unknown as Record<string, Record<string, string>>,
      'zh-TW': zhTwLocale as unknown as Record<string, Record<string, string>>,
    }
    const latinLocales = new Set(['en', 'es', 'fr', 'pt'])

    const touchedKeys: Array<[string, string]> = [
      ['p2b', 'doctorRefreshFailed'],
      ['p2b', 'unknownEngine'],
      ['ide', 'aiStreamingBusyBanner'],
      ['ide', 'aiStreamingBusyActionHint'],
      ['ide', 'aiStreamingBusySaveHint'],
      ['p2a', 'tierL1Lsp'],
      ['p2a', 'tierL0Lexer'],
      ['p2a', 'repoMapStaticL1'],
      ['p2a', 'repoMapDynamicL3'],
      ['p2a', 'repoMapTotalTokens'],
      ['p2a', 'repoMapSegmentTokens'],
      ['p2a', 'repoMapSegmentStaticTag'],
      ['p2a', 'repoMapSegmentDynamicTag'],
      ['toolCard', 'noCommandOutput'],
      ['artifacts', 'inlineResume'],
      ['artifacts', 'inlineIdlePausedHint'],
    ]

    for (const [lang, dict] of Object.entries(locales)) {
      for (const [sec, key] of touchedKeys) {
        const val = dict[sec]?.[key]
        expect(typeof val, `${lang}.${sec}.${key} missing`).toBe('string')
        expect(val.trim().length, `${lang}.${sec}.${key} empty`).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(val), `${lang}.${sec}.${key} hit FORBIDDEN_RE: ${val}`).toBe(false)
        if (latinLocales.has(lang)) {
          expect(CJK_RE.test(val), `${lang}.${sec}.${key} leaked CJK: ${val}`).toBe(false)
        }
      }
    }
  })
})
