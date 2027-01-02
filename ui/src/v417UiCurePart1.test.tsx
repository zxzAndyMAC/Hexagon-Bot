// V417 UI Cure Part 1 Regression Suite:
// - Group 1 (V416 §1 · INV-V416-SEC1-05, 08): Stop collapsing `Invalid scope, escalation or read-only mode`.
// - Group 2 (V416 §2 · INV-V416-SEC2-04): Interrupted partial assistant body + StructuredErrorCard / retry coexistence.
// - Group 3 (V416 §4 · INV-V416-SEC4-01..05): All 11 Git / Worktree write ops persistent dismissible inline error banners.
import { act, type ReactNode } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type {
  GitWorkingStatus,
  HookApprovalRequestSummary,
  SessionPermissionMode,
  TimelineEntry,
  WorkspaceScope,
  WorktreeSummary,
} from '@hexagon/protocol-ts'
import i18n from '@/i18n'
import enLocale from '@/i18n/locales/en.json'
import esLocale from '@/i18n/locales/es.json'
import frLocale from '@/i18n/locales/fr.json'
import jaLocale from '@/i18n/locales/ja.json'
import ptLocale from '@/i18n/locales/pt.json'
import zhCnLocale from '@/i18n/locales/zh-CN.json'
import zhTwLocale from '@/i18n/locales/zh-TW.json'
import {
  isInlineSessionErrorVisibleInChat,
  localizePolicyDeniedDetail,
  matchSystemRejectionMessage,
  shouldSuppressSystemNoticeEntry,
} from '@/lib/formatProtocolError'
import { useAppStore } from '@/store'
import { DemoTransport, ProtocolErrorException } from '@/transport'
import { ChatMessageItem } from '@/components/chat/ChatMessageItem'
import { WorktreeGitHubPanel } from '@/components/views/WorktreeGitHubPanel'
import { SourceControlPanel } from '@/components/views/SourceControlPanel'
import { BranchWorktreePopover } from '@/components/views/BranchWorktreePopover'
import { TooltipProvider } from '@/components/ui/tooltip'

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
type LocaleCode = keyof typeof ALL_LOCALES

let container: HTMLDivElement | null = null
let root: Root | null = null

async function mountNode(node: ReactNode): Promise<HTMLDivElement> {
  if (!container) {
    container = document.createElement('div')
    document.body.appendChild(container)
  }
  if (!root) root = createRoot(container)
  await act(async () => {
    root!.render(<TooltipProvider>{node}</TooltipProvider>)
  })
  return container
}

async function unmountNode(): Promise<void> {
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
}

function makeGitWorkspace(scopeId: string, branch = 'main'): Extract<WorkspaceScope, { kind: 'git_repo' }> {
  return {
    kind: 'git_repo',
    scope_id: scopeId,
    display_name: scopeId,
    branch,
    dirty_count: 0,
    common_dir_hash: `hash-${scopeId}`,
  }
}

function makeWorktree(scopeId: string, worktreeId: string, branchName: string, isCurrent = true): WorktreeSummary {
  return {
    worktree_id: worktreeId,
    workspace_scope_id: scopeId,
    branch_name: branchName,
    display_label: branchName,
    kind: isCurrent ? 'shared_checkout' : 'managed_worktree',
    is_main: isCurrent,
    is_current: isCurrent,
    is_bound: true,
    head_oid: 'abc1234def5678',
    lifecycle: { kind: 'active' },
    destructive_git_blocked: false,
    active_turn_count: 0,
    active_leases: [],
  }
}

function makeGitStatus(scopeId: string, branch = 'main'): GitWorkingStatus {
  return {
    workspace_scope_id: scopeId,
    branch,
    head_oid: 'abc1234def5678',
    upstream: null,
    ahead: 0,
    behind: 0,
    repo_state: 'clean',
    entries: [],
  }
}

function makeHookPlan(worktreeId: string): HookApprovalRequestSummary {
  return {
    plan_id: 'plan-v417',
    worktree_id: worktreeId,
    action: { kind: 'push', remote: 'origin' },
    combined_digest: 'a'.repeat(64),
    hooks_enabled_by_user: true,
    hooks: [
      {
        kind: 'pre_push',
        relative_label: '.git/hooks/pre-push',
        preview_summary: 'run check',
        identity: {
          device_id: 1,
          inode: 42,
          sha256: 'b'.repeat(64),
        },
      },
    ],
  }
}

beforeEach(async () => {
  await act(async () => {
    await i18n.changeLanguage('zh-CN')
  })
  const demo = new DemoTransport()
  await act(async () => {
    await useAppStore.getState().setClient(demo)
  })
})

afterEach(async () => {
  await unmountNode()
  await act(async () => {
    await useAppStore.getState().disposeTransport()
  })
  vi.restoreAllMocks()
})

// =============================================================================
// Group 1 — V416 §1 (INV-V416-SEC1-05, 08)
// =============================================================================
describe('V417 Group 1 (V416 §1 · INV-V416-SEC1-05/08): Invalid scope non-collapsing policy error', () => {
  it('maps Invalid scope, escalation or read-only mode directly across all 7 locales without collapsing into workspace boundary auto', async () => {
    const modes: readonly SessionPermissionMode[] = [
      'workspace_auto',
      'full_autonomy',
      'controlled_approval',
      'read_only_plan',
    ]

    for (const locale of Object.keys(ALL_LOCALES) as LocaleCode[]) {
      await act(async () => {
        await i18n.changeLanguage(locale)
      })
      const L = ALL_LOCALES[locale].errors

      for (const mode of modes) {
        const direct = localizePolicyDeniedDetail('Invalid scope, escalation or read-only mode', {
          effectivePermissionMode: mode,
          workspaceBound: true,
        })
        expect(direct, `${locale}/${mode} direct detail`).toBe(L.policyDeniedInvalidScopeEscalationOrReadOnly)
        expect(direct, `${locale}/${mode} must not collapse into workspaceBoundaryAuto`).not.toBe(
          L.policyDeniedWorkspaceBoundaryAuto,
        )

        const viaRejection = matchSystemRejectionMessage(
          'PolicyDenied: Invalid scope, escalation or read-only mode',
          { effectivePermissionMode: mode, workspaceBound: true },
        )
        expect(viaRejection?.reason).toBe(L.policyDeniedInvalidScopeEscalationOrReadOnly)
      }

      // Context-aware keys still route cleanly to WorkspaceBoundaryAuto under workspace_auto
      const boundaryAuto = localizePolicyDeniedDetail('Workspace permission boundary', {
        effectivePermissionMode: 'workspace_auto',
        workspaceBound: true,
      })
      expect(boundaryAuto).toBe(L.policyDeniedWorkspaceBoundaryAuto)
      expect(boundaryAuto).not.toBe(L.policyDeniedInvalidScopeEscalationOrReadOnly)
    }
  })
})

// =============================================================================
// Group 2 — V416 §2 (INV-V416-SEC2-04)
// =============================================================================
describe('V417 Group 2 (V416 §2 · INV-V416-SEC2-04): Interrupted partial body + Error Card / Retry coexistence', () => {
  it('preserves inline session error visibility and retryable StructuredErrorCard alongside interrupted 82KB assistant partial body', async () => {
    const longLectureText = `${'# Section 1\n'.repeat(100)}${'A'.repeat(82_000)}`
    const entries: TimelineEntry[] = [
      {
        session_id: 'sess-lecture',
        seq: 1,
        timestamp_ms: 1700000000000,
        kind: { kind: 'user_message', text: 'Write a 20-section lecture', attachments: [], mentions: [] },
      },
      {
        session_id: 'sess-lecture',
        seq: 2,
        timestamp_ms: 1700000866000,
        kind: {
          kind: 'assistant_message',
          bot_id: 'bot-architect',
          turn_id: 'turn-82k',
          attempt_epoch: 1,
          backend_id: 'codex-cli',
          model_id: 'gpt-6.3-astra',
          text: longLectureText,
          tool_receipts: [],
          interrupted: true,
        },
      },
      {
        session_id: 'sess-lecture',
        seq: 3,
        timestamp_ms: 1700000900862,
        kind: {
          kind: 'system_notice',
          code: 'backend_unavailable',
          message: 'backend_transient:codex:gpt-6.3-astra',
          severity: 'alert',
        },
      },
    ]

    const activeError = {
      turn_id: 'turn-82k',
      bot_id: 'bot-architect',
      error: { code: 'backend_unavailable' },
    }

    // 1. isInlineSessionErrorVisibleInChat returns true when trailing assistant_message is interrupted
    expect(
      isInlineSessionErrorVisibleInChat({
        activeSessionError: activeError,
        entries,
      }),
    ).toBe(true)

    // 2. Deduplication suppresses the duplicate system_notice while activeSessionError is live
    expect(
      shouldSuppressSystemNoticeEntry({
        entry: entries[2]!,
        snapshotEntries: entries,
        activeSessionError: activeError,
      }),
    ).toBe(true)

    // 3. Normal non-interrupted assistant_message still suppresses inline error card
    const completedEntries: TimelineEntry[] = [
      entries[0]!,
      {
        session_id: 'sess-lecture',
        seq: 2,
        timestamp_ms: 1700000866000,
        kind: {
          kind: 'assistant_message',
          bot_id: 'bot-architect',
          turn_id: 'turn-82k',
          attempt_epoch: 1,
          backend_id: 'codex-cli',
          model_id: 'gpt-6.3-astra',
          text: 'Completed answer',
          tool_receipts: [],
          interrupted: false,
        },
      },
    ]
    expect(
      isInlineSessionErrorVisibleInChat({
        activeSessionError: activeError,
        entries: completedEntries,
      }),
    ).toBe(false)

    // 4. After reload (activeSessionError == null), interrupted partial body + exactly 1 retryable StructuredErrorCard coexist
    const retrySpy = vi.fn(async () => true)
    const origRetry = useAppStore.getState().retryLastTurn
    const sessId = 'sess-lecture'
    try {
      await act(async () => {
        useAppStore.setState((s) => ({
          retryLastTurn: retrySpy,
          liveTurns: {},
          sessionErrors: {},
          snapshots: {
            ...s.snapshots,
            [sessId]: {
              summary: {
                session_id: sessId,
                host_id: { kind: 'local_host' },
                title: 'Lecture',
                target: { kind: 'direct_bot', bot_id: 'bot-architect' },
                workspace: { kind: 'unbound' },
                pinned: false,
                archived: false,
                created_at_ms: 1700000000000,
                updated_at_ms: 1700000900862,
                last_seq: 3,
                is_running: false,
              },
              entries,
              from_seq: 1,
              head_seq: 3,
              truncated: false,
              active_turns: [],
              pending_approvals: [],
            },
          },
        }))
      })

      const sharedProps = {
        sessionId: sessId,
        isGroupChat: false,
        isGroupedContinuation: false,
        spacingClass: '',
        spacingKind: 'first' as const,
        retryPrompt: 'Write a 20-section lecture',
        liveTurnActive: false,
        switched: false,
        bots: [],
        resolveBotAvatar: () => undefined,
        backendDisplayName: (id: string) => id,
        forcedExpandedCalls: {},
        highlightedCallId: null,
        resolvingToolApprovalId: null,
        onReply: () => {},
      }

      const el = await mountNode(
        <div>
          <ChatMessageItem entry={entries[1]!} {...sharedProps} />
          <ChatMessageItem entry={entries[2]!} {...sharedProps} />
        </div>,
      )

      const interruptedBubble = el.querySelector('[data-entry-kind="assistant_message"]')
      expect(interruptedBubble).not.toBeNull()
      expect(interruptedBubble?.getAttribute('data-interrupted')).toBe('true')
      expect(interruptedBubble?.textContent).toContain('Section 1')
      expect(interruptedBubble?.textContent?.length).toBeGreaterThan(80_000)
      const stoppedBadge = el.querySelector('[data-slot="interrupted-message-badge"]')
      expect(stoppedBadge).not.toBeNull()
      expect(stoppedBadge?.textContent).toContain('已停止')

      const errorCards = el.querySelectorAll('[data-slot="structured-error-card"]')
      expect(errorCards).toHaveLength(1)

      const retryBtn = el.querySelector<HTMLButtonElement>('[data-retry-last-turn-btn]')
      expect(retryBtn).not.toBeNull()
      await act(async () => {
        retryBtn!.click()
      })
      expect(retrySpy).toHaveBeenCalledWith('sess-lecture')
    } finally {
      await act(async () => {
        useAppStore.setState({ retryLastTurn: origRetry })
      })
    }
  })
})

// =============================================================================
// Group 3 — V416 §4 (INV-V416-SEC4-01..05)
// =============================================================================
describe('V417 Group 3 (V416 §4 · INV-V416-SEC4-01..05): Persistent Dismissible Git & Worktree Inline Error Banners', () => {
  it('INV-V416-SEC4-01: missing416 switchWorktreeBranch failure persists [data-worktree-error-banner], keeps draft open, avoids duplicate SC banner, survives refresh, and clears only on dismiss', async () => {
    const scopeId = 'scope-v417-wt'
    const ws = makeGitWorkspace(scopeId, 'main')
    const wt = makeWorktree(scopeId, 'wt-primary', 'main', true)
    const client = useAppStore.getState().client

    vi.spyOn(client, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_worktrees') return { op: 'worktree_list', workspace_scope_id: scopeId, worktrees: [wt] }
      if (req.op === 'resolve_workspace_git_remote') {
        return { op: 'workspace_git_remote', workspace_scope_id: scopeId, remote: null }
      }
      if (req.op === 'get_git_working_status') return { op: 'git_working_status', status: makeGitStatus(scopeId, 'main') }
      if (req.op === 'list_git_stashes') return { op: 'git_stash_list', workspace_scope_id: scopeId, stashes: [] }
      if (req.op === 'get_git_commit_log') {
        return { op: 'git_commit_log', workspace_scope_id: scopeId, commits: [], next_cursor: null, has_more: false }
      }
      return { op: 'git_branch_list', workspace_scope_id: scopeId, branches: [] }
    })

    vi.spyOn(client, 'command').mockImplementation(async (req) => {
      if (req.op === 'switch_worktree_branch') {
        throw new ProtocolErrorException({
          code: 'not_found',
          message: "branch 'missing416' not found",
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      throw new Error(`unexpected command ${req.op}`)
    })

    const el = await mountNode(<WorktreeGitHubPanel workspace={ws} />)

    // Open switch form for wt-primary
    const trigger = el.querySelector<HTMLButtonElement>('[data-worktree-switch-trigger="wt-primary"]')!
    expect(trigger).not.toBeNull()
    await act(async () => {
      trigger.click()
    })

    const input = el.querySelector<HTMLInputElement>('[data-worktree-switch-input="wt-primary"]')!
    expect(input).not.toBeNull()
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
      setter.call(input, 'missing416')
      input.dispatchEvent(new Event('input', { bubbles: true }))
    })

    const form = input.closest('form')!
    await act(async () => {
      form.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })

    // 1. Store holds gitOpError with surface='worktree'
    const bucket = useAppStore.getState().gitSearchByScope[scopeId]
    expect(bucket?.gitOpError?.surface).toBe('worktree')
    expect(bucket?.gitOpError?.code).toBe('not_found')
    expect(bucket?.gitOpError?.message).toContain('missing416')

    // 2. Switch form stayed open & preserved 'missing416' draft
    const preservedInput = el.querySelector<HTMLInputElement>('[data-worktree-switch-input="wt-primary"]')
    expect(preservedInput).not.toBeNull()
    expect(preservedInput?.value).toBe('missing416')

    // 3. Persistent role="alert" banner rendered in Worktree section; ZERO duplicate in SourceControlPanel
    const wtBanner = el.querySelector('[data-worktree-error-banner]')
    expect(wtBanner).not.toBeNull()
    expect(wtBanner?.getAttribute('role')).toBe('alert')
    expect(wtBanner?.textContent).toContain('missing416')
    expect(el.querySelector('[data-sc-error-banner]')).toBeNull()

    // 4. Closing switch form + read refreshes MUST NOT wipe the banner
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-worktree-switch-trigger="wt-primary"]')!.click()
      await useAppStore.getState().refreshWorktrees(scopeId)
      await useAppStore.getState().refreshGitWorkingStatus(scopeId)
    })
    expect(el.querySelector('[data-worktree-error-banner]')?.textContent).toContain('missing416')

    // 5. Clicking dismiss clears banner
    await act(async () => {
      el.querySelector<HTMLButtonElement>('[data-worktree-error-dismiss]')!.click()
    })
    expect(el.querySelector('[data-worktree-error-banner]')).toBeNull()
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError).toBeNull()
  })

  it('INV-V416-SEC4-02: all remaining Worktree/GitHub write ops, stash partial cleanup, and draftGitCommitIntent persist inline errors and preserve createManagedWorktree draft', async () => {
    const scopeId = 'scope-v417-sweep'
    const ws = makeGitWorkspace(scopeId, 'main')
    const wt = makeWorktree(scopeId, 'wt-sweep', 'main', true)
    const client = useAppStore.getState().client

    vi.spyOn(client, 'query').mockImplementation(async (req) => {
      if (req.op === 'list_worktrees') return { op: 'worktree_list', workspace_scope_id: scopeId, worktrees: [wt] }
      if (req.op === 'resolve_workspace_git_remote') {
        return { op: 'workspace_git_remote', workspace_scope_id: scopeId, remote: null }
      }
      if (req.op === 'get_git_working_status') return { op: 'git_working_status', status: makeGitStatus(scopeId, 'main') }
      if (req.op === 'list_git_stashes') return { op: 'git_stash_list', workspace_scope_id: scopeId, stashes: [] }
      if (req.op === 'get_git_commit_log') {
        return { op: 'git_commit_log', workspace_scope_id: scopeId, commits: [], next_cursor: null, has_more: false }
      }
      return { op: 'git_branch_list', workspace_scope_id: scopeId, branches: [] }
    })

    vi.spyOn(client, 'command').mockImplementation(async (req) => {
      if (req.op === 'run_git_stash_op') {
        throw new ProtocolErrorException({
          code: 'conflict',
          message: 'partial cleanup',
          details: 'stash_ref=stash@{0}; untracked_remaining=2',
          retryable: false,
          recovery_action: { kind: 'none' },
        })
      }
      throw new ProtocolErrorException({
        code: 'internal',
        message: `failed:${req.op}`,
        retryable: false,
        recovery_action: { kind: 'none' },
      })
    })

    const el = await mountNode(<WorktreeGitHubPanel workspace={ws} />)

    // createManagedWorktree failure preserves draft & sets surface='worktree'
    const createInput = el.querySelector<HTMLInputElement>('[data-worktree-create-input]')!
    await act(async () => {
      const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!
      setter.call(createInput, 'feat/keep-draft')
      createInput.dispatchEvent(new Event('input', { bubbles: true }))
    })
    await act(async () => {
      createInput.closest('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
    })
    expect(el.querySelector<HTMLInputElement>('[data-worktree-create-input]')?.value).toBe('feat/keep-draft')
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.op).toBe('create_managed_worktree')
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.surface).toBe('worktree')
    expect(el.querySelector('[data-worktree-error-banner]')).not.toBeNull()

    // selectActiveWorktree
    await act(async () => {
      await useAppStore.getState().selectActiveWorktree(scopeId, 'wt-sweep')
    })
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.op).toBe('select_active_worktree')
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.surface).toBe('worktree')

    // reclaimManagedWorktree
    await act(async () => {
      await useAppStore.getState().reclaimManagedWorktree('wt-sweep', scopeId, 'begin_quiesce')
    })
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.op).toBe('reclaim_managed_worktree')
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.surface).toBe('worktree')

    // watchGitHubPullRequest
    await act(async () => {
      await useAppStore.getState().watchGitHubPullRequest({
        sessionId: 'sess-1',
        workspaceScopeId: scopeId,
        repository: 'org/repo',
        prNumber: 42,
      })
    })
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.op).toBe('watch_git_hub_pull_request')
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.surface).toBe('worktree')

    // prepareScmHookPlan & executeApprovedScmHook (resolved via findScopeIdByWorktreeId)
    await act(async () => {
      await useAppStore.getState().prepareScmHookPlan('wt-sweep', { kind: 'push', remote: 'origin' }, true)
    })
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.op).toBe('prepare_scm_hook_plan')
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.surface).toBe('worktree')

    await act(async () => {
      await useAppStore.getState().executeApprovedScmHook(makeHookPlan('wt-sweep'))
    })
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.op).toBe('execute_approved_scm_hook')
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.surface).toBe('worktree')

    // runGitStashOp partial-cleanup conflict persists stash@{0} in source_control surface
    await act(async () => {
      await useAppStore.getState().runGitStashOp(scopeId, { kind: 'push', message: 'wip', include_untracked: true })
    })
    const stashErr = useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError
    expect(stashErr?.op).toBe('stash:push')
    expect(stashErr?.surface).toBe('source_control')
    expect(stashErr?.message).toContain('stash@{0}')
    expect(el.querySelector('[data-sc-error-banner]')?.textContent).toContain('stash@{0}')
    expect(el.querySelector('[data-worktree-error-banner]')).toBeNull()

    // draftGitCommitIntent unexpected error persists in source_control surface
    await act(async () => {
      await useAppStore.getState().draftGitCommitIntent(scopeId)
    })
    const draftErr = useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError
    expect(draftErr?.op).toBe('draft_commit')
    expect(draftErr?.surface).toBe('source_control')
    expect(el.querySelector('[data-sc-error-banner]')).not.toBeNull()
  })

  it('INV-V416-SEC4-03: BranchWorktreePopover renders unified dismissible role="alert" for gitOpError and preserves error on close', async () => {
    const scopeId = 'scope-v417-pop'
    const ws = makeGitWorkspace(scopeId, 'main')
    const client = useAppStore.getState().client

    vi.spyOn(client, 'query').mockImplementation(async (req) => {
      if (req.op === 'get_git_working_status') return { op: 'git_working_status', status: makeGitStatus(scopeId, 'main') }
      if (req.op === 'list_git_branches') {
        return { op: 'git_branch_list', workspace_scope_id: scopeId, branches: [{ name: 'main', is_current: true, is_remote: false }] }
      }
      if (req.op === 'list_worktrees') {
        return { op: 'worktree_list', workspace_scope_id: scopeId, worktrees: [makeWorktree(scopeId, 'wt-pop', 'main', true)] }
      }
      return { op: 'git_stash_list', workspace_scope_id: scopeId, stashes: [] }
    })

    await act(async () => {
      useAppStore.getState().setGitOpError(scopeId, {
        op: 'create_branch',
        message: 'Branch creation failed',
        code: 'conflict',
        surface: 'source_control',
      })
    })

    const el = await mountNode(
      <BranchWorktreePopover
        sessionId="sess-1"
        scopeId={scopeId}
        workspace={ws}
        isActiveTurnRunning={false}
        hasUnsavedIdeDrafts={false}
        onSaveAllDrafts={async () => true}
        onOpenSourceControl={() => {}}
      />,
    )

    // Open popover -> sees unified alert + dismiss button
    const trigger = el.querySelector<HTMLButtonElement>('[data-branch-switcher-trigger]')!
    await act(async () => {
      trigger.click()
    })
    const notice = document.querySelector('[data-branch-switch-notice]')
    expect(notice).not.toBeNull()
    expect(notice?.getAttribute('role')).toBe('alert')
    expect(notice?.textContent).toContain('Branch creation failed')

    // Close popover -> error MUST NOT be wiped
    await act(async () => {
      trigger.click()
    })
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError?.message).toBe('Branch creation failed')

    // Reopen popover & click dismiss -> clears error cleanly
    await act(async () => {
      trigger.click()
    })
    const dismissBtn = document.querySelector<HTMLButtonElement>('[data-branch-error-dismiss]')!
    expect(dismissBtn).not.toBeNull()
    await act(async () => {
      dismissBtn.click()
    })
    expect(useAppStore.getState().gitSearchByScope[scopeId]?.gitOpError).toBeNull()
    expect(document.querySelector('[data-branch-switch-notice]')).toBeNull()
  })

  it('INV-V416-SEC4-04 & 05: strict user_cancelled silence across all Git/Worktree ops & strict cross-scope isolation', async () => {
    const scopeA = 'scope-v417-A'
    const scopeB = 'scope-v417-B'
    const client = useAppStore.getState().client
    const cancelErr = () =>
      new ProtocolErrorException({
        code: 'user_cancelled',
        message: 'cancelled by user',
        retryable: false,
        recovery_action: { kind: 'none' },
      })

    await act(async () => {
      useAppStore.setState({
        toasts: [],
        worktreesByScope: { [scopeA]: [makeWorktree(scopeA, 'wt-A', 'main', true)] },
      })
    })

    vi.spyOn(client, 'query').mockImplementation(async () => {
      throw cancelErr()
    })
    vi.spyOn(client, 'command').mockImplementation(async () => {
      throw cancelErr()
    })
    if (client.nativeCommand) {
      vi.spyOn(client, 'nativeCommand').mockImplementation(async () => {
        throw cancelErr()
      })
    }

    await act(async () => {
      await useAppStore.getState().refreshGitWorkingStatus(scopeA)
      await useAppStore.getState().switchGitBranch('sess-1', scopeA, 'dev', false)
      await useAppStore.getState().switchWorktreeBranch('wt-A', scopeA, 'dev')
      await useAppStore.getState().createManagedWorktree(scopeA, 'feat-cancel', 'main')
      await useAppStore.getState().selectActiveWorktree(scopeA, 'wt-A')
      await useAppStore.getState().reclaimManagedWorktree('wt-A', scopeA, 'begin_quiesce')
      await useAppStore.getState().watchGitHubPullRequest({
        sessionId: 'sess-1',
        workspaceScopeId: scopeA,
        repository: 'org/repo',
        prNumber: 7,
      })
      await useAppStore.getState().prepareScmHookPlan('wt-A', { kind: 'push', remote: 'origin' }, true)
      await useAppStore.getState().executeApprovedScmHook(makeHookPlan('wt-A'))
    })

    const prRes = await useAppStore.getState().createGitHubPullRequest({
      workspaceScopeId: scopeA,
      worktreeId: 'wt-A',
      title: 'Test PR',
      body: 'Body',
      baseBranch: 'main',
      demoApproved: true,
    })
    expect(prRes).toEqual({ ok: false, error: '', cancelled: true })

    const bucketA = useAppStore.getState().gitSearchByScope[scopeA]
    expect(bucketA?.gitOpError ?? null).toBeNull()
    expect(bucketA?.gitStatusError ?? null).toBeNull()
    expect(bucketA?.branchSwitchNotice ?? null).toBeNull()
    expect(useAppStore.getState().toasts.filter((t) => t.tone === 'err')).toHaveLength(0)

    // Cross-scope isolation (INV-V416-SEC4-05)
    vi.restoreAllMocks()
    vi.spyOn(client, 'query').mockImplementation(async (req) => {
      if (req.op === 'get_git_working_status') {
        return { op: 'git_working_status', status: makeGitStatus(req.workspace_scope_id, 'main') }
      }
      if (req.op === 'list_git_stashes') {
        return { op: 'git_stash_list', workspace_scope_id: req.workspace_scope_id, stashes: [] }
      }
      if (req.op === 'get_git_commit_log') {
        return {
          op: 'git_commit_log',
          workspace_scope_id: req.workspace_scope_id,
          commits: [],
          next_cursor: null,
          has_more: false,
        }
      }
      return { op: 'worktree_list', workspace_scope_id: scopeA, worktrees: [] }
    })

    await act(async () => {
      useAppStore.getState().setGitOpError(scopeA, {
        op: 'commit',
        message: 'Only on Scope A',
        code: 'conflict',
        surface: 'source_control',
      })
    })

    const elA = await mountNode(<SourceControlPanel workspace={makeGitWorkspace(scopeA)} />)
    expect(elA.querySelector('[data-sc-error-banner]')?.textContent).toContain('Only on Scope A')

    const elB = await mountNode(<SourceControlPanel workspace={makeGitWorkspace(scopeB)} />)
    expect(elB.querySelector('[data-sc-error-banner]')).toBeNull()

    const elABack = await mountNode(<SourceControlPanel workspace={makeGitWorkspace(scopeA)} />)
    expect(elABack.querySelector('[data-sc-error-banner]')?.textContent).toContain('Only on Scope A')
  })
})
