// V49-PREAUDIT-UI §7 Regression Suite (`INV-V49-SEC7-02..07`):
// Cross-worktree & branch-switch IDE tab/cache reconciliation, fail-closed Scenario 4 overwrite
// protection, CM6 scopeKey isolation, S -> null -> S background bucket lazy reconciliation,
// and honest linked-worktree vs same-directory project binding hints across all 7 locales.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type {
  CanonicalSessionSnapshot,
  CommandRequest,
  CommandResponse,
  GitWorkingStatus,
  ProjectEntry,
  QueryRequest,
  QueryResponse,
  SessionId,
  SessionSummary,
  Sha256Hex,
  WorkspaceScope,
  WorkspaceScopeId,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import type { BoundWorkspaceScope } from '@/lib/workspaceScope'
import { useAppStore } from '@/store'
import { ProtocolErrorException, type HexClient } from '@/transport'
import {
  computeWorkspaceCheckoutSig,
  detectRecognizedLinkedWorktree,
} from '@/stores/ideWorkspaceSlice'
import IdeEditorPane from '@/components/views/IdeEditorPane'
import { SidebarProjectsSection } from '@/components/shell/SidebarProjectsSection'
import { ProjectsView } from '@/components/views/ProjectsView'
import { TooltipProvider } from '@/components/ui/tooltip'
import * as toastMod from '@/toast'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'

;(globalThis as Record<string, unknown>).IS_REACT_ACT_ENVIRONMENT = true

const SHA_A = 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa' as Sha256Hex
const SHA_B = 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb' as Sha256Hex
const SHA_SAME = 'cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc' as Sha256Hex

const FORBIDDEN_RE =
  /\b(?:ACP|proxy|relay|token\s+extract|ProtectedPathDenied|SchemaRejected|CommandPolicyDenied|Unauthorized)\b|代理|中继|中转/i
const CJK_RE = /[\u3040-\u30ff\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/

let root: Root | null = null
let host: HTMLElement | null = null

async function mountNode(node: ReactNode): Promise<HTMLElement> {
  if (root) {
    await act(async () => {
      root?.unmount()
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

async function unmountNode(): Promise<void> {
  if (root) {
    await act(async () => {
      root?.unmount()
    })
    root = null
  }
  host?.remove()
  host = null
}

async function flushMicrotasks(): Promise<void> {
  await act(async () => {
    await Promise.resolve()
    await Promise.resolve()
    await new Promise((r) => setTimeout(r, 0))
  })
}

function makeWorktree(
  id: string,
  scopeId: WorkspaceScopeId,
  branch: string,
  headOid: string,
  kind: WorktreeSummary['kind'] = 'shared_checkout',
): WorktreeSummary {
  return {
    worktree_id: id,
    workspace_scope_id: scopeId,
    kind,
    branch_name: branch,
    head_oid: headOid,
    display_label: `tidal-workbench (${branch})`,
    lifecycle: { kind: 'active' },
    active_turn_count: 0,
    destructive_git_blocked: false,
    active_leases: [],
    account_scope: { host: 'github.com', account_id: 'demo-org' },
  }
}

function makeGitStatus(
  scopeId: WorkspaceScopeId,
  branch: string,
  headOid: string,
): GitWorkingStatus {
  return {
    workspace_scope_id: scopeId,
    branch,
    head_oid: headOid,
    upstream: null,
    ahead: 0,
    behind: 0,
    repo_state: 'clean',
    entries: [],
  }
}

function makeGitWorkspace(scopeId: WorkspaceScopeId, branch: string): Extract<BoundWorkspaceScope, { kind: 'git_repo' }> {
  return {
    kind: 'git_repo',
    scope_id: scopeId,
    common_dir_hash: SHA_A,
    display_name: 'tidal-workbench',
    branch,
    dirty_count: 0,
  }
}

function makeSession(sid: SessionId, workspace: WorkspaceScope): SessionSummary {
  return {
    session_id: sid,
    host_id: { kind: 'local_host' },
    title: 'Worktree Session',
    target: { kind: 'direct_bot', bot_id: 'bot-sec7' },
    workspace,
    last_seq: 1,
    is_running: false,
    active_cua_state: null,
    created_at_ms: 1_700_000_000_000,
    updated_at_ms: 1_700_000_000_000,
    pinned: false,
    archived: false,
    is_instant: false,
    has_needs_you: false,
    permission_mode: 'controlled_approval',
  }
}

function makeSnapshot(summary: SessionSummary): CanonicalSessionSnapshot {
  return {
    summary,
    from_seq: 0,
    entries: [],
    head_seq: 0,
    truncated: false,
    active_turns: [],
    active_cua: null,
    context_usage: null,
    proposed_plans: [],
  }
}

function createMockClient(handlers: {
  query?: (req: QueryRequest) => Promise<QueryResponse>
  command?: (req: CommandRequest) => Promise<CommandResponse>
  pickAndBindWorkspace?: HexClient['pickAndBindWorkspace']
}): HexClient {
  const noopSub = {
    subscriptionId: 'sub-sec7',
    topic: { kind: 'active_runs' as const },
    getCurrentSubscriptionId: () => 'sub-sec7',
    getLastSeq: () => 0,
    unsubscribe: vi.fn(async () => {}),
  }
  return {
    mode: 'tauri',
    dispose: vi.fn(async () => {}),
    getDaemonInstanceEpoch: () => 1,
    setResyncHandler: vi.fn(),
    setHostErrorHandler: vi.fn(),
    setHostCommandAckHandler: vi.fn(),
    setWorkspaceBoundHandler: vi.fn(),
    query: vi.fn(async (req: QueryRequest): Promise<QueryResponse> => {
      if (handlers.query) return handlers.query(req)
      throw new ProtocolErrorException({
        code: 'unsupported',
        message: `Unsupported query ${req.op}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }),
    command: vi.fn(async (req: CommandRequest): Promise<CommandResponse> => {
      if (handlers.command) return handlers.command(req)
      throw new ProtocolErrorException({
        code: 'unsupported',
        message: `Unsupported command ${req.op}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    }),
    subscribe: vi.fn(async (topic) => ({ ...noopSub, topic })),
    unsubscribe: vi.fn(async () => {}),
    pickAndBindWorkspace:
      handlers.pickAndBindWorkspace ?? vi.fn(async () => ({ status: 'cancelled' as const })),
  }
}

afterEach(async () => {
  await unmountNode()
  vi.restoreAllMocks()
  await i18n.changeLanguage('en')
})

describe('V49 §7 Cross-Worktree & Branch-Switch IDE Reconciliation (INV-V49-SEC7-02..07)', () => {
  it('INV-V49-SEC7-02: auto-closes clean missing tab (需求.md) on worktree switch and updates ideActivePath', async () => {
    const scopeId = 'git-tidal-02'
    const sid = 'sess-sec7-02'
    const ws = makeGitWorkspace(scopeId, 'main')
    const wtMain = makeWorktree('wt-main', scopeId, 'main', '1111111')
    const wtTide = makeWorktree('wt-tide49', scopeId, 'qa49-unborn', '2222222')

    const client = createMockClient({
      query: async (req) => {
        if (req.op === 'read_workspace_file') {
          if (req.rel_path === '需求.md') {
            throw new ProtocolErrorException({
              code: 'not_found',
              message: 'No such file: 需求.md',
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          if (req.rel_path === 'README.md') {
            return {
              op: 'workspace_file_content',
              file: {
                rel_path: 'README.md',
                content_utf8: '# Tide49 README\n',
                sha256: SHA_B,
                size_bytes: 16,
                truncated: false,
              },
            }
          }
        }
        if (req.op === 'list_worktrees') {
          return { op: 'worktree_list', workspace_scope_id: scopeId, worktrees: [wtTide, wtMain] }
        }
        if (req.op === 'get_git_working_status') {
          return { op: 'git_working_status', status: makeGitStatus(scopeId, 'qa49-unborn', '2222222') }
        }
        return { op: 'workspace_files', scope_id: scopeId, entries: [] }
      },
    })

    const summary = makeSession(sid, ws)
    useAppStore.setState({
      client,
      activeSessionId: sid,
      sessions: [summary],
      snapshots: { [sid]: makeSnapshot(summary) },
      boundWorkspaces: [ws],
      worktreesByScope: { [scopeId]: [wtMain] },
      ideGitStatusByScope: { [scopeId]: makeGitStatus(scopeId, 'main', '1111111') },
      workspaceFilesByKey: {
        [`${scopeId}:`]: [
          { rel_path: '需求.md', name: '需求.md', is_dir: false, size_bytes: 147, git_status: null },
        ],
      },
      ideActiveScopeId: scopeId,
      ideCheckoutSigByScope: { [scopeId]: 'wt-main|main|1111111' },
      ideOpenTabs: ['README.md', '需求.md'],
      ideActivePath: '需求.md',
      ideContentByPath: { 'README.md': '# Main README\n', '需求.md': '# 需求文档\n' },
      ideDraftsByPath: {},
      ideShaByPath: { 'README.md': SHA_A, '需求.md': SHA_A },
      ideLoadingPath: '需求.md',
      ideJumpTarget: { path: '需求.md', line: 3, nonce: 10 },
      ideJumpColTarget: { path: '需求.md', line: 3, col: 2, nonce: 10 },
    })

    await useAppStore.getState().onLinkedWorktreeBound(scopeId)

    const s = useAppStore.getState()
    expect(s.ideOpenTabs).toEqual(['README.md'])
    expect(s.ideActivePath).toBe('README.md')
    expect(s.ideContentByPath['需求.md']).toBeUndefined()
    expect(s.ideContentByPath['README.md']).toBe('# Tide49 README\n')
    expect(s.ideShaByPath['README.md']).toBe(SHA_B)
    expect(s.workspaceFilesByKey[`${scopeId}:`]).toBeUndefined()
    expect(s.ideLoadingPath).toBeNull()
    expect(s.ideJumpTarget).toBeNull()
    expect(s.ideJumpColTarget).toBeNull()
    expect(s.ideCheckoutSigByScope[scopeId]).toBe('wt-tide49|qa49-unborn|2222222')
  })

  it('INV-V49-SEC7-03: missing dirty tab clears ideShaByPath (Save disabled fail-closed), preserves draft, and shows warning banner', async () => {
    const scopeId = 'git-tidal-03'
    const sid = 'sess-sec7-03'
    const ws = makeGitWorkspace(scopeId, 'main')
    const wtMain = makeWorktree('wt-main', scopeId, 'main', '1111111')
    const wtTide = makeWorktree('wt-tide49', scopeId, 'qa49-unborn', '2222222')

    const client = createMockClient({
      query: async (req) => {
        if (req.op === 'read_workspace_file' && req.rel_path === '需求.md') {
          throw new ProtocolErrorException({
            code: 'not_found',
            message: 'ENOENT: 需求.md',
            retryable: false,
            recovery_action: { kind: 'none' },
          })
        }
        if (req.op === 'list_workspace_files') return { op: 'workspace_files', scope_id: scopeId, entries: [] }
        if (req.op === 'get_git_working_status') {
          return { op: 'git_working_status', status: makeGitStatus(scopeId, 'qa49-unborn', '2222222') }
        }
        if (req.op === 'get_workspace_diagnostics') {
          return {
            op: 'workspace_diagnostics',
            snapshot: {
              workspace_scope_id: scopeId,
              error_count: 0,
              warning_count: 0,
              diagnostics: [],
              updated_at_ms: Date.now(),
            },
          }
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    const summary = makeSession(sid, ws)
    useAppStore.setState({
      client,
      activeSessionId: sid,
      sessions: [summary],
      snapshots: { [sid]: makeSnapshot(summary) },
      boundWorkspaces: [ws],
      worktreesByScope: { [scopeId]: [wtTide, wtMain] },
      ideGitStatusByScope: { [scopeId]: makeGitStatus(scopeId, 'qa49-unborn', '2222222') },
      ideActiveScopeId: scopeId,
      ideCheckoutSigByScope: { [scopeId]: 'wt-main|main|1111111' },
      ideOpenTabs: ['需求.md'],
      ideActivePath: '需求.md',
      ideContentByPath: { '需求.md': '# 原始需求\n' },
      ideDraftsByPath: { '需求.md': '# 未保存修改草稿\n' },
      ideShaByPath: { '需求.md': SHA_A },
      ideCheckoutWarningByPath: {},
    })

    await useAppStore.getState().reconcileIdeTabsForCheckout(scopeId, 'wt-tide49|qa49-unborn|2222222', {
      reason: 'worktree_changed',
      sessionId: sid,
    })

    const s = useAppStore.getState()
    expect(s.ideOpenTabs).toEqual(['需求.md'])
    expect(s.ideShaByPath['需求.md']).toBeUndefined()
    expect(s.ideDraftsByPath['需求.md']).toBe('# 未保存修改草稿\n')
    expect(s.ideCandidateBackupByPath['需求.md']).toBe('# 未保存修改草稿\n')
    expect(s.ideCheckoutWarningByPath['需求.md']?.missingInCheckout).toBe(true)

    const el = await mountNode(<IdeEditorPane />)
    await flushMicrotasks()
    const banner = el.querySelector('[data-ide-checkout-warning-banner]')
    expect(banner).not.toBeNull()
    const saveBtn = el.querySelector<HTMLButtonElement>('[data-ide-save-btn]')!
    expect(saveBtn.getAttribute('aria-disabled')).toBe('true')
  })

  it('INV-V49-SEC7-04 (Scenario 4 CRITICAL): same-SHA dirty Makefile on worktree_changed clears ideShaByPath and blocks silent cross-worktree overwrite', async () => {
    const scopeId = 'git-tidal-04'
    const sid = 'sess-sec7-04'
    const ws = makeGitWorkspace(scopeId, 'main')
    const writeSpy = vi.fn(async (): Promise<CommandResponse> => ({
      op: 'workspace_file_written',
      result: { rel_path: 'Makefile', sha256: SHA_B, bytes_written: 20 },
    }))

    const client = createMockClient({
      query: async (req) => {
        if (req.op === 'read_workspace_file' && req.rel_path === 'Makefile') {
          // Exact same SHA as main! Scenario 4 silent overwrite trap.
          return {
            op: 'workspace_file_content',
            file: {
              rel_path: 'Makefile',
              content_utf8: 'all:\n\techo ok\n',
              sha256: SHA_SAME,
              size_bytes: 14,
              truncated: false,
            },
          }
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
      command: async (req) => {
        if (req.op === 'write_workspace_file') return writeSpy()
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    const summary = makeSession(sid, ws)
    useAppStore.setState({
      client,
      activeSessionId: sid,
      sessions: [summary],
      snapshots: { [sid]: makeSnapshot(summary) },
      boundWorkspaces: [ws],
      ideActiveScopeId: scopeId,
      ideCheckoutSigByScope: { [scopeId]: 'wt-main|main|1111111' },
      ideOpenTabs: ['Makefile'],
      ideActivePath: 'Makefile',
      ideContentByPath: { Makefile: 'all:\n\techo ok\n' },
      ideDraftsByPath: { Makefile: 'all:\n\techo edited-on-main\n' },
      ideShaByPath: { Makefile: SHA_SAME },
      ideCheckoutWarningByPath: {},
    })

    await useAppStore.getState().reconcileIdeTabsForCheckout(scopeId, 'wt-tide49|qa49-unborn|2222222', {
      reason: 'worktree_changed',
      sessionId: sid,
    })

    const s = useAppStore.getState()
    expect(s.ideShaByPath['Makefile']).toBeUndefined()
    expect(s.ideDraftsByPath['Makefile']).toBe('all:\n\techo edited-on-main\n')
    expect(s.ideCandidateBackupByPath['Makefile']).toBe('all:\n\techo edited-on-main\n')
    expect(s.ideCheckoutWarningByPath['Makefile']?.reason).toBe('worktree_changed')

    // Attempt to save MUST fail closed with 0 write RPCs!
    const outcome = await useAppStore.getState().saveWorkspaceFile(sid, scopeId, 'Makefile')
    expect(outcome).toBe('failed')
    expect(writeSpy).toHaveBeenCalledTimes(0)
  })

  it('INV-V49-SEC7-05: in-place switchGitBranch reconciles tabs, refreshes changed SHA, clears file tree cache, and isolates CM6 scopeKey by worktree', async () => {
    const scopeId = 'git-tidal-05'
    const sid = 'sess-sec7-05'
    const ws = makeGitWorkspace(scopeId, 'main')
    const wtMain = makeWorktree('wt-main', scopeId, 'feature-x', '3333333')

    const client = createMockClient({
      command: async (req) => {
        if (req.op === 'switch_git_branch') {
          return {
            op: 'git_branch_switched',
            result: {
              workspace_scope_id: scopeId,
              branch_name: 'feature-x',
              head_oid: '3333333',
              stash_ref: null,
            },
          }
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
      query: async (req) => {
        if (req.op === 'get_git_working_status') {
          return { op: 'git_working_status', status: makeGitStatus(scopeId, 'feature-x', '3333333') }
        }
        if (req.op === 'list_git_branches') return { op: 'git_branch_list', workspace_scope_id: scopeId, branches: [] }
        if (req.op === 'list_git_stashes') return { op: 'git_stash_list', workspace_scope_id: scopeId, stashes: [] }
        if (req.op === 'list_worktrees') return { op: 'worktree_list', workspace_scope_id: scopeId, worktrees: [wtMain] }
        if (req.op === 'read_workspace_file') {
          if (req.rel_path === 'only_main.md') {
            throw new ProtocolErrorException({
              code: 'not_found',
              message: 'No such file',
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          if (req.rel_path === 'shared.ts') {
            return {
              op: 'workspace_file_content',
              file: {
                rel_path: 'shared.ts',
                content_utf8: 'export const v = 2\n',
                sha256: SHA_B,
                size_bytes: 19,
                truncated: false,
              },
            }
          }
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    const summary = makeSession(sid, ws)
    useAppStore.setState({
      client,
      activeSessionId: sid,
      sessions: [summary],
      snapshots: { [sid]: makeSnapshot(summary) },
      boundWorkspaces: [ws],
      worktreesByScope: { [scopeId]: [makeWorktree('wt-main', scopeId, 'main', '1111111')] },
      ideGitStatusByScope: { [scopeId]: makeGitStatus(scopeId, 'main', '1111111') },
      workspaceFilesByKey: {
        [`${scopeId}:`]: [{ rel_path: 'only_main.md', name: 'only_main.md', is_dir: false, size_bytes: 10, git_status: null }],
      },
      ideActiveScopeId: scopeId,
      ideCheckoutSigByScope: { [scopeId]: 'wt-main|main|1111111' },
      ideOpenTabs: ['only_main.md', 'shared.ts'],
      ideActivePath: 'only_main.md',
      ideContentByPath: { 'only_main.md': 'main only', 'shared.ts': 'export const v = 1\n' },
      ideDraftsByPath: {},
      ideShaByPath: { 'only_main.md': SHA_A, 'shared.ts': SHA_A },
    })

    const res = await useAppStore.getState().switchGitBranch(sid, scopeId, 'feature-x', false)
    expect(res.ok).toBe(true)

    const s = useAppStore.getState()
    expect(s.ideOpenTabs).toEqual(['shared.ts'])
    expect(s.ideActivePath).toBe('shared.ts')
    expect(s.ideContentByPath['shared.ts']).toBe('export const v = 2\n')
    expect(s.ideShaByPath['shared.ts']).toBe(SHA_B)
    expect(s.workspaceFilesByKey[`${scopeId}:`]).toBeUndefined()
    expect(computeWorkspaceCheckoutSig(scopeId, s)).toBe('wt-main|feature-x|3333333')
  })

  it('INV-V49-SEC7-06: S -> null -> S background bucket lazy reconciliation does not resurrect stale main tabs', async () => {
    const scopeId = 'git-tidal-06'
    const sid = 'sess-sec7-06'
    const ws = makeGitWorkspace(scopeId, 'main')
    const wtMain = makeWorktree('wt-main', scopeId, 'main', '1111111')
    const wtTide = makeWorktree('wt-tide49', scopeId, 'qa49-unborn', '2222222')

    const client = createMockClient({
      query: async (req) => {
        if (req.op === 'read_workspace_file') {
          if (req.rel_path === '需求.md') {
            throw new ProtocolErrorException({
              code: 'not_found',
              message: 'No such file',
              retryable: false,
              recovery_action: { kind: 'none' },
            })
          }
          if (req.rel_path === 'Makefile') {
            return {
              op: 'workspace_file_content',
              file: {
                rel_path: 'Makefile',
                content_utf8: 'all:\n\techo ok\n',
                sha256: SHA_SAME,
                size_bytes: 14,
                truncated: false,
              },
            }
          }
        }
        throw new ProtocolErrorException({
          code: 'unsupported',
          message: `Unsupported ${req.op}`,
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      },
    })

    const summary = makeSession(sid, ws)
    useAppStore.setState({
      client,
      activeSessionId: sid,
      sessions: [summary],
      snapshots: { [sid]: makeSnapshot(summary) },
      boundWorkspaces: [ws],
      worktreesByScope: { [scopeId]: [wtMain] },
      ideGitStatusByScope: { [scopeId]: makeGitStatus(scopeId, 'main', '1111111') },
      ideActiveScopeId: scopeId,
      ideCheckoutSigByScope: { [scopeId]: 'wt-main|main|1111111' },
      ideOpenTabs: ['需求.md', 'Makefile'],
      ideActivePath: '需求.md',
      ideContentByPath: { '需求.md': '# main spec', Makefile: 'all:\n\techo ok\n' },
      ideDraftsByPath: { Makefile: 'all:\n\techo dirty\n' },
      ideShaByPath: { '需求.md': SHA_A, Makefile: SHA_SAME },
      ideCheckoutWarningByPath: {},
    })

    // Step 1: S -> null (saves S bucket with wt-main signature)
    useAppStore.getState().syncIdeWorkspaceScope(null)
    expect(useAppStore.getState().ideActiveScopeId).toBeNull()
    expect(useAppStore.getState().ideBucketsByScope[scopeId]?.ideCheckoutSig).toBe('wt-main|main|1111111')

    // Step 2: While S is in background, active worktree changes to wt-tide49
    useAppStore.setState({
      worktreesByScope: { [scopeId]: [wtTide, wtMain] },
      ideGitStatusByScope: { [scopeId]: makeGitStatus(scopeId, 'qa49-unborn', '2222222') },
    })

    // Step 3: null -> S triggers lazy reconciliation & synchronous fail-closed SHA stripping on dirty Makefile
    useAppStore.getState().syncIdeWorkspaceScope(scopeId)
    expect(useAppStore.getState().ideShaByPath['Makefile']).toBeUndefined()
    await flushMicrotasks()

    const s = useAppStore.getState()
    expect(s.ideOpenTabs).toEqual(['Makefile'])
    expect(s.ideActivePath).toBe('Makefile')
    expect(s.ideShaByPath['Makefile']).toBeUndefined()
    expect(s.ideDraftsByPath['Makefile']).toBe('all:\n\techo dirty\n')
    expect(s.ideCheckoutWarningByPath['Makefile']?.reason).toBe('worktree_changed')
  })

  it('INV-V49-SEC7-07: distinguishes projects.worktreeRecognizedHint (linked worktree) vs projects.alreadyExistsHint (same dir) with 7-locale parity', async () => {
    const scopeId = 'git-tidal-07'
    const wsMain = makeGitWorkspace(scopeId, 'main')
    const wsTide = makeGitWorkspace(scopeId, 'qa49-unborn')
    const wtMain = makeWorktree('wt-main', scopeId, 'main', '1111111')
    const wtTide = makeWorktree('wt-tide49', scopeId, 'qa49-unborn', '2222222')

    // Pure detector matrix
    expect(detectRecognizedLinkedWorktree([wtMain], [wtTide, wtMain])).toEqual({
      recognized: true,
      activeBranch: 'qa49-unborn',
    })
    expect(detectRecognizedLinkedWorktree([wtMain, wtTide], [wtTide, wtMain])).toEqual({
      recognized: true,
      activeBranch: 'qa49-unborn',
    })
    expect(detectRecognizedLinkedWorktree([wtMain], [wtMain])).toEqual({
      recognized: false,
      activeBranch: 'main',
    })
    expect(detectRecognizedLinkedWorktree([], [wtMain])).toEqual({
      recognized: false,
      activeBranch: 'main',
    })

    const existingProject: ProjectEntry = {
      project_id: 'proj-tidal',
      display_name: 'tidal-workbench',
      kind: 'git_repo',
      workspace: wsMain,
      default_bot_id: null,
      rules_markdown: '',
      pinned: false,
      archived: false,
      rev: 1,
      created_at_ms: 1_700_000_000_000,
      updated_at_ms: 1_700_000_000_000,
    }

    const toastSpy = vi.spyOn(toastMod, 'toastInfo').mockImplementation(() => 1)

    // 1. SidebarProjectsSection: adding linked worktree lab/tide49 -> worktreeRecognizedHint
    useAppStore.setState({
      projects: [existingProject],
      boundWorkspaces: [wsMain],
      worktreesByScope: { [scopeId]: [wtMain] },
      ideGitStatusByScope: { [scopeId]: makeGitStatus(scopeId, 'main', '1111111') },
      pickAndBindWorkspace: vi.fn(async () => {
        useAppStore.setState({
          worktreesByScope: { [scopeId]: [wtTide, wtMain] },
          ideGitStatusByScope: { [scopeId]: makeGitStatus(scopeId, 'qa49-unborn', '2222222') },
        })
        return { status: 'bound' as const, scope: wsTide }
      }),
    })

    const sidebarEl = await mountNode(<SidebarProjectsSection />)
    await act(async () => {
      sidebarEl.querySelector<HTMLButtonElement>('[data-sidebar-add-project-btn]')!.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(toastSpy).toHaveBeenLastCalledWith(
      i18n.t('projects.worktreeRecognizedHint', { name: 'tidal-workbench', branch: 'qa49-unborn' }),
    )

    // 2. ProjectsView: re-adding exact same directory (wtTide already active, count unchanged) -> alreadyExistsHint
    await act(async () => {
      useAppStore.setState({
        pickAndBindWorkspace: vi.fn(async () => ({ status: 'bound' as const, scope: wsTide })),
      })
    })
    const projectsEl = await mountNode(<ProjectsView />)
    await act(async () => {
      projectsEl.querySelector<HTMLButtonElement>('[data-projects-add-btn]')!.click()
      await Promise.resolve()
      await Promise.resolve()
    })
    expect(toastSpy).toHaveBeenLastCalledWith(
      i18n.t('projects.alreadyExistsHint', { name: 'tidal-workbench' }),
    )

    // 3. 7-locale parity, FORBIDDEN_RE, and Latin CJK leak verification
    const locales = {
      en: enLocale,
      es: esLocale,
      fr: frLocale,
      ja: jaLocale,
      pt: ptLocale,
      'zh-CN': zhCnLocale,
      'zh-TW': zhTwLocale,
    } as const
    const latinLocales = new Set(['en', 'es', 'fr', 'pt'])
    for (const [code, data] of Object.entries(locales)) {
      const ideKeys = [
        data.ide.checkoutChangedMissingDraftNotice,
        data.ide.checkoutChangedWorktreeDraftNotice,
        data.ide.checkoutChangedBranchDraftNotice,
      ]
      const projKey = data.projects.worktreeRecognizedHint
      for (const val of [...ideKeys, projKey]) {
        expect(typeof val, `${code} missing value`).toBe('string')
        expect(val.trim().length, `${code} empty value`).toBeGreaterThan(0)
        expect(FORBIDDEN_RE.test(val), `${code} hit FORBIDDEN_RE: ${val}`).toBe(false)
        if (latinLocales.has(code)) {
          expect(CJK_RE.test(val), `${code} leaked CJK: ${val}`).toBe(false)
        }
      }
    }
  })
})
